use std::time::Duration;

use axum::http::HeaderMap;
use keel_sdk::KeelError;
use keel_sdk::runtime::Db;
use keel_sdk::system::{Client, Credential};
use keel_types::{ErrorCode, Principal};
use sea_orm::DatabaseConnection;
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

use super::relay::End;
use super::{ERROR_TICKET, Reason};
use crate::dispatcher::Passage;
use crate::grants;
use crate::http::Shared;
use crate::http::auth::{self, Standing};
use crate::http::live::Live;

const CHECK_LIMIT: Duration = Duration::from_secs(10);
const CHANGE_REST: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_secs(15);
const TRUST: Duration = Duration::from_secs(5 * 60);
const ERROR_TIMEOUT: &str = "keel.error.timeout";

pub(super) enum Lapse {
    Lost(KeelError),
    Unread(KeelError),
}

impl From<KeelError> for Lapse {
    fn from(error: KeelError) -> Self {
        if refuses(&error) {
            Self::Lost(error)
        } else {
            Self::Unread(error)
        }
    }
}

pub(super) struct Warrant {
    db: DatabaseConnection,
    live: Live,
    credential: Credential,
    on_behalf: Option<String>,
    principal: Principal,
    client: Client,
    changes: watch::Receiver<u64>,
    proven: Instant,
}

#[derive(Clone, Copy)]
struct Pace {
    every: Duration,
    retry: Duration,
    trust: Duration,
}

impl Warrant {
    pub(super) fn of(
        state: &Shared,
        live: Live,
        headers: &HeaderMap,
        principal: Principal,
        client: Client,
    ) -> Option<Self> {
        let credential = auth::credential(headers)?;
        let changes = live.dispatcher.standing();
        Some(Self {
            db: state.db.clone(),
            live,
            credential,
            on_behalf: auth::on_behalf(headers),
            principal,
            client,
            changes,
            proven: Instant::now(),
        })
    }

    pub(super) async fn prove(&mut self, passage: &Passage) -> Result<(), Lapse> {
        let begun = Instant::now();
        self.check(passage).await?;
        self.proven = begun;
        Ok(())
    }

    async fn check(&self, passage: &Passage) -> Result<(), Lapse> {
        let checked = match timeout(CHECK_LIMIT, self.stands(passage)).await {
            Ok(checked) => checked,
            Err(_) => Err(Lapse::Unread(KeelError::unavailable(ERROR_TIMEOUT))),
        };
        if let Err(Lapse::Unread(error)) = &checked {
            tracing::warn!(
                request_id = passage.request_id(),
                principal = %self.principal.id,
                function = passage.function(),
                error = %error,
                "the access to a byte stream could not be checked again"
            );
        }
        checked
    }

    async fn stands(&self, passage: &Passage) -> Result<(), Lapse> {
        let db = Db::from_connection(self.db.clone());
        let standing = auth::resolve_again(
            &self.live.resolvers,
            &self.credential,
            self.on_behalf.as_deref(),
            &self.client,
            &self.principal,
            &db,
        )
        .await;
        let mut principal = match standing {
            Standing::Same(principal) if principal.level == self.principal.level => *principal,
            Standing::Same(_) | Standing::Another => {
                return Err(Lapse::Lost(KeelError::forbidden(ERROR_TICKET)));
            }
            Standing::Refused(error) => return Err(Lapse::Lost(error)),
            Standing::Unread(error) => return Err(Lapse::Unread(error)),
        };
        grants::overlay(&self.live.registry, &mut principal, &db).await?;
        let dispatcher = &self.live.dispatcher;
        dispatcher
            .readmit(passage, &principal, &self.client)
            .await?;
        Ok(())
    }

    pub(super) async fn runs_out(&self, passage: &Passage, every: Duration) -> End {
        let pace = Pace {
            every,
            retry: RETRY,
            trust: TRUST,
        };
        let changes = self.changes.clone();
        watch_over(changes, self.proven, pace, || self.check(passage)).await
    }
}

async fn watch_over<F>(
    mut changes: watch::Receiver<u64>,
    mut proven: Instant,
    pace: Pace,
    check: impl Fn() -> F,
) -> End
where
    F: Future<Output = Result<(), Lapse>>,
{
    let mut due = proven + pace.every;
    let mut rested = Instant::now();
    let mut unread = KeelError::unavailable(ERROR_TIMEOUT);
    loop {
        let turn = async {
            tokio::select! {
                () = sleep_until(due) => {}
                () = changed(&mut changes) => sleep_until(rested).await,
            }
            changes.mark_unchanged();
            let begun = Instant::now();
            rested = begun + CHANGE_REST;
            (begun, check().await)
        };
        match timeout_at(proven + pace.trust, turn).await {
            Ok((begun, Ok(()))) => {
                proven = begun;
                due = begun + pace.every;
            }
            Ok((_, Err(Lapse::Lost(error)))) => return End::by(Reason::Expired, error),
            Ok((_, Err(Lapse::Unread(error)))) => {
                unread = error;
                due = Instant::now() + pace.retry;
            }
            Err(_) => return End::by(Reason::Failed, unread),
        }
    }
}

async fn changed(changes: &mut watch::Receiver<u64>) {
    if changes.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

fn refuses(error: &KeelError) -> bool {
    !matches!(
        error.code(),
        ErrorCode::Unavailable | ErrorCode::Peer | ErrorCode::Internal
    )
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use tokio::sync::Notify;

    use super::*;
    use crate::dispatcher::guards::COMPONENT_OFF;

    const NEVER: Duration = Duration::from_secs(60 * 60);
    const BRIEF: Duration = Duration::from_millis(1);

    fn unread() -> Result<(), Lapse> {
        Err(Lapse::Unread(KeelError::internal("keel.error.db")))
    }

    fn lost() -> Result<(), Lapse> {
        Err(Lapse::Lost(KeelError::not_found("keel.error.not_found")))
    }

    fn pace(every: Duration, retry: Duration, trust: Duration) -> Pace {
        Pace {
            every,
            retry,
            trust,
        }
    }

    #[tokio::test]
    async fn a_check_that_reads_nothing_is_repeated_soon_and_ends_no_stream_however_often() {
        let changes = watch::Sender::new(0);
        let answers = (0..20).map(|_| unread()).chain([lost()]);
        let answers = RefCell::new(VecDeque::from_iter(answers));
        let pace = pace(NEVER, BRIEF, NEVER);
        let end = watch_over(changes.subscribe(), Instant::now(), pace, || {
            let answer = answers.borrow_mut().pop_front();
            async move { answer.expect("one check too many") }
        });
        changes.send_modify(|changes| *changes += 1);
        assert_eq!(end.await.reason, Reason::Expired);
        assert!(answers.borrow().is_empty());
    }

    #[tokio::test]
    async fn a_stream_fails_once_no_check_has_succeeded_for_the_whole_of_its_trust() {
        let changes = watch::Sender::new(0);
        let trust = Duration::from_millis(50);
        let started = Instant::now();
        let pace = pace(BRIEF, BRIEF, trust);
        let end = watch_over(changes.subscribe(), started, pace, || {
            let answered = started.elapsed() < trust * 2;
            async move { if answered { Ok(()) } else { unread() } }
        });
        assert_eq!(end.await.reason, Reason::Failed);
        assert!(started.elapsed() >= trust * 2, "a success renews the trust");

        let hung = watch_over(changes.subscribe(), Instant::now(), pace, || {
            std::future::pending::<Result<(), Lapse>>()
        });
        assert_eq!(hung.await.reason, Reason::Failed);
    }

    #[tokio::test]
    async fn the_next_check_is_due_from_the_last_success_and_not_from_the_start_of_the_bytes() {
        let changes = watch::Sender::new(0);
        let proven = Instant::now() - NEVER;
        let pace = pace(NEVER, NEVER, NEVER * 2);
        let end = watch_over(changes.subscribe(), proven, pace, || async { lost() });
        let end = timeout(CHECK_LIMIT, end).await.expect("it is due already");
        assert_eq!(end.reason, Reason::Expired);
    }

    #[tokio::test]
    async fn a_change_in_the_middle_of_a_check_is_checked_once_more() {
        let changes = watch::Sender::new(0);
        let begun = Notify::new();
        let read = Notify::new();
        let answers = RefCell::new(VecDeque::from([Ok(()), lost()]));
        let pace = pace(NEVER, NEVER, NEVER);
        let end = watch_over(changes.subscribe(), Instant::now(), pace, || {
            let answer = answers.borrow_mut().pop_front();
            async {
                begun.notify_one();
                read.notified().await;
                answer.expect("one check too many")
            }
        });
        let change = async {
            changes.send_modify(|changes| *changes += 1);
            begun.notified().await;
            changes.send_modify(|changes| *changes += 1);
            read.notify_one();
            begun.notified().await;
            read.notify_one();
        };
        let (end, ()) = tokio::join!(end, change);
        assert_eq!(end.reason, Reason::Expired);
        assert!(answers.borrow().is_empty());
    }

    #[test]
    fn a_right_that_is_gone_refuses_a_ticket_and_one_that_could_not_be_read_fails_it() {
        for gone in [
            KeelError::not_found("keel.error.not_found"),
            KeelError::forbidden("keel.error.permission"),
            KeelError::forbidden(COMPONENT_OFF),
            KeelError::conflict("probe.error.busy"),
        ] {
            assert!(refuses(&gone), "{gone:?}");
        }
        for unread in [
            KeelError::internal("keel.error.db"),
            KeelError::unavailable("keel.error.timeout"),
        ] {
            assert!(!refuses(&unread), "{unread:?}");
        }
    }
}
