use std::io;
use std::path::Path;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, TransactionTrait,
};
use keel::sdk::system::AccountSource;
use keel::sdk::tokio;
use keel::types::AccountState;
use keel_host::api::{Dest, HostExecutor, Origin};
use keel_hosting_users::api::HostNaming;

use crate::config::DatabaseConfig;
use crate::{PRODUCT, database, grant, limit, login};

const OP: &str = "mariadb.exec";
const DUMP_ROOT: &str = "dumps";
const DUMP_PREFIX: &str = "keel-panel-";
const NOT_STARTED: &str = "hosting.database.error.detached";
const BACKUP_FAILED: &str = "hosting.database.error.backup";
const DATABASE_TAKEN: &str = "hosting.database.error.exists";
const LOGIN_TAKEN: &str = "hosting.database.error.user_exists";
const HOST_EXISTS: &str = "host.error.exists";
const HOST_POLICY: &str = "host.error.policy";
const FOREIGN: &str = "hosting.database.error.foreign";
const ACCOUNT: &str = "hosting.database.error.account";
const MISSING: &str = "keel.error.service_missing";
const SHARED: &str = "keel.error.call_still_shared";

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde", tag = "statement")]
enum Statement<'a> {
    #[serde(rename = "database.create")]
    DatabaseCreate { database: &'a str },
    #[serde(rename = "database.drop")]
    DatabaseDrop { database: &'a str },
    #[serde(rename = "user.create")]
    UserCreate { user: &'a str, password: &'a str },
    #[serde(rename = "user.password")]
    UserPassword { user: &'a str, password: &'a str },
    #[serde(rename = "user.drop")]
    UserDrop { user: &'a str },
    #[serde(rename = "user.lock")]
    UserLock { user: &'a str },
    #[serde(rename = "user.unlock")]
    UserUnlock { user: &'a str },
    #[serde(rename = "grant")]
    Grant { user: &'a str, database: &'a str },
    #[serde(rename = "revoke")]
    Revoke { user: &'a str, database: &'a str },
    #[serde(rename = "dump")]
    Dump { database: &'a str, dest: &'a Dest },
}

pub(crate) struct Gone {
    pub(crate) name: String,
    pub(crate) grantees: Vec<String>,
}

pub(crate) struct Change {
    pub(crate) password: Option<Secret>,
    pub(crate) granted: Vec<String>,
    pub(crate) revoked: Vec<String>,
}

#[derive(Clone, Copy)]
enum Right {
    Grant,
    Revoke,
}

#[derive(Clone, Copy)]
enum Touch<'a> {
    Password(&'a Secret),
    State,
}

pub(crate) struct Effects {
    host: Arc<dyn HostExecutor>,
    clock: Arc<dyn Clock>,
    naming: Arc<dyn HostNaming>,
    accounts: Arc<dyn AccountSource>,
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

    async fn answer(&self, made: Result<()>, key: &str, name: &str) -> (Option<bool>, Result<()>) {
        let error = match made {
            Ok(()) => return (Some(true), Ok(())),
            Err(error) => error,
        };
        let bare = self.naming.naming().await.is_bare();
        if error.key() == HOST_POLICY {
            self.naming.recheck().await;
        }
        let Some(taken) = refusal(error.key(), bare) else {
            return (None, Err(error));
        };
        tracing::warn!(
            name,
            error = error.key(),
            detail = ?error.params().get("detail"),
            "the host agent refused a new name of the panel on the database server"
        );
        if taken {
            (
                Some(false),
                Err(KeelError::conflict(key).field("name").param("name", name)),
            )
        } else {
            (Some(false), Err(error))
        }
    }

    async fn run(&self, ctx: &AfterContext, statement: &Statement<'_>) -> Result<()> {
        let origin = Origin::new(PRODUCT, ctx.principal(), ctx.request_id());
        let _: Value = self.host.on(origin).op(OP, statement).await?;
        Ok(())
    }

    pub(crate) async fn create_database(&self, ctx: &AfterContext, id: &str) -> Result<()> {
        let db = ctx.db()?;
        let Some(row) = database::Entity::find_by_id(id).one(db).await? else {
            return Ok(());
        };
        if row.state != database::STATE_PENDING {
            return Ok(());
        }
        let tx = begin(db).await?;
        limit::hold_name(&tx, limit::DATABASE_NAME, &row.name).await?;
        let made = self
            .run(
                ctx,
                &Statement::DatabaseCreate {
                    database: &row.name,
                },
            )
            .await;
        let (on_host, made) = self.answer(made, DATABASE_TAKEN, &row.name).await;
        let (state, error) = outcome(&made, database::STATE_ACTIVE, database::STATE_ERROR);
        let updated = database::Entity::update_many()
            .col_expr(database::Column::State, Expr::value(state))
            .col_expr(database::Column::Error, Expr::value(error))
            .col_expr(database::Column::OnHost, Expr::value(on_host))
            .col_expr(database::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(database::Column::Id.eq(id))
            .filter(database::Column::State.eq(database::STATE_PENDING))
            .exec(&tx)
            .await?
            .rows_affected;
        commit(tx).await?;
        if updated == 0 && on_host == Some(true) {
            tracing::warn!(
                database = row.name.as_str(),
                "the database was deleted while the host agent made it; it is dropped again"
            );
            self.drop_databases(
                ctx,
                &[Gone {
                    name: row.name.clone(),
                    grantees: Vec::new(),
                }],
            )
            .await?;
        }
        made
    }

    pub(crate) async fn drop_databases(&self, ctx: &AfterContext, gone: &[Gone]) -> Result<()> {
        let db = ctx.db()?;
        for database in gone {
            let name = database.name.as_str();
            let tx = begin(db).await?;
            limit::hold_name(&tx, limit::DATABASE_NAME, name).await?;
            let taken = database::Entity::find()
                .filter(database::Column::Name.eq(name))
                .one(&tx)
                .await?;
            if taken.as_ref().is_some_and(database::made) {
                tracing::warn!(
                    database = name,
                    "another row made a database of this name before the drop came; it is not dropped"
                );
                commit(tx).await?;
                continue;
            }
            let dropped = async {
                for user in &database.grantees {
                    self.run(
                        ctx,
                        &Statement::Revoke {
                            user,
                            database: name,
                        },
                    )
                    .await?;
                }
                self.run(ctx, &Statement::DatabaseDrop { database: name })
                    .await
            }
            .await;
            finish(tx, dropped).await?;
        }
        Ok(())
    }

    pub(crate) async fn create_login(
        &self,
        ctx: &AfterContext,
        id: &str,
        password: &Secret,
    ) -> Result<()> {
        let db = ctx.db()?;
        let Some(row) = login::Entity::find_by_id(id).one(db).await? else {
            return Ok(());
        };
        if row.state != login::STATE_PENDING {
            return Ok(());
        }
        let tx = begin(db).await?;
        limit::hold_name(&tx, limit::LOGIN_NAME, &row.name).await?;
        let created = self
            .run(
                ctx,
                &Statement::UserCreate {
                    user: &row.name,
                    password: password.expose(),
                },
            )
            .await;
        let (on_host, created) = self.answer(created, LOGIN_TAKEN, &row.name).await;
        let mut reply = login::Entity::update_many()
            .col_expr(login::Column::OnHost, Expr::value(on_host))
            .col_expr(login::Column::UpdatedAt, Expr::value(self.clock.now()));
        if let Err(error) = &created {
            reply = reply
                .col_expr(login::Column::State, Expr::value(login::STATE_ERROR))
                .col_expr(login::Column::Error, Expr::value(error.key()));
        }
        let answered = reply
            .filter(login::Column::Id.eq(id))
            .filter(login::Column::State.eq(login::STATE_PENDING))
            .exec(&tx)
            .await?
            .rows_affected;
        commit(tx).await?;
        if answered == 0 {
            if on_host == Some(true) {
                tracing::warn!(
                    login = row.name.as_str(),
                    "the database user was deleted while the host agent made it; it is dropped again"
                );
                self.drop_logins(ctx, std::slice::from_ref(&row.name))
                    .await?;
            }
            return created;
        }
        created?;
        let made = self.grant_all(ctx, id).await;
        let (state, error) = outcome(&made, login::STATE_ACTIVE, login::STATE_ERROR);
        let tx = begin(db).await?;
        limit::serialise(&tx, &row.account_id).await?;
        let updated = login::Entity::update_many()
            .col_expr(login::Column::State, Expr::value(state))
            .col_expr(login::Column::Error, Expr::value(error))
            .col_expr(login::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(login::Column::Id.eq(id))
            .filter(login::Column::State.eq(login::STATE_PENDING))
            .exec(&tx)
            .await?
            .rows_affected;
        let locked = updated > 0 && made.is_ok() && !self.in_service(&tx, &row.account_id).await?;
        if locked {
            login::Entity::update_many()
                .col_expr(login::Column::State, Expr::value(login::STATE_SUSPENDED))
                .filter(login::Column::Id.eq(id))
                .exec(&tx)
                .await?;
        }
        commit(tx).await?;
        if locked {
            self.align(ctx, std::slice::from_ref(&row.id)).await?;
        }
        made
    }

    async fn grant_all(&self, ctx: &AfterContext, login: &str) -> Result<()> {
        for database in granted(ctx.db()?, login).await? {
            self.send_right(ctx, login, &database, Right::Grant, login::making)
                .await?;
        }
        Ok(())
    }

    async fn in_service(&self, tx: &Db, account: &str) -> Result<bool> {
        let id: Id = account
            .parse()
            .map_err(|_| KeelError::internal(ACCOUNT).param("account", account))?;
        Ok(self
            .accounts
            .by_id(id, tx)
            .await?
            .is_some_and(|found| found.state == AccountState::Active))
    }

    async fn send_right(
        &self,
        ctx: &AfterContext,
        login: &str,
        database: &str,
        right: Right,
        ready: fn(&login::Model) -> bool,
    ) -> Result<()> {
        let tx = begin(ctx.db()?).await?;
        let base = database::Entity::find_by_id(database)
            .lock_shared()
            .one(&tx)
            .await?;
        let user = login::Entity::find_by_id(login)
            .lock_shared()
            .one(&tx)
            .await?;
        let (Some(base), Some(user)) = (base, user) else {
            return commit(tx).await;
        };
        if base.account_id != user.account_id {
            commit(tx).await?;
            return Err(KeelError::internal(FOREIGN)
                .param("database", base.id.as_str())
                .param("login", user.id.as_str()));
        }
        if !database::usable(&base) || !ready(&user) {
            return commit(tx).await;
        }
        let (user, database) = (user.name.as_str(), base.name.as_str());
        let statement = match right {
            Right::Grant => Statement::Grant { user, database },
            Right::Revoke => Statement::Revoke { user, database },
        };
        let sent = self.run(ctx, &statement).await;
        finish(tx, sent).await
    }

    async fn touch(&self, ctx: &AfterContext, id: &str, touch: Touch<'_>) -> Result<()> {
        let tx = begin(ctx.db()?).await?;
        let Some(row) = login::Entity::find_by_id(id).lock_shared().one(&tx).await? else {
            return commit(tx).await;
        };
        if !login::usable(&row) {
            return commit(tx).await;
        }
        let user = row.name.as_str();
        let statement = match touch {
            Touch::Password(password) => Statement::UserPassword {
                user,
                password: password.expose(),
            },
            Touch::State if row.state == login::STATE_SUSPENDED => Statement::UserLock { user },
            Touch::State => Statement::UserUnlock { user },
        };
        let sent = self.run(ctx, &statement).await;
        finish(tx, sent).await
    }

    pub(crate) async fn change_login(
        &self,
        ctx: &AfterContext,
        id: &str,
        change: &Change,
    ) -> Result<()> {
        let db = ctx.db()?;
        let Some(row) = login::Entity::find_by_id(id).one(db).await? else {
            return Ok(());
        };
        if !login::usable(&row) {
            return Ok(());
        }
        let changed: Result<()> = async {
            if let Some(password) = &change.password {
                self.touch(ctx, id, Touch::Password(password)).await?;
            }
            for database in &change.granted {
                self.send_right(ctx, id, database, Right::Grant, login::usable)
                    .await?;
            }
            for database in &change.revoked {
                self.send_right(ctx, id, database, Right::Revoke, login::usable)
                    .await?;
            }
            Ok(())
        }
        .await;
        if let Err(error) = &changed {
            login::Entity::update_many()
                .col_expr(login::Column::State, Expr::value(login::STATE_ERROR))
                .col_expr(login::Column::Error, Expr::value(error.key()))
                .col_expr(login::Column::UpdatedAt, Expr::value(self.clock.now()))
                .filter(login::Column::Id.eq(id))
                .exec(db)
                .await?;
        }
        changed
    }

    pub(crate) async fn align(&self, ctx: &AfterContext, ids: &[String]) -> Result<()> {
        for id in ids {
            self.touch(ctx, id, Touch::State).await?;
        }
        Ok(())
    }

    pub(crate) async fn drop_logins(&self, ctx: &AfterContext, names: &[String]) -> Result<()> {
        let db = ctx.db()?;
        for user in names {
            let tx = begin(db).await?;
            limit::hold_name(&tx, limit::LOGIN_NAME, user).await?;
            let taken = login::Entity::find()
                .filter(login::Column::Name.eq(user.as_str()))
                .one(&tx)
                .await?;
            if taken.as_ref().is_some_and(login::made) {
                tracing::warn!(
                    login = user.as_str(),
                    "another row made a database user of this name before the drop came; it is not dropped"
                );
                commit(tx).await?;
                continue;
            }
            let dropped = self.run(ctx, &Statement::UserDrop { user }).await;
            finish(tx, dropped).await?;
        }
        Ok(())
    }
}

struct Attached {
    host: Arc<dyn HostExecutor>,
    config: Arc<DatabaseConfig>,
}

#[derive(Default)]
pub(crate) struct Dumps {
    attached: OnceLock<Attached>,
}

impl Dumps {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.attached.set(Attached {
            host: ctx.require::<dyn HostExecutor>()?,
            config: ctx.config::<DatabaseConfig>()?,
        });
        Ok(())
    }

    pub(crate) async fn write(&self, dir: &BackupDir) -> Result<()> {
        let attached = self
            .attached
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))?;
        let rows = database::Entity::find()
            .filter(database::Column::State.eq(database::STATE_ACTIVE))
            .order_by_asc(database::Column::Name)
            .all(dir.db())
            .await?;
        let request = Id::generate().to_string();
        let host = attached.host.on(Origin::installation(PRODUCT, &request));
        for row in rows {
            let file = format!("{DUMP_PREFIX}{}.sql", row.id);
            let dest = Dest::new(DUMP_ROOT, &file);
            let _: Value = host
                .op(
                    OP,
                    &Statement::Dump {
                        database: &row.name,
                        dest: &dest,
                    },
                )
                .await?;
            let source = attached.config.dump_path(&file);
            let copied = copy(
                Path::new(&source),
                &dir.path().join(format!("{}.sql", row.name)),
            )
            .await;
            host.fs().remove(&dest, false).await?;
            copied.map_err(|error| {
                KeelError::internal(BACKUP_FAILED)
                    .param("file", source.as_str())
                    .source(error)
            })?;
        }
        Ok(())
    }
}

async fn copy(source: &Path, target: &Path) -> io::Result<()> {
    let meta = tokio::fs::symlink_metadata(source).await?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    tokio::fs::copy(source, target).await.map(drop)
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
                "the rows held for a refused statement were let go with their connection"
            );
            Err(error)
        }
    }
}

async fn granted(db: &Db, login: &str) -> Result<Vec<String>> {
    let ids: Vec<String> = grant::Entity::find()
        .filter(grant::Column::DatabaseUserId.eq(login))
        .all(db)
        .await?
        .into_iter()
        .map(|row| row.database_id)
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(database::Entity::find()
        .filter(database::Column::Id.is_in(ids))
        .order_by_asc(database::Column::Name)
        .all(db)
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect())
}

fn refusal(key: &str, bare: bool) -> Option<bool> {
    match key {
        HOST_EXISTS => Some(true),
        HOST_POLICY => Some(bare),
        _ => None,
    }
}

fn outcome(
    result: &Result<()>,
    active: &'static str,
    failed: &'static str,
) -> (&'static str, Option<String>) {
    match result {
        Ok(()) => (active, None),
        Err(error) => (failed, Some(error.key().to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exists_is_a_taken_name_and_policy_only_under_bare_names() {
        assert_eq!(refusal(HOST_EXISTS, false), Some(true));
        assert_eq!(refusal(HOST_EXISTS, true), Some(true));
        assert_eq!(refusal(HOST_POLICY, true), Some(true));
        assert_eq!(refusal(HOST_POLICY, false), Some(false));
        for key in [
            "host.error.exec_failed",
            "host.error.timeout",
            "host.error.unreachable",
        ] {
            assert_eq!(refusal(key, true), None, "{key}");
        }
    }
}
