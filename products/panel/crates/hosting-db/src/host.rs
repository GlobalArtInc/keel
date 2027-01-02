use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::{Expr, LockType};
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect,
    TransactionTrait,
};
use keel::sdk::system::AccountSource;
use keel::sdk::tokio;
use keel::types::{AccountState, ErrorCode};
use keel_dbclient::api::Rights;
use keel_host::api::{Dest, Host, HostExecutor, Origin};
use keel_hosting_users::api::HostNaming;

mod marked;
mod repeat;

pub(crate) use repeat::Repeats;
use repeat::Turn;

use crate::component::{ID, MARIADB};
use crate::config::DatabaseConfig;
use crate::road::{Engine, Lanes, Road, Verdict, Ways, gone};
use crate::server::{self, LOCAL, UNREACHED, VIA_NETWORK};
use crate::survey::detail_of;
use crate::{PRODUCT, database, grant, kept, limit, login, undumped};

const OP: &str = "mariadb.exec";
const DUMP_ROOT: &str = "dumps";
const DUMP_PREFIX: &str = "keel-panel-";
pub(crate) const NOT_STARTED: &str = "hosting.database.error.detached";
pub(crate) const BACKUP_FAILED: &str = "hosting.database.error.backup";
pub(crate) const DATABASE_TAKEN: &str = "hosting.database.error.exists";
pub(crate) const LOGIN_TAKEN: &str = "hosting.database.error.user_exists";
pub(crate) const PASSWORD_AGAIN: &str = "hosting.database.error.password_again";
const HOST_POLICY: &str = "host.error.policy";
const HOST_EXEC: &str = "host.error.exec_failed";
const DISCONNECTED: [&str; 4] = ["ERROR 2002 ", "ERROR 2003 ", "ERROR 2006 ", "ERROR 2013 "];
const FOREIGN: &str = "hosting.database.error.foreign";
const ACCOUNT: &str = "hosting.database.error.account";
const MISSING: &str = "keel.error.service_missing";
const SHARED: &str = "keel.error.call_still_shared";
pub(crate) const CHANGE_OWNED: &str = "hosting.database.error.change_owned";
pub(crate) const AFTER_DATABASE: &str = "hosting.database.error.after_database";
const CLIENT_BUSY: &str = "dbclient.error.busy";
const UNUSABLE: &str = "hosting.database.error.database_unusable";
const REFUSALS: [&str; 2] = ["dbclient.error.", "host.error."];
const SILENT: usize = 3;
const RESTING: [&str; 2] = ["inactive", "deactivating"];

pub(crate) struct Gone {
    pub(crate) server: String,
    pub(crate) name: String,
    pub(crate) owner_role: Option<String>,
    pub(crate) grantees: Vec<String>,
}

pub(crate) struct Named {
    pub(crate) server: String,
    pub(crate) name: String,
    pub(crate) databases: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Change {
    pub(crate) password: Option<Secret>,
    pub(crate) hosts: bool,
    pub(crate) touched: Vec<String>,
    pub(crate) revoked: Vec<String>,
}

#[derive(Clone, Copy)]
enum Touch<'a> {
    Password(&'a Secret),
    State,
}

enum Touched {
    Done,
    Waits(Option<KeelError>),
}

#[derive(Clone)]
pub(crate) struct Errand {
    pub(crate) db: Db,
    origin: Origin,
}

impl Errand {
    pub(crate) fn of(ctx: &AfterContext) -> Result<Self> {
        Ok(Self {
            db: ctx.db()?.clone(),
            origin: Origin::new(PRODUCT, ctx.principal(), ctx.request_id()),
        })
    }

    pub(crate) fn by(db: Db, origin: Origin) -> Self {
        Self { db, origin }
    }

    pub(crate) fn at_start(db: Db) -> Self {
        Self::installation(db, &Id::generate().to_string())
    }

    pub(crate) fn installation(db: Db, request: &str) -> Self {
        Self {
            db,
            origin: Origin::installation(PRODUCT, request),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Effects {
    pub(crate) ways: Arc<Ways>,
    clock: Arc<dyn Clock>,
    naming: Arc<dyn HostNaming>,
    accounts: Arc<dyn AccountSource>,
    lanes: Arc<Lanes>,
    repeats: Arc<Repeats>,
    pauses: Arc<Vec<Duration>>,
    components: Arc<dyn Components>,
}

impl Effects {
    pub(crate) fn of<P>(call: &Call<P>) -> Result<Self> {
        let config = call.config::<DatabaseConfig>()?;
        Ok(Self {
            ways: Arc::new(Ways::of(call)?),
            clock: call.require::<dyn Clock>()?,
            naming: call.require::<dyn HostNaming>()?,
            accounts: call.require::<dyn AccountSource>()?,
            lanes: call.require::<Lanes>()?,
            repeats: call.require::<Repeats>()?,
            pauses: Arc::new(config.lock_pauses()),
            components: call.require::<dyn Components>()?,
        })
    }

    pub(crate) fn at_start(ctx: &Context) -> Result<Self> {
        let config = ctx.config::<DatabaseConfig>()?;
        Ok(Self {
            ways: Arc::new(Ways::at_start(ctx)?),
            clock: ctx.require::<dyn Clock>()?,
            naming: ctx.require::<dyn HostNaming>()?,
            accounts: ctx.require::<dyn AccountSource>()?,
            lanes: ctx.require::<Lanes>()?,
            repeats: ctx.require::<Repeats>()?,
            pauses: Arc::new(config.lock_pauses()),
            components: ctx.require::<dyn Components>()?,
        })
    }

    pub(crate) fn paused(&self) -> bool {
        self.components.paused(ID)
    }

    async fn road(&self, ctx: &AfterContext, server: &str) -> Result<Road> {
        self.road_for(&Errand::of(ctx)?, server).await
    }

    async fn road_for(&self, errand: &Errand, server: &str) -> Result<Road> {
        self.ways
            .road(&errand.db, server, errand.origin.clone())
            .await
    }

    async fn answer(
        &self,
        road: &Road,
        made: Result<()>,
        key: &str,
        name: &str,
        again: Option<Option<bool>>,
    ) -> (Option<bool>, Result<()>, Option<String>) {
        let error = match made {
            Ok(()) => return (transition(again, None), Ok(()), None),
            Err(error) => error,
        };
        let bare = self.naming.naming().await.is_bare();
        if error.key() == HOST_POLICY {
            self.naming.recheck().await;
        }
        let detail = road.detail_of(&error);
        let verdict = road.verdict(&error, bare);
        let on_host = transition(again, Some(verdict));
        if verdict == Verdict::Unknown {
            return (on_host, Err(error), detail);
        }
        tracing::warn!(
            name,
            server = road.server.as_str(),
            error = error.key(),
            detail = ?error.params().get("detail"),
            "the database server refused a new name of the panel"
        );
        if verdict == Verdict::Taken {
            (
                on_host,
                Err(KeelError::conflict(key).field("name").param("name", name)),
                detail,
            )
        } else {
            (on_host, Err(error), detail)
        }
    }

    pub(crate) async fn create_database(
        &self,
        ctx: &AfterContext,
        id: &str,
        again: bool,
    ) -> Result<()> {
        let db = ctx.db()?;
        let Some(row) = database::Entity::find_by_id(id).one(db).await? else {
            return Ok(());
        };
        let from = if again {
            database::STATE_ERROR
        } else {
            database::STATE_PENDING
        };
        if row.state != from || row.leaving {
            return Ok(());
        }
        let road = match self.road(ctx, &row.server_id).await {
            Ok(road) => road,
            Err(error) => {
                let previous = again.then_some(row.on_host);
                self.unsent_database(db, id, from, previous, &error).await?;
                return Err(error);
            }
        };
        let lane = self.lanes.enter(&road, db).await?;
        let tx = begin(db).await?;
        limit::hold_name(&tx, limit::DATABASE_NAME, &row.server_id, &row.name).await?;
        let row = if again {
            match database::Entity::find_by_id(id).one(&tx).await? {
                Some(still) if still.state == from && !still.leaving => still,
                _ => return commit(tx).await,
            }
        } else {
            row
        };
        let previous = again.then_some(row.on_host);
        let made = match road.create_database(&row.name).await {
            Err(error) if previous == Some(Some(true)) && road.found(&error) => {
                match road
                    .holds_database(&row.name, row.owner_role.as_deref())
                    .await
                {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(error),
                    Err(unread) => Err(unread),
                }
            }
            made => made,
        };
        let (on_host, made, detail) = self
            .answer(&road, made, DATABASE_TAKEN, &row.name, previous)
            .await;
        let (state, error) = outcome(&made, database::STATE_ACTIVE, database::STATE_ERROR);
        let updated = database::Entity::update_many()
            .col_expr(database::Column::State, Expr::value(state))
            .col_expr(database::Column::Error, Expr::value(error))
            .col_expr(database::Column::Detail, Expr::value(detail))
            .col_expr(database::Column::OnHost, Expr::value(on_host))
            .col_expr(database::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(database::Column::Id.eq(id))
            .filter(database::Column::State.eq(from))
            .exec(&tx)
            .await?
            .rows_affected;
        commit(tx).await?;
        drop(lane);
        if updated == 0 && on_host == Some(true) {
            tracing::warn!(
                database = row.name.as_str(),
                "the database was deleted while the server made it; it is dropped again"
            );
            self.drop_databases(
                ctx,
                &[Gone {
                    server: row.server_id.clone(),
                    name: row.name.clone(),
                    owner_role: row.owner_role.clone(),
                    grantees: Vec::new(),
                }],
            )
            .await?;
        }
        made
    }

    async fn unsent_database(
        &self,
        db: &Db,
        id: &str,
        from: &str,
        previous: Option<Option<bool>>,
        error: &KeelError,
    ) -> Result<()> {
        let on_host = previous.unwrap_or(Some(false));
        database::Entity::update_many()
            .col_expr(database::Column::State, Expr::value(database::STATE_ERROR))
            .col_expr(database::Column::Error, Expr::value(error.key()))
            .col_expr(database::Column::OnHost, Expr::value(on_host))
            .col_expr(database::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(database::Column::Id.eq(id))
            .filter(database::Column::State.eq(from))
            .exec(db)
            .await?;
        Ok(())
    }

    pub(crate) async fn drop_databases(&self, ctx: &AfterContext, gone: &[Gone]) -> Result<()> {
        let db = ctx.db()?;
        let mut first = None;
        for database in gone {
            let dropped = self.drop_database(ctx, db, database).await;
            if let Err(error) = dropped {
                tracing::warn!(
                    database = database.name.as_str(),
                    server = database.server.as_str(),
                    error = error.key(),
                    detail = ?error.params().get("detail"),
                    "a deleted database was not dropped on its server"
                );
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    async fn drop_database(&self, ctx: &AfterContext, db: &Db, database: &Gone) -> Result<()> {
        let name = database.name.as_str();
        let road = self.road(ctx, &database.server).await?;
        let _lane = self.lanes.enter(&road, db).await?;
        let tx = begin(db).await?;
        limit::hold_name(&tx, limit::DATABASE_NAME, &database.server, name).await?;
        let taken = database::Entity::find()
            .filter(database::Column::ServerId.eq(database.server.as_str()))
            .filter(database::Column::Name.eq(name))
            .one(&tx)
            .await?;
        if taken.as_ref().is_some_and(database::made) {
            tracing::warn!(
                database = name,
                "another row made a database of this name before the drop came; it is not dropped"
            );
            return commit(tx).await;
        }
        let dropped = road
            .drop_database(name, database.owner_role.as_deref(), &database.grantees)
            .await;
        finish(tx, dropped).await
    }

    pub(crate) async fn create_login(
        &self,
        ctx: &AfterContext,
        id: &str,
        password: Option<&Secret>,
        again: bool,
    ) -> Result<()> {
        let db = ctx.db()?;
        let Some(row) = login::Entity::find_by_id(id).one(db).await? else {
            return Ok(());
        };
        let from = if again {
            login::STATE_ERROR
        } else {
            login::STATE_PENDING
        };
        if row.state != from || row.leaving {
            return Ok(());
        }
        let road = match self.road(ctx, &row.server_id).await {
            Ok(road) => road,
            Err(error) => {
                let previous = again.then_some(row.on_host);
                let detail = kept::trace(&row).or_else(|| row.detail.clone());
                self.unsent_login(db, id, from, previous, &error, detail)
                    .await?;
                return Err(error);
            }
        };
        let lane = self.lanes.enter(&road, db).await?;
        let tx = begin(db).await?;
        limit::hold_name(&tx, limit::LOGIN_NAME, &row.server_id, &row.name).await?;
        let row = if again {
            match login::Entity::find_by_id(id).one(&tx).await? {
                Some(still) if still.state == from && !still.leaving => still,
                _ => return commit(tx).await,
            }
        } else {
            row
        };
        let previous = again.then_some(row.on_host);
        let sent = match password {
            Some(password) => road.create_login(&row.name, password, &row.hosts).await,
            None => match kept::former(self.ways.cipher.as_ref(), &row) {
                Some(former) => road.restore_login(&row.name, &former, &row.hosts).await,
                None => Err(KeelError::validation(PASSWORD_AGAIN).field("password")),
            },
        };
        let there = match &sent {
            Err(refused) if again && kept::returning(&row) => {
                made_after_all(&road, &row.name, refused).await
            }
            _ => false,
        };
        let created = match (sent, password) {
            (Err(error), Some(password))
                if there || (previous == Some(Some(true)) && road.found(&error)) =>
            {
                road.set_password(&row.name, password).await
            }
            (Err(_), None) if there => Ok(()),
            (sent, _) => sent,
        };
        let previous = if there { Some(Some(true)) } else { previous };
        let (on_host, created, detail) = self
            .answer(&road, created, LOGIN_TAKEN, &row.name, previous)
            .await;
        let detail = if there || created.is_ok() {
            detail
        } else {
            kept::trace(&row).or(detail)
        };
        let mut reply = login::Entity::update_many()
            .col_expr(login::Column::OnHost, Expr::value(on_host))
            .col_expr(login::Column::Detail, Expr::value(detail))
            .col_expr(login::Column::UpdatedAt, Expr::value(self.clock.now()));
        reply = match &created {
            Err(error) => reply
                .col_expr(login::Column::State, Expr::value(login::STATE_ERROR))
                .col_expr(login::Column::Error, Expr::value(error.key())),
            Ok(()) => reply
                .col_expr(login::Column::State, Expr::value(login::STATE_PENDING))
                .col_expr(login::Column::Error, Expr::value(Option::<String>::None)),
        };
        if there || created.is_ok() {
            reply = kept::spent(reply);
        }
        let answered = reply
            .filter(login::Column::Id.eq(id))
            .filter(login::Column::State.eq(from))
            .exec(&tx)
            .await?
            .rows_affected;
        commit(tx).await?;
        drop(lane);
        if answered == 0 {
            if on_host == Some(true) {
                tracing::warn!(
                    login = row.name.as_str(),
                    "the database user was deleted while the server made it; it is dropped again"
                );
                self.drop_logins(
                    ctx,
                    &[Named {
                        server: row.server_id.clone(),
                        name: row.name.clone(),
                        databases: Vec::new(),
                    }],
                )
                .await?;
            }
            return created;
        }
        created?;
        self.finish_login(ctx, &row).await
    }

    async fn unsent_login(
        &self,
        db: &Db,
        id: &str,
        from: &str,
        previous: Option<Option<bool>>,
        error: &KeelError,
        detail: Option<String>,
    ) -> Result<()> {
        let on_host = previous.unwrap_or(Some(false));
        login::Entity::update_many()
            .col_expr(login::Column::State, Expr::value(login::STATE_ERROR))
            .col_expr(login::Column::Error, Expr::value(error.key()))
            .col_expr(login::Column::Detail, Expr::value(detail))
            .col_expr(login::Column::OnHost, Expr::value(on_host))
            .col_expr(login::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(login::Column::Id.eq(id))
            .filter(login::Column::State.eq(from))
            .exec(db)
            .await?;
        Ok(())
    }

    pub(crate) async fn grant_unmade(
        &self,
        ctx: &AfterContext,
        login: &str,
        database: &str,
    ) -> Result<()> {
        grant::Entity::update_many()
            .col_expr(grant::Column::State, Expr::value(grant::STATE_ERROR))
            .col_expr(grant::Column::Error, Expr::value(AFTER_DATABASE))
            .filter(grant::Column::DatabaseUserId.eq(login))
            .filter(grant::Column::DatabaseId.eq(database))
            .filter(grant::Column::State.eq(grant::STATE_PENDING))
            .exec(ctx.db()?)
            .await?;
        Ok(())
    }

    pub(crate) async fn never_made(&self, ctx: &AfterContext, id: &str) -> Result<()> {
        login::Entity::update_many()
            .col_expr(login::Column::State, Expr::value(login::STATE_ERROR))
            .col_expr(login::Column::Error, Expr::value(AFTER_DATABASE))
            .col_expr(login::Column::OnHost, Expr::value(Some(false)))
            .col_expr(login::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(login::Column::Id.eq(id))
            .filter(login::Column::State.eq(login::STATE_PENDING))
            .exec(ctx.db()?)
            .await?;
        Ok(())
    }

    async fn finish_login(&self, ctx: &AfterContext, row: &login::Model) -> Result<()> {
        let db = ctx.db()?;
        let granted = self.send_all(ctx, &row.id, login::making, None).await;
        let tx = begin(db).await?;
        limit::serialise(&tx, &row.account_id).await?;
        let updated = login::Entity::update_many()
            .col_expr(login::Column::State, Expr::value(login::STATE_ACTIVE))
            .col_expr(login::Column::Error, Expr::value(Option::<String>::None))
            .col_expr(login::Column::Detail, Expr::value(Option::<String>::None))
            .col_expr(login::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(login::Column::Id.eq(row.id.as_str()))
            .filter(login::Column::State.eq(login::STATE_PENDING))
            .filter(login::Column::Error.is_null())
            .exec(&tx)
            .await?
            .rows_affected;
        let locked = updated > 0 && !self.in_service(&tx, &row.account_id).await?;
        if locked {
            login::Entity::update_many()
                .col_expr(login::Column::State, Expr::value(login::STATE_SUSPENDED))
                .col_expr(login::Column::Behind, Expr::value(true))
                .filter(login::Column::Id.eq(row.id.as_str()))
                .exec(&tx)
                .await?;
        }
        commit(tx).await?;
        if locked {
            self.align(&Errand::of(ctx)?, std::slice::from_ref(&row.id))
                .await?;
        }
        granted
    }

    pub(crate) async fn in_service(&self, tx: &Db, account: &str) -> Result<bool> {
        let id: Id = account
            .parse()
            .map_err(|_| KeelError::internal(ACCOUNT).param("account", account))?;
        Ok(self
            .accounts
            .by_id(id, tx)
            .await?
            .is_some_and(|found| found.state == AccountState::Active))
    }

    async fn send_all(
        &self,
        ctx: &AfterContext,
        login: &str,
        ready: fn(&login::Model) -> bool,
        hosts: Option<&[String]>,
    ) -> Result<()> {
        let mut first = None;
        for database in granted(ctx.db()?, login).await? {
            if let Err(error) = self.send_right(ctx, login, &database, ready, hosts).await {
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    pub(crate) async fn send_right(
        &self,
        ctx: &AfterContext,
        login: &str,
        database: &str,
        ready: fn(&login::Model) -> bool,
        hosts: Option<&[String]>,
    ) -> Result<()> {
        self.send_right_for(&Errand::of(ctx)?, login, database, ready, hosts)
            .await
    }

    pub(crate) async fn send_right_for(
        &self,
        errand: &Errand,
        login: &str,
        database: &str,
        ready: fn(&login::Model) -> bool,
        hosts: Option<&[String]>,
    ) -> Result<()> {
        let db = &errand.db;
        let Some(seen) = login::Entity::find_by_id(login).one(db).await? else {
            return Ok(());
        };
        let road = self.road_for(errand, &seen.server_id).await?;
        let _lane = self.lanes.enter(&road, db).await?;
        let tx = begin(db).await?;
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
        if base.account_id != user.account_id || base.server_id != user.server_id {
            commit(tx).await?;
            return Err(KeelError::internal(FOREIGN)
                .param("database", base.id.as_str())
                .param("login", user.id.as_str()));
        }
        if !database::usable(&base) {
            let never_sent = base.on_host == Some(false)
                && grant::Entity::find_by_id((user.id.clone(), base.id.clone()))
                    .lock_exclusive()
                    .one(&tx)
                    .await?
                    .is_some_and(|row| row.rights() == Rights::NONE);
            if never_sent {
                grant::Entity::delete_many()
                    .filter(grant::Column::DatabaseUserId.eq(user.id.as_str()))
                    .filter(grant::Column::DatabaseId.eq(base.id.as_str()))
                    .exec(&tx)
                    .await?;
                return commit(tx).await;
            }
            grant::Entity::update_many()
                .col_expr(grant::Column::State, Expr::value(grant::STATE_ERROR))
                .col_expr(grant::Column::Error, Expr::value(UNUSABLE))
                .col_expr(grant::Column::Detail, Expr::value(Option::<String>::None))
                .filter(grant::Column::DatabaseUserId.eq(user.id.as_str()))
                .filter(grant::Column::DatabaseId.eq(base.id.as_str()))
                .filter(grant::Column::State.eq(grant::STATE_PENDING))
                .exec(&tx)
                .await?;
            return commit(tx).await;
        }
        if !ready(&user) || user.server_id != road.server {
            return commit(tx).await;
        }
        let row = grant::Entity::find_by_id((user.id.clone(), base.id.clone()))
            .lock_exclusive()
            .one(&tx)
            .await?;
        let rights = row.as_ref().map_or(Rights::NONE, grant::Model::rights);
        let sent = if base.owner_role.as_deref() == Some(user.name.as_str()) {
            Ok(())
        } else if rights.change
            && road.engine == Engine::Postgresql
            && !database::owns_itself(&base)
        {
            Err(KeelError::conflict(CHANGE_OWNED)
                .param("database", base.name.as_str())
                .param("owner", base.owner_role.clone().unwrap_or_default()))
        } else {
            let hosts = hosts.unwrap_or(user.hosts.as_slice());
            if rights == Rights::NONE {
                road.take_access(&user.name, &base.name, hosts).await
            } else {
                road.set_access(&user.name, &base.name, rights, hosts).await
            }
        };
        if row.is_some() && sent.is_ok() && rights == Rights::NONE {
            grant::Entity::delete_many()
                .filter(grant::Column::DatabaseUserId.eq(user.id.as_str()))
                .filter(grant::Column::DatabaseId.eq(base.id.as_str()))
                .exec(&tx)
                .await?;
        } else if row.is_some() {
            let (state, error) = outcome(&sent, grant::STATE_ACTIVE, grant::STATE_ERROR);
            let detail = sent.as_ref().err().and_then(|error| road.detail_of(error));
            grant::Entity::update_many()
                .col_expr(grant::Column::State, Expr::value(state))
                .col_expr(grant::Column::Error, Expr::value(error))
                .col_expr(grant::Column::Detail, Expr::value(detail))
                .filter(grant::Column::DatabaseUserId.eq(user.id.as_str()))
                .filter(grant::Column::DatabaseId.eq(base.id.as_str()))
                .exec(&tx)
                .await?;
        }
        finish(tx, sent).await
    }

    pub(crate) async fn settle(
        &self,
        ctx: &AfterContext,
        id: &str,
        ready: fn(&login::Model) -> bool,
        hosts: bool,
    ) -> Result<()> {
        let db = ctx.db()?;
        let Some(row) = login::Entity::find_by_id(id).one(db).await? else {
            return Ok(());
        };
        let road = self.road(ctx, &row.server_id).await?;
        if hosts && road.moves_hosts_alone() {
            let moved: Result<()> = async {
                if let Some(current) = road.hosts_on_server(&row.name).await? {
                    self.send_all(ctx, id, ready, Some(&current)).await?;
                }
                self.move_hosts(ctx, &road, id, ready).await
            }
            .await;
            if let Err(error) = moved {
                self.fail_login(db, id, &road, &error).await?;
                return Err(error);
            }
        }
        self.send_all(ctx, id, ready, None).await
    }

    async fn move_hosts(
        &self,
        ctx: &AfterContext,
        road: &Road,
        id: &str,
        ready: fn(&login::Model) -> bool,
    ) -> Result<()> {
        let db = ctx.db()?;
        let _lane = self.lanes.enter(road, db).await?;
        let tx = begin(db).await?;
        let Some(row) = login::Entity::find_by_id(id).lock_shared().one(&tx).await? else {
            return commit(tx).await;
        };
        if !ready(&row) {
            return commit(tx).await;
        }
        let moved = road.set_hosts(&row.name, &row.hosts).await;
        finish(tx, moved).await
    }

    async fn fail_login(&self, db: &Db, id: &str, road: &Road, error: &KeelError) -> Result<()> {
        login::Entity::update_many()
            .col_expr(login::Column::State, Expr::value(login::STATE_ERROR))
            .col_expr(login::Column::Error, Expr::value(error.key()))
            .col_expr(login::Column::Detail, Expr::value(road.detail_of(error)))
            .col_expr(login::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(login::Column::Id.eq(id))
            .filter(login::Column::State.is_in([login::STATE_ACTIVE, login::STATE_SUSPENDED]))
            .exec(db)
            .await?;
        Ok(())
    }

    async fn touch(&self, errand: &Errand, id: &str, touch: Touch<'_>) -> Result<Touched> {
        let db = &errand.db;
        let Some(seen) = login::Entity::find_by_id(id).one(db).await? else {
            return Ok(Touched::Done);
        };
        let road = self.road_for(errand, &seen.server_id).await?;
        let turned_off = || matches!(touch, Touch::State) && road.on_this_host && self.paused();
        let _lane = self.lanes.enter(&road, db).await?;
        let tx = begin(db).await?;
        if matches!(touch, Touch::State) {
            limit::hold_name(&tx, limit::LOGIN_NAME, &seen.server_id, &seen.name).await?;
        }
        let held = match touch {
            Touch::Password(_) => LockType::Share,
            Touch::State => LockType::NoKeyUpdate,
        };
        let mut found = login::Entity::find_by_id(id).lock(held);
        if matches!(touch, Touch::State) {
            found = found.filter(login::within_reach());
        }
        let Some(row) = found.one(&tx).await? else {
            commit(tx).await?;
            return Ok(Touched::Done);
        };
        let serving =
            matches!(touch, Touch::State) && self.in_service(&tx, &row.account_id).await?;
        if serving && turned_off() {
            commit(tx).await?;
            tracing::info!(
                login = row.name.as_str(),
                "the database server of this host is turned off; the unlock of a database user is sent when it is on again"
            );
            return Ok(Touched::Waits(None));
        }
        let sent = match touch {
            Touch::Password(_) if !login::usable(&row) => {
                commit(tx).await?;
                return Ok(Touched::Done);
            }
            Touch::Password(password) => road.set_password(&row.name, password).await,
            Touch::State if serving => road.unlock(&row.name).await,
            Touch::State => road.lock(&row.name).await,
        };
        let sent = match sent {
            Err(refused) if turned_off() => return self.owe(tx, &row, refused).await,
            sent => sent,
        };
        let failed = match (&sent, touch) {
            (Err(error), Touch::Password(_)) => Some(error),
            (Err(error), Touch::State) if !passing(error) && login::exists(&row.state) => {
                Some(error)
            }
            _ => None,
        };
        if let Some(error) = failed {
            login::Entity::update_many()
                .col_expr(login::Column::State, Expr::value(login::STATE_ERROR))
                .col_expr(login::Column::Error, Expr::value(error.key()))
                .col_expr(login::Column::Detail, Expr::value(road.detail_of(error)))
                .col_expr(login::Column::UpdatedAt, Expr::value(self.clock.now()))
                .filter(login::Column::Id.eq(id))
                .exec(&tx)
                .await?;
        }
        if sent.is_ok() && matches!(touch, Touch::Password(_)) && row.kept_secret_enc.is_some() {
            kept::spent(login::Entity::update_many())
                .filter(login::Column::Id.eq(id))
                .exec(&tx)
                .await?;
        }
        let settled = matches!(touch, Touch::State)
            && row.behind
            && match &sent {
                Ok(()) => true,
                Err(refused) if serving => lost(&road, &row.name, refused).await,
                Err(refused) => is_refusal(refused),
            };
        if settled {
            login::Entity::update_many()
                .col_expr(login::Column::Behind, Expr::value(false))
                .filter(login::Column::Id.eq(id))
                .exec(&tx)
                .await?;
        }
        finish(tx, sent).await.map(|()| Touched::Done)
    }

    async fn owe(&self, tx: Db, row: &login::Model, refused: KeelError) -> Result<Touched> {
        if !row.behind {
            login::Entity::update_many()
                .col_expr(login::Column::Behind, Expr::value(true))
                .filter(login::Column::Id.eq(row.id.as_str()))
                .exec(&tx)
                .await?;
        }
        commit(tx).await?;
        tracing::info!(
            login = row.name.as_str(),
            error = refused.key(),
            detail = ?refused.params().get("detail"),
            "the database server of this host is turned off and did not take the lock or unlock of a database user; it is sent again when it is on"
        );
        Ok(Touched::Waits(Some(refused)))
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
        if !login::sheds_rights(&row) {
            return Ok(());
        }
        let mut first = None;
        if let Some(password) = &change.password
            && let Err(error) = self
                .touch(&Errand::of(ctx)?, id, Touch::Password(password))
                .await
        {
            first.get_or_insert(error);
        }
        let rights = if change.hosts {
            self.settle(ctx, id, login::usable, true).await
        } else {
            let mut sent = Ok(());
            for database in &change.touched {
                if let Err(error) = self
                    .send_right(ctx, id, database, login::usable, None)
                    .await
                {
                    sent = Err(error);
                }
            }
            sent
        };
        if let Err(error) = rights {
            first.get_or_insert(error);
        }
        for database in &change.revoked {
            if let Err(error) = self
                .send_right(ctx, id, database, login::sheds_rights, None)
                .await
            {
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    pub(crate) async fn align(&self, errand: &Errand, ids: &[String]) -> Result<()> {
        let mut first = None;
        for id in ids {
            let Err(error) = self.touch(errand, id, Touch::State).await else {
                continue;
            };
            let server = match self.over_network(errand, id).await {
                Ok(server) => server,
                Err(unread) => {
                    tracing::error!(
                        login = id.as_str(),
                        error = %unread,
                        "the server of a database user could not be read after a failed lock or unlock"
                    );
                    None
                }
            };
            match server {
                Some(server) if passing(&error) => {
                    tracing::warn!(
                        login = id.as_str(),
                        error = error.key(),
                        detail = ?error.params().get("detail"),
                        "the server of a database user did not answer a lock or an unlock; it is sent again later"
                    );
                    self.again_later(errand, &server, id);
                }
                _ => {
                    first.get_or_insert(error);
                }
            }
        }
        first.map_or(Ok(()), Err)
    }

    pub(crate) async fn align_at_start(&self, errand: &Errand, mut left: Vec<String>) {
        let mut pauses = self.pauses.iter();
        loop {
            let mut unanswered = Vec::new();
            for id in left {
                let Err(error) = self.align(errand, std::slice::from_ref(&id)).await else {
                    continue;
                };
                tracing::error!(
                    login = id.as_str(),
                    error = error.key(),
                    detail = ?error.params().get("detail"),
                    "a database user the last run left unfinished was not locked"
                );
                if passing(&error) {
                    unanswered.push(id);
                }
            }
            left = unanswered;
            if left.is_empty() {
                return;
            }
            let Some(pause) = pauses.next() else {
                return;
            };
            tokio::time::sleep(*pause).await;
        }
    }

    pub(crate) async fn send_again(&self, errand: &Errand, server: &str) -> Result<()> {
        let mut silent = 0;
        for (_, row) in self.unsettled(errand, server).await? {
            if silent == SILENT {
                tracing::warn!(
                    server,
                    "a database server stopped answering; the rest of its locks and unlocks wait for the next hour"
                );
                break;
            }
            let Err(error) = self.touch(errand, &row.id, Touch::State).await else {
                silent = 0;
                continue;
            };
            silent = if passing(&error) { silent + 1 } else { 0 };
            tracing::warn!(
                login = row.name.as_str(),
                server,
                error = error.key(),
                detail = ?error.params().get("detail"),
                "the server of a database user did not take its lock or unlock"
            );
        }
        Ok(())
    }

    pub(crate) async fn lock_owed(&self, errand: &Errand, server: &str) -> Result<()> {
        for (serving, row) in self.unsettled(errand, server).await? {
            if serving {
                break;
            }
            let refused = match self.touch(errand, &row.id, Touch::State).await {
                Ok(Touched::Done | Touched::Waits(None)) => continue,
                Ok(Touched::Waits(Some(refused))) => refused,
                Err(error) => {
                    tracing::warn!(
                        login = row.name.as_str(),
                        error = error.key(),
                        detail = ?error.params().get("detail"),
                        "a database user of this server was not locked"
                    );
                    error
                }
            };
            if passing(&refused) {
                break;
            }
        }
        Ok(())
    }

    async fn unsettled(&self, errand: &Errand, server: &str) -> Result<Vec<(bool, login::Model)>> {
        let rows = login::Entity::find()
            .filter(login::Column::ServerId.eq(server))
            .filter(login::within_reach())
            .filter(
                Condition::any()
                    .add(login::Column::Behind.eq(true))
                    .add(login::Column::State.eq(login::STATE_ERROR)),
            )
            .order_by_asc(login::Column::Name)
            .all(&errand.db)
            .await?;
        let mut accounts: HashMap<String, bool> = HashMap::new();
        let mut found = Vec::with_capacity(rows.len());
        for row in rows {
            let serving = match accounts.get(&row.account_id) {
                Some(serving) => *serving,
                None => {
                    let serving = match self.in_service(&errand.db, &row.account_id).await {
                        Ok(serving) => serving,
                        Err(error) => {
                            tracing::error!(
                                account = row.account_id.as_str(),
                                error = %error,
                                "the account of a database user could not be read, so its lock or unlock goes last"
                            );
                            true
                        }
                    };
                    accounts.insert(row.account_id.clone(), serving);
                    serving
                }
            };
            found.push((serving, row));
        }
        found.sort_by_key(|(serving, _)| *serving);
        Ok(found)
    }

    pub(crate) async fn check_undumped(&self, errand: &Errand) -> Result<()> {
        undumped::check(
            self.ways.host.as_ref(),
            &errand.db,
            errand.origin.clone(),
            self.clock.now(),
        )
        .await
    }

    pub(crate) async fn check_uncompared(&self, errand: &Errand) -> Result<()> {
        kept::check(
            &self.ways,
            &errand.db,
            errand.origin.clone(),
            self.clock.now(),
        )
        .await
    }

    async fn over_network(&self, errand: &Errand, id: &str) -> Result<Option<String>> {
        let db = &errand.db;
        let Some(row) = login::Entity::find_by_id(id).one(db).await? else {
            return Ok(None);
        };
        Ok(server::Entity::find_by_id(row.server_id.as_str())
            .one(db)
            .await?
            .filter(|server| server.via == VIA_NETWORK)
            .map(|server| server.id))
    }

    fn again_later(&self, errand: &Errand, server: &str, id: &str) {
        let Some(turn) = self.repeats.join(server, id) else {
            return;
        };
        let effects = self.clone();
        let errand = errand.clone();
        tokio::spawn(async move { effects.repeat(&errand, turn).await });
    }

    async fn repeat(&self, errand: &Errand, mut turn: Turn) {
        let budget = self.pauses.len();
        while let Some(round) = turn.next() {
            let Some(pause) = self.pauses.get(round.tries) else {
                for id in &round.logins {
                    turn.done(id);
                    self.give_up(errand, id, UNREACHED).await;
                }
                continue;
            };
            tokio::time::sleep(*pause).await;
            for id in &round.logins {
                match self.touch(errand, id, Touch::State).await {
                    Err(error) if passing(&error) => {
                        if turn.missed(id, budget) {
                            self.give_up(errand, id, error.key()).await;
                        }
                    }
                    Err(error) => {
                        turn.done(id);
                        tracing::error!(
                            login = id.as_str(),
                            error = error.key(),
                            "the repeated lock or unlock of a database user was refused"
                        );
                    }
                    Ok(_) => turn.done(id),
                }
            }
        }
    }

    async fn give_up(&self, errand: &Errand, id: &str, key: &str) {
        if let Err(error) = self.unreached(errand, id, key).await {
            tracing::error!(
                login = id,
                error = %error,
                "the server of a database user never answered its lock or unlock and could not be marked down"
            );
        }
    }

    async fn unreached(&self, errand: &Errand, id: &str, key: &str) -> Result<()> {
        let db = &errand.db;
        let Some(row) = login::Entity::find_by_id(id).one(db).await? else {
            return Ok(());
        };
        if !row.behind {
            return Ok(());
        }
        server::Entity::update_many()
            .col_expr(server::Column::State, Expr::value(server::STATE_ERROR))
            .col_expr(server::Column::Error, Expr::value(UNREACHED))
            .col_expr(
                server::Column::Detail,
                Expr::value(format!("{}: {key}", row.name)),
            )
            .col_expr(server::Column::CheckedAt, Expr::value(self.clock.now()))
            .filter(server::Column::Id.eq(row.server_id.as_str()))
            .filter(server::Column::Via.eq(VIA_NETWORK))
            .exec(db)
            .await?;
        tracing::error!(
            login = row.name.as_str(),
            server = row.server_id.as_str(),
            "the server of a database user never answered its lock or unlock; the server is marked down"
        );
        Ok(())
    }

    pub(crate) async fn drop_logins(&self, ctx: &AfterContext, names: &[Named]) -> Result<()> {
        let db = ctx.db()?;
        let mut first = None;
        for named in names {
            if let Err(error) = self.drop_login(ctx, db, named).await {
                tracing::warn!(
                    login = named.name.as_str(),
                    server = named.server.as_str(),
                    error = error.key(),
                    detail = ?error.params().get("detail"),
                    "a deleted database user was not dropped on its server"
                );
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    async fn drop_login(&self, ctx: &AfterContext, db: &Db, named: &Named) -> Result<()> {
        let user = named.name.as_str();
        let road = self.road(ctx, &named.server).await?;
        let _lane = self.lanes.enter(&road, db).await?;
        let tx = begin(db).await?;
        limit::hold_name(&tx, limit::LOGIN_NAME, &named.server, user).await?;
        let taken = login::Entity::find()
            .filter(login::Column::ServerId.eq(named.server.as_str()))
            .filter(login::Column::Name.eq(user))
            .one(&tx)
            .await?;
        if taken.as_ref().is_some_and(login::made) {
            tracing::warn!(
                login = user,
                "another row made a database user of this name before the drop came; it is not dropped"
            );
            return commit(tx).await;
        }
        let dropped = road.drop_login(user, &named.databases).await;
        finish(tx, dropped).await
    }
}

fn transition(previous: Option<Option<bool>>, verdict: Option<Verdict>) -> Option<bool> {
    match (previous, verdict) {
        (_, None) => Some(true),
        (Some(made), Some(_)) => made,
        (None, Some(Verdict::Unknown)) => None,
        (None, Some(Verdict::Taken | Verdict::Refused)) => Some(false),
    }
}

async fn made_after_all(road: &Road, login: &str, refused: &KeelError) -> bool {
    match road.holds_login(login).await {
        Ok(true) => {
            tracing::info!(
                login,
                error = refused.key(),
                "a database user of a restored panel is on its server although its create failed; it is taken as created"
            );
            true
        }
        Ok(false) => false,
        Err(failure) => {
            tracing::warn!(
                login,
                error = failure.key(),
                "the logins of a server could not be read after a create failed; the database user waits for another retry"
            );
            false
        }
    }
}

async fn lost(road: &Road, login: &str, refused: &KeelError) -> bool {
    if !gone(refused) {
        return false;
    }
    match road.holds_login(login).await {
        Ok(held) => !held,
        Err(failure) => {
            tracing::warn!(
                login,
                error = failure.key(),
                "the logins of a server could not be read after an unlock found none; the unlock stays due"
            );
            false
        }
    }
}

pub(crate) fn passing(error: &KeelError) -> bool {
    error.code() == ErrorCode::Unavailable || error.key() == CLIENT_BUSY || disconnected(error)
}

fn disconnected(error: &KeelError) -> bool {
    error.key() == HOST_EXEC
        && detail_of(error)
            .lines()
            .any(|line| DISCONNECTED.iter().any(|code| line.starts_with(code)))
}

fn is_refusal(error: &KeelError) -> bool {
    !passing(error)
        && REFUSALS
            .iter()
            .any(|prefix| error.key().starts_with(prefix))
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct DumpStatement<'a> {
    statement: &'static str,
    database: &'a str,
    dest: &'a Dest,
}

struct Attached {
    host: Arc<dyn HostExecutor>,
    config: Arc<DatabaseConfig>,
    components: Arc<dyn Components>,
}

impl Attached {
    async fn turned_off(&self, host: &Host<'_>) -> bool {
        let services = match host.services().status().await {
            Ok(services) => services,
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "the state of {MARIADB} cannot be read, so its databases are dumped as if it ran"
                );
                return false;
            }
        };
        services.iter().any(|service| {
            service.name == MARIADB
                && RESTING.contains(&service.state.as_str())
                && (service.enabled == Some(false) || self.components.paused(ID))
        })
    }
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
            components: ctx.require::<dyn Components>()?,
        });
        Ok(())
    }

    pub(crate) async fn write(&self, dir: &BackupDir) -> Result<()> {
        let attached = self
            .attached
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))?;
        let elsewhere = database::Entity::find()
            .filter(database::Column::ServerId.ne(LOCAL))
            .filter(database::Column::State.eq(database::STATE_ACTIVE))
            .count(dir.db())
            .await?;
        if elsewhere > 0 {
            tracing::info!(
                databases = elsewhere,
                "databases on other servers are not dumped into the backup of the panel"
            );
        }
        let rows = database::Entity::find()
            .filter(database::Column::ServerId.eq(LOCAL))
            .filter(database::Column::State.eq(database::STATE_ACTIVE))
            .order_by_asc(database::Column::Name)
            .all(dir.db())
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let request = Id::generate().to_string();
        let host = attached.host.on(Origin::installation(PRODUCT, &request));
        if attached.turned_off(&host).await {
            return leave_out(dir, &rows).await;
        }
        for (at, row) in rows.iter().enumerate() {
            let file = format!("{DUMP_PREFIX}{}.sql", row.id);
            let dest = Dest::new(DUMP_ROOT, &file);
            let dumped: Result<Value> = host
                .op(
                    OP,
                    &DumpStatement {
                        statement: "dump",
                        database: &row.name,
                        dest: &dest,
                    },
                )
                .await;
            if let Err(error) = dumped {
                if attached.turned_off(&host).await {
                    return leave_out(dir, &rows[at..]).await;
                }
                return Err(error);
            }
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

async fn leave_out(dir: &BackupDir, left: &[database::Model]) -> Result<()> {
    undumped::record(dir.path(), left).await?;
    tracing::warn!(
        databases = left.len(),
        "MariaDB is turned off, so the backup of the panel carries no dumps of these databases of this server; the source {} of the archive names them",
        undumped::SOURCE
    );
    Ok(())
}

async fn copy(source: &Path, target: &Path) -> io::Result<()> {
    let meta = tokio::fs::symlink_metadata(source).await?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    tokio::fs::copy(source, target).await.map(drop)
}

pub(crate) async fn begin(db: &Db) -> Result<Db> {
    let pool = db
        .connection()
        .ok_or_else(|| KeelError::internal(MISSING).param("service", "database"))?;
    Ok(Db::from_transaction(pool.begin().await?))
}

pub(crate) async fn commit(tx: Db) -> Result<()> {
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

pub(crate) async fn granted(db: &Db, login: &str) -> Result<Vec<String>> {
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
    fn an_error_kept_in_a_row_still_reads_when_its_values_are_missing() {
        for words in [
            include_str!("../i18n/en.json"),
            include_str!("../i18n/ru.json"),
        ] {
            let words: keel::sdk::serde_json::Value =
                keel::sdk::serde_json::from_str(words).expect("a dictionary");
            for key in ["exists", "user_exists", "server_gone"] {
                let template = words["hosting"]["database"]["error"][key]
                    .as_str()
                    .expect("a message");
                let (head, _) = template.split_once(": {").expect("a value after a colon");
                assert!(!head.contains('{'), "{template}");
            }
        }
    }

    #[test]
    fn a_failed_retry_says_nothing_about_the_first_attempt_and_only_a_first_refusal_gives_false() {
        let first = None;
        assert_eq!(transition(first, None), Some(true));
        assert_eq!(transition(first, Some(Verdict::Refused)), Some(false));
        assert_eq!(transition(first, Some(Verdict::Taken)), Some(false));
        assert_eq!(transition(first, Some(Verdict::Unknown)), None);
        for verdict in [Verdict::Refused, Verdict::Taken, Verdict::Unknown] {
            assert_eq!(transition(Some(Some(true)), Some(verdict)), Some(true));
            assert_eq!(transition(Some(Some(false)), Some(verdict)), Some(false));
            assert_eq!(transition(Some(None), Some(verdict)), None);
        }
        assert_eq!(transition(Some(Some(false)), None), Some(true));
        assert_eq!(transition(Some(None), None), Some(true));
    }

    #[test]
    fn an_unanswered_call_is_repeated_and_a_refusal_is_not() {
        assert!(passing(&KeelError::unavailable("dbclient.error.connect")));
        assert!(passing(&KeelError::conflict(CLIENT_BUSY)));
        assert!(!passing(&KeelError::conflict("dbclient.error.exists")));
        assert!(!passing(&KeelError::forbidden("dbclient.error.denied")));
        assert!(is_refusal(&KeelError::forbidden("dbclient.error.denied")));
        assert!(!is_refusal(&KeelError::conflict(CLIENT_BUSY)));
        assert!(!is_refusal(&KeelError::internal("keel.error.internal")));
        let failed = |detail: &str| KeelError::internal(HOST_EXEC).param("detail", detail);
        let down = failed("ERROR 2002 (HY000): Can't connect to local server through socket");
        assert!(passing(&down) && !is_refusal(&down));
        let refused = failed("ERROR 1396 (HY000) at line 3: Operation ALTER USER failed");
        assert!(!passing(&refused) && is_refusal(&refused));
    }
}
