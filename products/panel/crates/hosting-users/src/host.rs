use std::future::Future;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QuerySelect, Statement,
    TransactionTrait, UpdateMany,
};
use keel::sdk::system::AccountSource;
use keel::sdk::tokio;
use keel::types::AccountState;
use keel_host::api::{Created, Dest, HostExecutor, Origin, Removed, User};

use crate::api::{HostNaming, Naming};
use crate::{PRODUCT, user};

const HOME_ROOT: &str = "www";
pub(crate) const HOME_PREFIX: &str = "keel-panel-";
const LOGIN_SHELL: &str = "/bin/bash";
const NO_LOGIN: &str = "/usr/sbin/nologin";
const ERROR_EXEC_FAILED: &str = "host.error.exec_failed";
const HOST_EXISTS: &str = "host.error.exists";
const HOST_POLICY: &str = "host.error.policy";
const DELETE_ATTEMPTS: usize = 6;
const DELETE_PAUSE: Duration = Duration::from_secs(2);
const MISSING: &str = "keel.error.service_missing";
const SHARED: &str = "hosting.user.error.shared";
const NAMED: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1 || $2, 0))";
const USER_NAME: &str = "hosting_user.name:";
pub(crate) const EXISTS: &str = "hosting.user.error.exists";

pub(crate) struct Effects {
    host: Arc<dyn HostExecutor>,
    clock: Arc<dyn Clock>,
    naming: Arc<dyn HostNaming>,
    accounts: Arc<dyn AccountSource>,
}

struct Settled {
    locked: bool,
    shell: bool,
}

enum Recorded {
    Made,
    Gone,
    Refused(KeelError),
}

#[derive(Clone, Copy)]
enum Touch {
    State,
    Shell,
}

impl Effects {
    pub(crate) fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            host: call.require::<dyn HostExecutor>()?,
            clock: call.require::<dyn Clock>()?,
            naming: call.require::<dyn HostNaming>()?,
            accounts: call.require::<dyn AccountSource>()?,
        })
    }

    pub(crate) async fn create(&self, ctx: &AfterContext, id: &str) -> Result<()> {
        let db = ctx.db()?;
        let Some(row) = user::Entity::find_by_id(id).one(db).await? else {
            return Ok(());
        };
        if row.state != user::STATE_PENDING {
            return Ok(());
        }
        let naming = self.naming.naming().await;
        let home = home_of(&naming, &row.name);
        let tx = begin(db).await?;
        hold_name(&tx, &row.name).await?;
        let made = self
            .host
            .on(origin(ctx))
            .users()
            .create(&row.name, Some(shell_of(row.shell)), Some(&home))
            .await;
        let recorded = self.record(&tx, id, &row.name, made).await?;
        commit(tx).await?;
        match recorded {
            Recorded::Refused(error) => Err(error),
            Recorded::Gone => {
                tracing::warn!(
                    user = row.name.as_str(),
                    "the hosting user was deleted while the host agent made its account; the account is removed again"
                );
                self.remove(ctx, std::slice::from_ref(&row.name)).await
            }
            Recorded::Made => {
                let made = self.settle(db, id, row.shell).await?;
                if made.locked {
                    tracing::info!(
                        user = row.name.as_str(),
                        "the account of the hosting user was suspended while the host agent made it; the new account is locked"
                    );
                    self.touch(ctx, id, Touch::State).await?;
                }
                if made.shell {
                    self.touch(ctx, id, Touch::Shell).await?;
                }
                Ok(())
            }
        }
    }

    async fn record(
        &self,
        tx: &Db,
        id: &str,
        name: &str,
        made: Result<Created<User>>,
    ) -> Result<Recorded> {
        let update = user::Entity::update_many()
            .col_expr(user::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(user::Column::Id.eq(id))
            .filter(user::Column::State.eq(user::STATE_PENDING));
        match made {
            Ok(created) if created.created => {
                let updated = update
                    .col_expr(user::Column::State, Expr::value(user::STATE_ACTIVE))
                    .col_expr(user::Column::Uid, Expr::value(i64::from(created.item.uid)))
                    .col_expr(user::Column::Home, Expr::value(created.item.home))
                    .col_expr(user::Column::Error, Expr::value(Option::<String>::None))
                    .col_expr(user::Column::OnHost, Expr::value(Some(true)))
                    .exec(tx)
                    .await?
                    .rows_affected;
                Ok(if updated == 0 {
                    Recorded::Gone
                } else {
                    Recorded::Made
                })
            }
            Ok(created) => {
                tracing::warn!(
                    user = name,
                    uid = created.item.uid,
                    home = created.item.home.as_str(),
                    "the host already holds an account of that name; the new hosting user does not take it"
                );
                failed(update, EXISTS, Some(false)).exec(tx).await?;
                Ok(Recorded::Refused(taken(name)))
            }
            Err(error) => {
                if error.key() == HOST_POLICY {
                    self.naming.recheck().await;
                }
                let Some(key) = refused_as(error.key()) else {
                    failed(update, error.key(), None).exec(tx).await?;
                    return Ok(Recorded::Refused(error));
                };
                tracing::warn!(
                    user = name,
                    error = error.key(),
                    detail = ?error.params().get("detail"),
                    "the host agent refused the account of a new hosting user"
                );
                failed(update, key, Some(false)).exec(tx).await?;
                Ok(Recorded::Refused(if key == EXISTS {
                    taken(name)
                } else {
                    error
                }))
            }
        }
    }

    async fn settle(&self, db: &Db, id: &str, sent: bool) -> Result<Settled> {
        let tx = begin(db).await?;
        let settled = self.settled(&tx, id, sent).await?;
        commit(tx).await?;
        Ok(settled)
    }

    async fn settled(&self, tx: &Db, id: &str, sent: bool) -> Result<Settled> {
        let Some(row) = user::Entity::find_by_id(id)
            .lock_exclusive()
            .one(tx)
            .await?
        else {
            return Ok(Settled {
                locked: false,
                shell: false,
            });
        };
        let account: Id = row.account_id.parse().map_err(|_| {
            KeelError::internal("hosting.user.error.account")
                .param("account", row.account_id.as_str())
        })?;
        let serving = self
            .accounts
            .held_by_id(account, tx)
            .await?
            .is_some_and(|found| found.state == AccountState::Active);
        let locked = !serving && row.state == user::STATE_ACTIVE;
        if locked {
            user::Entity::update_many()
                .col_expr(user::Column::State, Expr::value(user::STATE_SUSPENDED))
                .col_expr(user::Column::UpdatedAt, Expr::value(self.clock.now()))
                .filter(user::Column::Id.eq(id))
                .filter(user::Column::State.eq(user::STATE_ACTIVE))
                .exec(tx)
                .await?;
        }
        Ok(Settled {
            locked,
            shell: row.shell != sent,
        })
    }

    pub(crate) async fn shell(&self, ctx: &AfterContext, id: &str) -> Result<()> {
        self.touch(ctx, id, Touch::Shell).await
    }

    pub(crate) async fn align(&self, ctx: &AfterContext, ids: &[String]) -> Result<()> {
        for id in ids {
            self.touch(ctx, id, Touch::State).await?;
        }
        Ok(())
    }

    async fn touch(&self, ctx: &AfterContext, id: &str, touch: Touch) -> Result<()> {
        let tx = begin(ctx.db()?).await?;
        let Some(row) = user::Entity::find_by_id(id).lock_shared().one(&tx).await? else {
            return commit(tx).await;
        };
        if !user::usable(&row) {
            return commit(tx).await;
        }
        let host = self.host.on(origin(ctx));
        let users = host.users();
        let name = row.name.as_str();
        let sent = match touch {
            Touch::State if row.state == user::STATE_SUSPENDED => users.lock(name).await.map(drop),
            Touch::State => users.unlock(name).await.map(drop),
            Touch::Shell => users.set_shell(name, shell_of(row.shell)).await.map(drop),
        };
        finish(tx, sent).await
    }

    pub(crate) async fn remove(&self, ctx: &AfterContext, names: &[String]) -> Result<()> {
        let db = ctx.db()?;
        let host = self.host.on(origin(ctx));
        let users = host.users();
        for name in names {
            let tx = begin(db).await?;
            hold_name(&tx, name).await?;
            let taken = user::Entity::find()
                .filter(user::Column::Name.eq(name.as_str()))
                .one(&tx)
                .await?;
            if taken.as_ref().is_some_and(user::made) {
                tracing::warn!(
                    user = name.as_str(),
                    "another hosting user made an account of this name before the removal came; it is not removed"
                );
                commit(tx).await?;
                continue;
            }
            let removed = delete_with_retry(
                || users.remove(name, true),
                name,
                DELETE_ATTEMPTS,
                DELETE_PAUSE,
            )
            .await;
            let left = removed
                .as_ref()
                .is_ok_and(|removed| removed.home_removed == Some(false));
            finish(tx, removed.map(drop)).await?;
            if left {
                tracing::warn!(
                    user = name.as_str(),
                    "the account is removed but the host agent left its home in place; an administrator removes it on the host"
                );
            }
        }
        Ok(())
    }
}

async fn begin(db: &Db) -> Result<Db> {
    let pool = db
        .connection()
        .ok_or_else(|| KeelError::internal(MISSING).param("service", "database"))?;
    Ok(Db::from_transaction(pool.begin().await?))
}

async fn commit(tx: Db) -> Result<()> {
    match tx.into_transaction() {
        Ok(Some(transaction)) => Ok(transaction.commit().await?),
        Ok(None) => Err(KeelError::internal(MISSING).param("service", "database transaction")),
        Err(holders) => Err(KeelError::internal(SHARED).param("holders", holders)),
    }
}

async fn finish(tx: Db, sent: Result<()>) -> Result<()> {
    match (sent, commit(tx).await) {
        (Ok(()), released) => released,
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(released)) => {
            tracing::warn!(
                error = %released,
                "the rows held for a refused call to the host agent were let go with their connection"
            );
            Err(error)
        }
    }
}

async fn hold_name(tx: &Db, name: &str) -> Result<()> {
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        NAMED,
        [USER_NAME.into(), name.into()],
    ))
    .await?;
    Ok(())
}

async fn delete_with_retry<F, Fut>(
    mut delete: F,
    name: &str,
    attempts: usize,
    pause: Duration,
) -> Result<Removed>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Removed>>,
{
    let mut attempt = 1;
    loop {
        match delete().await {
            Err(error) if attempt < attempts && error.key() == ERROR_EXEC_FAILED => {
                tracing::warn!(
                    user = name,
                    attempt,
                    attempts,
                    error = error.key(),
                    "the host agent could not delete the user, retrying"
                );
                tokio::time::sleep(pause).await;
                attempt += 1;
            }
            outcome => return outcome,
        }
    }
}

pub(crate) fn home_of(naming: &Naming, name: &str) -> Dest {
    match &naming.home_root {
        Some(root) if naming.is_bare() => Dest::new(root, name),
        _ => Dest::new(
            HOME_ROOT,
            &format!(
                "{HOME_PREFIX}{}",
                name.strip_prefix(naming.prefix.as_str()).unwrap_or(name)
            ),
        ),
    }
}

fn shell_of(shell: bool) -> &'static str {
    if shell { LOGIN_SHELL } else { NO_LOGIN }
}

fn origin(ctx: &AfterContext) -> Origin {
    Origin::new(PRODUCT, ctx.principal(), ctx.request_id())
}

fn failed(
    update: UpdateMany<user::Entity>,
    key: &str,
    on_host: Option<bool>,
) -> UpdateMany<user::Entity> {
    update
        .col_expr(user::Column::State, Expr::value(user::STATE_ERROR))
        .col_expr(user::Column::Error, Expr::value(key))
        .col_expr(user::Column::OnHost, Expr::value(on_host))
}

fn refused_as(key: &str) -> Option<&'static str> {
    match key {
        HOST_EXISTS => Some(EXISTS),
        HOST_POLICY => Some(HOST_POLICY),
        _ => None,
    }
}

fn taken(name: &str) -> KeelError {
    KeelError::conflict(EXISTS)
        .field("name")
        .param("name", name)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use keel::sdk::types::ErrorCode;

    use super::*;

    fn removed() -> Removed {
        Removed {
            removed: true,
            home_removed: Some(true),
        }
    }

    fn exec_failed() -> KeelError {
        KeelError::with_key(ErrorCode::Internal, ERROR_EXEC_FAILED)
    }

    async fn run(
        calls: &AtomicUsize,
        attempts: usize,
        mut outcomes: Vec<Result<Removed>>,
    ) -> Result<Removed> {
        outcomes.reverse();
        let outcomes = std::sync::Mutex::new(outcomes);
        delete_with_retry(
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                let next = outcomes.lock().unwrap().pop().expect("an outcome per call");
                async move { next }
            },
            "hp_web",
            attempts,
            Duration::ZERO,
        )
        .await
    }

    #[test]
    fn a_bare_home_carries_the_account_name_in_the_home_root_and_a_strict_one_the_drop_in_prefix() {
        let bare = Naming::bare(Some("hp_"), "homes");
        assert_eq!(home_of(&bare, "test"), Dest::new("homes", "test"));
        assert_eq!(home_of(&bare, "hp_old"), Dest::new("homes", "hp_old"));
        let strict = Naming::strict();
        assert_eq!(
            home_of(&strict, "hp_test"),
            Dest::new("www", "keel-panel-test")
        );
    }

    #[test]
    fn only_exists_and_policy_are_refusals_and_a_policy_refusal_keeps_its_key() {
        assert_eq!(refused_as(HOST_EXISTS), Some(EXISTS));
        assert_eq!(refused_as(HOST_POLICY), Some(HOST_POLICY));
        for key in [
            ERROR_EXEC_FAILED,
            "host.error.timeout",
            "host.error.busy",
            "host.error.unreachable",
        ] {
            assert_eq!(refused_as(key), None, "{key}");
        }
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_busy_user_deletion_is_retried_until_the_agent_lets_it_go() {
        let calls = AtomicUsize::new(0);
        let outcome = run(
            &calls,
            DELETE_ATTEMPTS,
            vec![Err(exec_failed()), Err(exec_failed()), Ok(removed())],
        )
        .await;
        assert!(outcome.expect("the third attempt succeeds").removed);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_user_deletion_that_keeps_failing_gives_up_after_six_attempts_with_the_original_error()
     {
        let calls = AtomicUsize::new(0);
        let outcomes = (0..DELETE_ATTEMPTS).map(|_| Err(exec_failed())).collect();
        let error = run(&calls, DELETE_ATTEMPTS, outcomes)
            .await
            .expect_err("every attempt fails");
        assert_eq!(error.key(), ERROR_EXEC_FAILED);
        assert_eq!(error.code(), ErrorCode::Internal);
        assert_eq!(calls.load(Ordering::SeqCst), 6);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_user_deletion_failure_that_is_not_a_busy_user_is_not_retried() {
        for error in [
            KeelError::with_key(ErrorCode::Forbidden, "host.error.policy"),
            KeelError::with_key(ErrorCode::NotFound, "host.error.not_found"),
            KeelError::with_key(ErrorCode::Unavailable, "host.error.unreachable"),
        ] {
            let key = error.key().to_owned();
            let calls = AtomicUsize::new(0);
            let failed = run(&calls, DELETE_ATTEMPTS, vec![Err(error)])
                .await
                .expect_err("the failure is final");
            assert_eq!(failed.key(), key);
            assert_eq!(calls.load(Ordering::SeqCst), 1, "{key}");
        }
    }
}
