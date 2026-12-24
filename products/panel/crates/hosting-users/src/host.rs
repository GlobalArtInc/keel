use std::future::Future;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::tokio;
use keel_host::api::{Dest, HostExecutor, Origin, Removed};

use crate::api::{HostNaming, Naming};
use crate::{PRODUCT, user};

const HOME_ROOT: &str = "www";
const HOME_PREFIX: &str = "keel-panel-";
const LOGIN_SHELL: &str = "/bin/bash";
const NO_LOGIN: &str = "/usr/sbin/nologin";
const ERROR_EXEC_FAILED: &str = "host.error.exec_failed";
const DELETE_ATTEMPTS: usize = 6;
const DELETE_PAUSE: Duration = Duration::from_secs(2);
pub(crate) const EXISTS: &str = "hosting.user.error.exists";

pub(crate) struct Effects {
    host: Arc<dyn HostExecutor>,
    clock: Arc<dyn Clock>,
    naming: Arc<dyn HostNaming>,
}

impl Effects {
    pub(crate) fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            host: call.require::<dyn HostExecutor>()?,
            clock: call.require::<dyn Clock>()?,
            naming: call.require::<dyn HostNaming>()?,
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
        let made = self
            .host
            .on(origin(ctx))
            .users()
            .create(&row.name, Some(shell_of(row.shell)), Some(&home))
            .await;
        let update = user::Entity::update_many()
            .col_expr(user::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(user::Column::Id.eq(id))
            .filter(user::Column::State.eq(user::STATE_PENDING));
        match made {
            Ok(created) if !created.created && naming.is_bare() => {
                tracing::warn!(
                    user = row.name.as_str(),
                    uid = created.item.uid,
                    home = created.item.home.as_str(),
                    "the host already holds an account of that name; the new hosting user does not take it"
                );
                let error = KeelError::conflict(EXISTS)
                    .field("name")
                    .param("name", row.name.as_str());
                update
                    .col_expr(user::Column::State, Expr::value(user::STATE_ERROR))
                    .col_expr(user::Column::Error, Expr::value(EXISTS))
                    .exec(db)
                    .await?;
                Err(error)
            }
            Ok(created) => {
                update
                    .col_expr(user::Column::State, Expr::value(user::STATE_ACTIVE))
                    .col_expr(user::Column::Uid, Expr::value(i64::from(created.item.uid)))
                    .col_expr(user::Column::Home, Expr::value(created.item.home))
                    .col_expr(user::Column::Error, Expr::value(Option::<String>::None))
                    .exec(db)
                    .await?;
                Ok(())
            }
            Err(error) => {
                update
                    .col_expr(user::Column::State, Expr::value(user::STATE_ERROR))
                    .col_expr(user::Column::Error, Expr::value(detail(&error)))
                    .exec(db)
                    .await?;
                Err(error)
            }
        }
    }

    pub(crate) async fn shell(&self, ctx: &AfterContext, name: &str, shell: bool) -> Result<()> {
        self.host
            .on(origin(ctx))
            .users()
            .set_shell(name, shell_of(shell))
            .await
            .map(drop)
    }

    pub(crate) async fn lock(
        &self,
        ctx: &AfterContext,
        names: &[String],
        locked: bool,
    ) -> Result<()> {
        let host = self.host.on(origin(ctx));
        let users = host.users();
        for name in names {
            if locked {
                users.lock(name).await?;
            } else {
                users.unlock(name).await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn remove(&self, ctx: &AfterContext, names: &[String]) -> Result<()> {
        let host = self.host.on(origin(ctx));
        let users = host.users();
        for name in names {
            let removed = delete_with_retry(
                || users.remove(name, true),
                name,
                DELETE_ATTEMPTS,
                DELETE_PAUSE,
            )
            .await?;
            if removed.home_removed == Some(false) {
                tracing::warn!(
                    user = name.as_str(),
                    "the account is removed but the host agent left its home in place; an administrator removes it on the host"
                );
            }
        }
        Ok(())
    }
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

fn detail(error: &KeelError) -> String {
    error
        .params()
        .get("detail")
        .and_then(Value::as_str)
        .map_or_else(|| error.key().to_owned(), str::to_owned)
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
