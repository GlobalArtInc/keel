use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel_link::message::{Apply, Beat, EnrolRefusal, Hello, Refusal};
use keel_link::panel::{Applied, Beaten, Gate, Greeting, Session, Shown};
use keel_link::pki::Fingerprint;
use keel_sdk::async_trait::async_trait;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::sea_query::LockType;
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, QueryResult, Statement};
use keel_sdk::serde_json::Value;
use keel_sdk::types::ErrorCode;
use keel_sdk::{Clock, Db, Id, KeelError, Result};
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, timeout};

use super::admission::{self, Verdict, hash, standing};
use super::api::{ClusterNodes, Doubt, ERROR_STORED};
use super::authority::{Authorities, Current, ERROR_AUTHORITY, broken};
use super::entity::state;
use super::nodes::{Registry, doubt};
use super::number::{Counted, Decision, decide};
use super::records::{self, Carried};
use super::sessions::{Live, REPLACED, Sessions};
use super::{begin, commit, restore, rollback};

const SILENT: &str = "silent";
const REVOKED: &str = "revoked";
const FAREWELL: Duration = Duration::from_secs(5);
const FORGOTTEN: Duration = Duration::from_secs(60);

const EXPECTED: &str = "WITH valid AS ( \
        SELECT held.not_after, held.used_at, held.ended_as, held.ended_at \
        FROM cluster_certificate held \
        JOIN cluster_authority authority ON authority.id = held.authority_id \
        WHERE authority.state = 'current' AND held.not_after > $1 \
    ), waiting AS ( \
        SELECT expires_at AS until FROM cluster_admission \
        WHERE decided_at IS NULL AND expires_at > $1 \
        UNION ALL \
        SELECT not_after FROM valid \
        WHERE used_at IS NULL AND ended_as IS NULL AND ended_at IS NULL \
    ) SELECT EXISTS (SELECT 1 FROM valid) AS called, (SELECT max(until) FROM waiting) AS until";
const ADDRESSES: &str = "SELECT DISTINCT link.addr FROM cluster_link link \
    JOIN cluster_node node ON node.id = link.node_id \
    WHERE node.state = 'active' AND node.removed_at IS NULL AND link.addr IS NOT NULL";

pub struct Keeping {
    pub db: Db,
    pub clock: Arc<dyn Clock>,
    pub registry: Arc<Registry>,
    pub authorities: Authorities,
    pub instance: Id,
    pub keel: String,
    pub patience: Duration,
}

#[derive(Default)]
struct Expected {
    enrolling_until: Option<DateTime<Utc>>,
    known: HashSet<IpAddr>,
}

struct Applying {
    key: String,
    server: Fingerprint,
    admission: Id,
    asked: Instant,
}

pub struct Keeper {
    with: Keeping,
    sessions: Sessions,
    expected: Mutex<Expected>,
    applying: Mutex<HashMap<SocketAddr, Applying>>,
    lost: Notify,
    noting: tokio::sync::Mutex<()>,
}

impl Keeper {
    pub fn new(with: Keeping) -> Self {
        Self {
            with,
            sessions: Sessions::default(),
            expected: Mutex::default(),
            applying: Mutex::default(),
            lost: Notify::new(),
            noting: tokio::sync::Mutex::default(),
        }
    }

    pub fn session(&self, node: &str) -> Option<Session> {
        self.sessions.of(node).map(|live| live.session)
    }

    pub(super) fn changes(&self) -> watch::Receiver<u64> {
        self.with.registry.changes()
    }

    pub(super) async fn lost(&self) {
        self.lost.notified().await;
    }

    pub(super) async fn look(&self) -> Result<Option<Current>> {
        let (db, now) = (&self.with.db, self.with.clock.now());
        let asked = Statement::from_sql_and_values(DbBackend::Postgres, EXPECTED, [now.into()]);
        let row = db
            .query_one(asked)
            .await?
            .ok_or_else(|| KeelError::internal(ERROR_STORED))?;
        let until: Option<DateTime<Utc>> = row.try_get("", "until")?;
        let is_called = until.is_some() || row.try_get("", "called")?;
        let addresses = Statement::from_string(DbBackend::Postgres, ADDRESSES);
        let known = db
            .query_all(addresses)
            .await?
            .iter()
            .map(address)
            .collect::<Result<_>>()?;
        *locked(&self.expected) = Expected {
            enrolling_until: until,
            known,
        };
        if is_called {
            self.with.authorities.current(db, now).await
        } else {
            Ok(None)
        }
    }

    pub(super) async fn note_losses(&self) -> bool {
        let _turn = self.noting.lock().await;
        let mut noted = true;
        for loss in self.sessions.take_losses() {
            if let Err(error) = records::lost(&self.with.db, &loss).await {
                tracing::warn!(node = loss.node, error = %error, "the end of a session was not recorded; it is tried again");
                self.sessions.put_back(loss);
                noted = false;
            }
        }
        noted
    }

    pub(super) async fn stop(&self) {
        let sessions = self.sessions.stop();
        let ended = async {
            for session in &sessions {
                session.ended().await;
            }
        };
        if timeout(FAREWELL, ended).await.is_err() {
            tracing::warn!("a node did not take its leave in time; its connection is cut");
        }
        self.note_losses().await;
    }

    async fn committed(&self, tx: Db, changed: bool) -> Result<()> {
        let registry = self.with.registry.clone();
        let committing = tokio::spawn(async move {
            commit(tx).await?;
            if changed {
                registry.changed();
            }
            Ok(())
        });
        committing
            .await
            .map_err(|error| KeelError::new(ErrorCode::Internal).source(error))?
    }

    async fn greeted(&self, shown: &Shown, hello: &Hello) -> Result<Greeting> {
        let now = self.with.clock.now();
        let refusal = records::refusal(&self.with.db, &shown.node, shown.fingerprint, now).await?;
        let is_copy = match refusal {
            None => self.is_second(hello, self.sessions.of(&shown.node)).await?,
            Some(Refusal::Superseded) => false,
            Some(refusal) => return Ok(Greeting::Refused(refusal)),
        };
        for lock in [LockType::Share, LockType::Update] {
            if let Some(greeting) = self.settled(shown, hello, is_copy, lock).await? {
                return Ok(greeting);
            }
        }
        Err(KeelError::internal(ERROR_STORED))
    }

    async fn is_second(&self, hello: &Hello, present: Option<Live>) -> Result<bool> {
        let Some(Live {
            session,
            fingerprint,
            beaten,
            ..
        }) = present
        else {
            return Ok(false);
        };
        if session.run() == hello.run {
            session.close(REPLACED);
            return Ok(false);
        }
        let now = self.with.clock.now();
        let refusal = records::refusal(&self.with.db, session.node(), fingerprint, now).await?;
        if refusal.is_some() {
            session.close(REVOKED);
            return Ok(false);
        }
        if !beaten {
            return Ok(false);
        }
        let answered = session.ask(self.with.patience).await;
        if !answered {
            session.close(SILENT);
        }
        Ok(answered)
    }

    async fn settled(
        &self,
        shown: &Shown,
        hello: &Hello,
        is_copy: bool,
        lock: LockType,
    ) -> Result<Option<Greeting>> {
        let (node, now) = (shown.node.as_str(), self.with.clock.now());
        let tx = begin(&self.with.db).await?;
        let state: state::Model = restore::held(&tx, lock)
            .await?
            .ok_or_else(|| KeelError::internal(ERROR_STORED))?;
        let Current { authority, .. } = self
            .with
            .authorities
            .current(&tx, now)
            .await?
            .ok_or_else(|| KeelError::conflict(ERROR_AUTHORITY))?;
        records::lock(&tx, node).await?;
        if let Some(refusal) = records::refusal(&tx, node, shown.fingerprint, now).await? {
            let is_copy = refusal == Refusal::Superseded;
            let doubted = is_copy && doubt(&tx, node, Doubt::Copied, now).await?;
            return self.refused(tx, refusal, doubted).await;
        }
        if is_copy {
            let doubted = doubt(&tx, node, Doubt::Copied, now).await?;
            return self.refused(tx, Refusal::Copied, doubted).await;
        }
        let numbers = records::numbers(&tx, node).await?;
        let counted = Counted {
            term: state.term,
            issued: numbers.issued,
            proven: numbers.proven,
            replaced: state.replaced_by.is_some(),
        };
        let proven_at = hello
            .proof
            .as_ref()
            .and_then(|proof| authority.proves(node, hello.session, proof.expose()));
        let (term, number, changed) = match decide(counted, hello.session, proven_at) {
            Decision::Issue(number) => (state.term, number, false),
            Decision::CatchUp(number) => {
                let doubted = doubt(&tx, node, Doubt::Restored, now).await?;
                (state.term, number, doubted)
            }
            Decision::Copied => {
                let doubted = doubt(&tx, node, Doubt::Copied, now).await?;
                return self.refused(tx, Refusal::Copied, doubted).await;
            }
            Decision::Newer(term) if state.replaced_by >= Some(term) => {
                return self.refused(tx, Refusal::Panel, false).await;
            }
            Decision::Newer(_) | Decision::RolledBack { .. } if lock != LockType::Update => {
                rollback(tx).await?;
                return Ok(None);
            }
            Decision::Newer(term) => {
                restore::replace(&tx, term).await?;
                tracing::warn!(
                    node,
                    term,
                    "a node has met a newer panel of this installation; this one no longer manages the cluster"
                );
                return self.refused(tx, Refusal::Panel, true).await;
            }
            Decision::RolledBack { term, number } => {
                let back = restore::rolled_back(&tx, Some(term), now).await?;
                tracing::warn!(
                    node,
                    term = back.term,
                    nodes = back.doubted,
                    "a node knows a session this database has forgotten; the database is an older copy"
                );
                (back.term, number, true)
            }
        };
        let proof = authority
            .session_proof(node, term, number)
            .map_err(broken)?;
        records::greeted(&tx, shown, hello, number, now).await?;
        self.committed(tx, changed).await?;
        self.sessions.welcome(node, number, shown.fingerprint);
        Ok(Some(Greeting::Welcome {
            term,
            session: number,
            proof,
            keel: self.with.keel.clone(),
        }))
    }

    async fn refused(&self, tx: Db, refusal: Refusal, changed: bool) -> Result<Option<Greeting>> {
        if changed {
            self.committed(tx, true).await?;
        } else {
            rollback(tx).await?;
        }
        Ok(Some(Greeting::Refused(refusal)))
    }

    async fn beaten(&self, live: &Live, beat: &Beat) -> Result<bool> {
        let (carried, now) = (carried(live), self.with.clock.now());
        if live.recorded.is_some() {
            return records::beaten(&self.with.db, &carried, beat, now).await;
        }
        let tx = begin(&self.with.db).await?;
        if records::proven(&tx, &carried, beat, now).await? {
            commit(tx).await?;
            Ok(true)
        } else {
            rollback(tx).await?;
            Ok(false)
        }
    }

    async fn applied(&self, asked: &Apply, from: SocketAddr) -> Result<Verdict> {
        let (db, instance) = (&self.with.db, &self.with.instance);
        let (key, server) = (hash(asked.key.expose()), asked.public_key.fingerprint());
        let known = {
            let mut applying = locked(&self.applying);
            applying.retain(|_, other| other.asked.elapsed() < FORGOTTEN);
            applying
                .get_mut(&from)
                .filter(|other| other.key == key && other.server == server)
                .map(|other| {
                    other.asked = Instant::now();
                    other.admission
                })
        };
        let now = self.with.clock.now();
        if let Some(admission) = known {
            return standing(db, instance, &admission, now).await;
        }
        let tx = begin(db).await?;
        let applied = admission::apply(&tx, instance, asked, from.ip(), now).await?;
        self.committed(tx, applied.changed).await?;
        if let Some(admission) = applied.admission {
            locked(&self.applying).insert(
                from,
                Applying {
                    key,
                    server,
                    admission,
                    asked: Instant::now(),
                },
            );
        }
        Ok(applied.verdict)
    }
}

#[async_trait]
impl Gate for Keeper {
    fn enrolling(&self) -> bool {
        let until = locked(&self.expected).enrolling_until;
        until.is_some_and(|until| self.with.clock.now() < until) && !self.sessions.is_stopping()
    }

    fn known(&self, address: IpAddr) -> bool {
        locked(&self.expected)
            .known
            .contains(&address.to_canonical())
    }

    async fn greet(&self, shown: Shown, hello: &Hello) -> Greeting {
        if self.sessions.is_stopping() {
            return Greeting::Ask;
        }
        self.greeted(&shown, hello).await.unwrap_or_else(|error| {
            tracing::warn!(node = shown.node, error = %error, "a node cannot be greeted yet");
            Greeting::Ask
        })
    }

    async fn beat(&self, node: &str, session: &Session, beat: &Beat) -> Beaten {
        let Some(live) = self.sessions.heard(session) else {
            return Beaten::Close(REPLACED.to_owned());
        };
        match self.beaten(&live, beat).await {
            Ok(true) => {
                if self.sessions.record(session, records::is_up(beat)) {
                    self.with.registry.changed();
                }
                Beaten::Recorded
            }
            Ok(false) => {
                tracing::warn!(
                    node,
                    "the certificate of a session no longer holds; the session ends"
                );
                Beaten::Close(REVOKED.to_owned())
            }
            Err(error) => {
                tracing::warn!(node, error = %error, "a signal of a node was not recorded");
                Beaten::NotRecorded
            }
        }
    }

    async fn facts(&self, node: &str, session: &Session, facts: Value) {
        let Some(live) = self
            .sessions
            .of(node)
            .filter(|live| live.session == *session)
        else {
            return;
        };
        let now = self.with.clock.now();
        match records::told(&self.with.db, &carried(&live), facts, now).await {
            Ok(true) => self.with.registry.changed(),
            Ok(false) => tracing::debug!(node, "the facts of a session that is over were dropped"),
            Err(error) => {
                tracing::warn!(node, error = %error, "the facts of the agent of a node were not recorded");
            }
        }
    }

    async fn renewed(&self, node: &str, _: &Session, _: &str, _: &[u8]) -> Option<String> {
        tracing::warn!(node, "a node renews a certificate nobody asked it to renew");
        None
    }

    async fn apply(&self, asked: Apply, from: SocketAddr) -> Applied {
        let verdict = self.applied(&asked, from).await;
        if !matches!(verdict, Ok(Verdict::Waiting)) {
            locked(&self.applying).remove(&from);
        }
        match verdict {
            Ok(Verdict::Waiting) => Applied::Waiting,
            Ok(Verdict::Approved(approved)) => Applied::Approved(approved),
            Ok(Verdict::Refused(reason)) => {
                if reason != EnrolRefusal::Key {
                    tracing::info!(%from, ?reason, "a server was not let in");
                }
                Applied::Refused(reason)
            }
            Err(error) => {
                tracing::warn!(%from, error = %error, "a server that enrols has to wait for the database");
                Applied::Waiting
            }
        }
    }

    fn opened(&self, _: &str, session: Session) {
        self.sessions.open(session);
    }

    fn closed(&self, node: &str, session: &Session, reason: &str) {
        let is_live = self.sessions.close(session, reason, self.with.clock.now());
        tracing::info!(
            node,
            number = session.number(),
            reason,
            "a session of a node ended"
        );
        if is_live {
            self.with.registry.changed();
        }
        self.lost.notify_one();
    }
}

fn carried(live: &Live) -> Carried<'_> {
    Carried {
        node: live.session.node(),
        number: live.session.number(),
        fingerprint: live.fingerprint,
    }
}

fn address(row: &QueryResult) -> Result<IpAddr> {
    let address: String = row.try_get("", "addr")?;
    address
        .parse()
        .map_err(|_| KeelError::internal(ERROR_STORED).param("value", address))
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
