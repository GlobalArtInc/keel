use std::future::Future;
use std::mem;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::{Expr, LockType};
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    Statement, TransactionTrait, UpdateMany,
};
use keel::sdk::system::AccountSource;
use keel::sdk::tokio;
use keel::types::{AccountState, ErrorCode};
use keel_host::api::{Created, Dest, HostExecutor, Origin, Removed, User, Users};

use crate::api::{HostNaming, Naming};
use crate::making::{Making, STALE, Told};
use crate::removal::{self, reason};
use crate::watch::Watches;
use crate::{PRODUCT, user};

const HOME_ROOT: &str = "www";
pub(crate) const HOME_PREFIX: &str = "keel-panel-";
const LOGIN_SHELL: &str = "/bin/bash";
const NO_LOGIN: &str = "/usr/sbin/nologin";
const ERROR_EXEC_FAILED: &str = "host.error.exec_failed";
const HOST_EXISTS: &str = "host.error.exists";
const HOST_POLICY: &str = "host.error.policy";
const DELETE_ATTEMPTS: usize = 6;
const TELL_ATTEMPTS: usize = 3;
const DELETE_PAUSE: Duration = Duration::from_secs(2);
const LOOK: Duration = Duration::from_secs(1);
const UNREAD_PAUSE: Duration = Duration::from_secs(60);
const AGAIN: Duration = Duration::from_secs(5);
const AGAIN_MAX: Duration = Duration::from_secs(300);
const UNFINISHED: &str = "hosting.user.error.unfinished";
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
    making: Arc<Making>,
    watches: Arc<Watches>,
}

struct Settled {
    locked: bool,
    adopted: bool,
    shell: bool,
}

enum Recorded {
    Made(User),
    Gone(User),
    Refused(KeelError),
}

pub(crate) struct Dropped {
    owed: removal::Model,
    pending: bool,
}

impl Dropped {
    pub(crate) fn of(row: user::Model, made: Option<User>, now: DateTime<Utc>) -> Self {
        let (uid, home) = match made {
            Some(made) => (Some(i64::from(made.uid)), Some(made.home)),
            None => (row.uid.filter(|_| row.confirmed), row.home),
        };
        Self {
            pending: row.state == user::STATE_PENDING,
            owed: removal::Model {
                id: row.id,
                name: row.name,
                uid,
                home,
                locked: false,
                confirmed: true,
                error: removal::UNTRIED.to_owned(),
                created_at: now,
            },
        }
    }

    pub(crate) fn owed(&self) -> removal::Model {
        self.owed.clone()
    }

    fn claim<'a>(&self, owed: &'a removal::Model) -> Claim<'a> {
        if self.pending || owed.uid.is_some() {
            Claim::Owed(owed)
        } else {
            Claim::of(false, owed.home.as_deref())
        }
    }
}

#[derive(Clone, Copy)]
enum Claim<'a> {
    Confirmed,
    Made(&'a User),
    Home(&'a str),
    Owed(&'a removal::Model),
    Unplaced,
}

impl<'a> Claim<'a> {
    fn of(confirmed: bool, home: Option<&'a str>) -> Self {
        match home {
            _ if confirmed => Self::Confirmed,
            Some(home) => Self::Home(home),
            None => Self::Unplaced,
        }
    }

    fn has_uid(self) -> bool {
        match self {
            Self::Made(_) => true,
            Self::Owed(row) => row.uid.is_some(),
            Self::Confirmed | Self::Home(_) | Self::Unplaced => false,
        }
    }
}

enum Outcome {
    Over,
    Made(Settled),
    Gone(User),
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
            making: call.require::<Making>()?,
            watches: call.require::<Watches>()?,
        })
    }

    pub(crate) fn started(ctx: &Context) -> Result<Self> {
        Ok(Self {
            host: ctx.require::<dyn HostExecutor>()?,
            clock: ctx.require::<dyn Clock>()?,
            naming: ctx.require::<dyn HostNaming>()?,
            accounts: ctx.require::<dyn AccountSource>()?,
            making: ctx.require::<Making>()?,
            watches: ctx.require::<Watches>()?,
        })
    }

    pub(crate) async fn create(&self, ctx: &AfterContext, id: &str) -> Result<()> {
        let db = ctx.db()?;
        let origin = origin(ctx);
        let _turn = self.making.turn(id).lock_owned().await;
        self.making.ask_again(id);
        match self.attempt(db, &origin, id).await {
            Ok(None) => Ok(()),
            Ok(Some(refusal)) => Err(refusal),
            Err(error) => {
                self.making.leave(id, self.clock.now());
                Err(error)
            }
        }
    }

    pub(crate) async fn follow(self, db: Db) {
        let mut read: Option<DateTime<Utc>> = None;
        loop {
            let now = self.clock.now();
            let due = self.making.due(now);
            if !due.is_empty() || read.is_none_or(|at| (now - at).abs() >= STALE) {
                match self.look(&db, now, due).await {
                    Ok(()) => read = Some(now),
                    Err(error) => {
                        tracing::error!(
                            error = %error,
                            "the hosting users left half created could not be read"
                        );
                        tokio::time::sleep(UNREAD_PAUSE).await;
                    }
                }
            }
            tokio::time::sleep(LOOK).await;
        }
    }

    async fn look(&self, db: &Db, now: DateTime<Utc>, due: Vec<String>) -> Result<()> {
        let stale: Vec<String> = user::Entity::find()
            .select_only()
            .column(user::Column::Id)
            .filter(user::Column::State.eq(user::STATE_PENDING))
            .filter(user::Column::UpdatedAt.lte(now - STALE))
            .order_by_asc(user::Column::Id)
            .into_tuple()
            .all(db)
            .await?;
        let mut ids = due;
        ids.extend(stale.into_iter().filter(|id| !self.making.known(id)));
        for id in ids {
            self.retry(db, &id).await;
        }
        Ok(())
    }

    async fn retry(&self, db: &Db, id: &str) {
        let Ok(_turn) = self.making.turn(id).try_lock_owned() else {
            return;
        };
        if !self.making.spent(id) {
            let request = Id::generate().to_string();
            let origin = Origin::installation(PRODUCT, &request);
            match self.attempt(db, &origin, id).await {
                Ok(None) => return,
                Ok(Some(refusal)) => {
                    tracing::error!(
                        id,
                        error = %refusal,
                        "a hosting user left half created was tried again and refused"
                    );
                    return;
                }
                Err(error) => {
                    self.making.again(id, self.clock.now());
                    tracing::warn!(
                        id,
                        error = %error,
                        "a hosting user left half created could not be brought to an end"
                    );
                }
            }
            if !self.making.spent(id) {
                return;
            }
        }
        if let Err(error) = self.give_up(db, id).await {
            self.making.again(id, self.clock.now());
            tracing::error!(
                id,
                error = %error,
                "a hosting user left half created could not be marked as failed"
            );
        }
    }

    async fn give_up(&self, db: &Db, id: &str) -> Result<()> {
        let told = self.making.told(id);
        let made = self.making.made(id);
        let name = made.as_ref().map(|made| made.name.as_str());
        let uid = made.as_ref().map(|made| made.uid);
        let on_host = match told {
            Some(Told::Made(_)) => Some(true),
            Some(Told::Lost(..) | Told::Unsure) => None,
            None => Some(false),
        };
        let update = user::Entity::update_many()
            .col_expr(user::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(user::Column::Id.eq(id))
            .filter(user::Column::State.eq(user::STATE_PENDING));
        failed(update, UNFINISHED, on_host).exec(db).await?;
        match user::Entity::find_by_id(id).one(db).await? {
            None if made.is_some() => {
                self.making.leave(id, self.clock.now());
                return Ok(());
            }
            Some(row) if row.state == user::STATE_ERROR => self.making.rest(id),
            Some(_) | None => self.making.forget(id),
        }
        tracing::error!(
            id,
            user = name,
            uid,
            "a hosting user left half created is not tried again by itself"
        );
        Ok(())
    }

    async fn attempt(&self, db: &Db, origin: &Origin, id: &str) -> Result<Option<KeelError>> {
        match self.make(db, origin, id).await? {
            Outcome::Over => {}
            Outcome::Refused(error) => {
                self.making.rest(id);
                return Ok(Some(error));
            }
            Outcome::Gone(made) => {
                tracing::warn!(
                    user = made.name.as_str(),
                    "the hosting user was deleted while the host agent made its account; the account is removed again"
                );
                self.undo(db, origin, id, &made).await?;
            }
            Outcome::Made(made) => {
                if made.locked {
                    tracing::info!(
                        id,
                        "the account of the hosting user was suspended while the host agent made it; the new account is locked"
                    );
                }
                if made.locked || made.adopted {
                    self.touch(db, origin, id, Touch::State).await?;
                }
                if made.shell {
                    self.touch(db, origin, id, Touch::Shell).await?;
                }
                self.watches.mention(db).await;
            }
        }
        self.making.forget(id);
        Ok(None)
    }

    async fn undo(&self, db: &Db, origin: &Origin, id: &str, made: &User) -> Result<()> {
        let Some(owed) = removal::find(db, id).await? else {
            tracing::warn!(
                id,
                user = made.name.as_str(),
                uid = made.uid,
                "the panel owes no removal of this account; it is left as it is"
            );
            return Ok(());
        };
        let owed = identified(owed, made);
        removal::keep(db, &owed).await?;
        if let Err(error) = self.part_with(db, origin, &owed, Claim::Made(made)).await {
            not_removed(&owed, &error);
        }
        Ok(())
    }

    async fn make(&self, db: &Db, origin: &Origin, id: &str) -> Result<Outcome> {
        let told = self.making.told(id);
        let Some(row) = user::Entity::find_by_id(id).one(db).await? else {
            return Ok(without_row(told));
        };
        if row.state != user::STATE_PENDING {
            return match told {
                Some(Told::Made(made)) if user::usable(&row) => {
                    let settled = self.settle(db, id, &made.shell).await?;
                    Ok(Outcome::Made(Settled {
                        adopted: true,
                        ..settled
                    }))
                }
                _ => Ok(Outcome::Over),
            };
        }
        let naming = self.naming.naming().await;
        let home = home_of(&naming, &row.name);
        let tx = begin(db).await?;
        hold_name(&tx, &row.name).await?;
        if user::Entity::find_by_id(id).one(&tx).await?.is_none() {
            commit(tx).await?;
            return Ok(without_row(told));
        }
        let host = self.host.on(origin.clone());
        let users = host.users();
        let asked = users.create(&row.name, Some(shell_of(row.shell)), Some(&home));
        let own = |found: &User| row.home.as_deref() == Some(found.home.as_str());
        let mut adopted = false;
        let made = match told {
            Some(Told::Lost(code, key)) => Err(KeelError::with_key(code, key)),
            Some(Told::Made(before)) => match asked.await {
                Ok(answer) => {
                    adopted = !answer.created && own(&answer.item);
                    Ok(Created {
                        created: answer.created || same(&before, &answer.item),
                        item: answer.item,
                    })
                }
                Err(error) if refused_as(error.key()).is_none() => return Err(error),
                Err(error) => Err(error),
            },
            Some(Told::Unsure) | None => asked.await.map(|answer| {
                adopted = !answer.created && own(&answer.item);
                Created {
                    created: answer.created || adopted,
                    item: answer.item,
                }
            }),
        };
        match &made {
            Ok(answer) if answer.created => {
                self.making.tell(id, Told::Made(answer.item.clone()));
            }
            Err(error) if refused_as(error.key()).is_none() => {
                self.making
                    .tell(id, Told::Lost(error.code(), error.key().to_owned()));
            }
            Err(error) if error.key() == HOST_POLICY && self.making.made(id).is_some() => {}
            Ok(_) | Err(_) => self.making.refute(id),
        }
        let recorded = self.record(&tx, id, &row.name, made, adopted).await?;
        commit(tx).await?;
        Ok(match recorded {
            Recorded::Refused(error) => Outcome::Refused(error),
            Recorded::Gone(made) => Outcome::Gone(made),
            Recorded::Made(made) => Outcome::Made(Settled {
                adopted,
                ..self.settle(db, id, &made.shell).await?
            }),
        })
    }

    async fn record(
        &self,
        tx: &Db,
        id: &str,
        name: &str,
        made: Result<Created<User>>,
        adopted: bool,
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
                    .col_expr(user::Column::Home, Expr::value(created.item.home.clone()))
                    .col_expr(user::Column::Error, Expr::value(Option::<String>::None))
                    .col_expr(user::Column::OnHost, Expr::value(Some(true)))
                    .col_expr(user::Column::Confirmed, Expr::value(true))
                    .col_expr(user::Column::Behind, Expr::value(adopted))
                    .exec(tx)
                    .await?
                    .rows_affected;
                Ok(if updated == 0 {
                    Recorded::Gone(created.item)
                } else {
                    Recorded::Made(created.item)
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
                let made = self.making.made(id).is_some();
                failed(update, key, Some(made)).exec(tx).await?;
                Ok(Recorded::Refused(if key == EXISTS {
                    taken(name)
                } else {
                    error
                }))
            }
        }
    }

    async fn settle(&self, db: &Db, id: &str, sent: &str) -> Result<Settled> {
        let tx = begin(db).await?;
        let settled = self.settled(&tx, id, sent).await?;
        commit(tx).await?;
        Ok(settled)
    }

    async fn settled(&self, tx: &Db, id: &str, sent: &str) -> Result<Settled> {
        let Some(row) = user::Entity::find_by_id(id)
            .lock_exclusive()
            .one(tx)
            .await?
        else {
            return Ok(Settled {
                locked: false,
                adopted: false,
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
        let locked = !serving && row.state != user::STATE_PENDING && row.state != user::STATE_ERROR;
        if locked {
            user::Entity::update_many()
                .col_expr(user::Column::State, Expr::value(user::STATE_SUSPENDED))
                .col_expr(user::Column::Behind, Expr::value(true))
                .col_expr(user::Column::UpdatedAt, Expr::value(self.clock.now()))
                .filter(user::Column::Id.eq(id))
                .filter(user::Column::State.eq(user::STATE_ACTIVE))
                .exec(tx)
                .await?;
        }
        Ok(Settled {
            locked,
            adopted: false,
            shell: shell_of(row.shell) != sent,
        })
    }

    pub(crate) async fn shell(&self, ctx: &AfterContext, id: &str) -> Result<()> {
        self.touch(ctx.db()?, &origin(ctx), id, Touch::Shell).await
    }

    pub(crate) async fn align(&self, ctx: &AfterContext, ids: &[String]) -> Result<()> {
        let db = ctx.db()?;
        let origin = origin(ctx);
        self.watches.mention(db).await;
        let mut first = None;
        for id in ids {
            if let Err(error) = self.touch(db, &origin, id, Touch::State).await {
                tracing::error!(
                    id,
                    error = %error,
                    "the lock or unlock of a hosting user did not reach the host; it is sent again"
                );
                let is_away = error.code() == ErrorCode::Unavailable;
                first.get_or_insert(error);
                if is_away {
                    break;
                }
            }
        }
        first.map_or(Ok(()), Err)
    }

    pub(crate) async fn finish_locks(self, db: Db) {
        let (effects, db) = (&self, &db);
        again(
            "the lock or unlock of a hosting user still waits for the host",
            || effects.look_at_locks(db),
        )
        .await;
    }

    async fn look_at_locks(&self, db: &Db) -> Result<Option<String>> {
        let ids: Vec<String> = user::Entity::find()
            .select_only()
            .column(user::Column::Id)
            .filter(user::behind())
            .order_by_asc(user::Column::Id)
            .into_tuple()
            .all(db)
            .await?;
        let request = Id::generate().to_string();
        let origin = Origin::installation(PRODUCT, &request);
        let mut left = None;
        for id in &ids {
            if let Err(error) = self.touch(db, &origin, id, Touch::State).await {
                left = Some(reason(&error));
                if error.code() == ErrorCode::Unavailable {
                    break;
                }
            }
        }
        Ok(left)
    }

    async fn touch(&self, db: &Db, origin: &Origin, id: &str, touch: Touch) -> Result<()> {
        let tx = begin(db).await?;
        let held = match touch {
            Touch::State => LockType::NoKeyUpdate,
            Touch::Shell => LockType::Share,
        };
        let Some(row) = user::Entity::find_by_id(id).lock(held).one(&tx).await? else {
            return commit(tx).await;
        };
        let due = match touch {
            Touch::State => row.behind,
            Touch::Shell => true,
        };
        if !due || !user::usable(&row) {
            return commit(tx).await;
        }
        let host = self.host.on(origin.clone());
        let users = host.users();
        let name = row.name.as_str();
        let claim = Claim::of(row.confirmed, row.home.as_deref());
        let sent = match self.holds(&users, name, claim).await {
            Ok(true) => apply(&users, &row, touch).await.map(|()| true),
            Ok(false) => Ok(false),
            Err(error) => Err(error),
        };
        let settled = match &sent {
            Ok(sent) => *sent,
            Err(error) => error.code() == ErrorCode::NotFound,
        };
        if settled && matches!(touch, Touch::State) {
            user::Entity::update_many()
                .col_expr(user::Column::Behind, Expr::value(false))
                .filter(user::Column::Id.eq(id))
                .exec(&tx)
                .await?;
        }
        finish(tx, sent.map(drop)).await
    }

    pub(crate) async fn remove(&self, ctx: &AfterContext, rows: &[Dropped]) -> Result<()> {
        let db = ctx.db()?;
        let origin = origin(ctx);
        let mut first = None;
        for row in rows {
            let id = row.owed.id.as_str();
            let _turn = self.making.turn(id).lock_owned().await;
            match self.try_removal(db, &origin, row).await {
                Ok(()) => self.making.forget(id),
                Err(error) => {
                    not_removed(&row.owed, &error);
                    first.get_or_insert(error);
                }
            }
        }
        first.map_or(Ok(()), Err)
    }

    async fn try_removal(&self, db: &Db, origin: &Origin, row: &Dropped) -> Result<()> {
        let id = row.owed.id.as_str();
        let Some(owed) = removal::find(db, id).await? else {
            return Ok(());
        };
        match self.making.made(id) {
            Some(made) => {
                let owed = identified(owed, &made);
                self.part_with(db, origin, &owed, Claim::Made(&made)).await
            }
            None => self.part_with(db, origin, &owed, row.claim(&owed)).await,
        }
    }

    async fn part_with(
        &self,
        db: &Db,
        origin: &Origin,
        owed: &removal::Model,
        claim: Claim<'_>,
    ) -> Result<()> {
        match self.told(db).await {
            Ok(()) => self.remove_one(db, origin, owed, claim).await,
            Err(error) => {
                let held = self.hold_back(db, origin, owed, reason(&error), claim);
                held.await.map(drop)
            }
        }
    }

    async fn hold_back(
        &self,
        db: &Db,
        origin: &Origin,
        owed: &removal::Model,
        why: String,
        claim: Claim<'_>,
    ) -> Result<Option<String>> {
        let mut owed = removal::Model {
            error: why,
            ..owed.clone()
        };
        match self.shut(db, origin, &owed, claim).await {
            Ok(None) => return removal::over(db, &owed.id).await.map(|()| None),
            Ok(Some(found)) => {
                owed = met(&owed, Some(&found));
                owed.locked = true;
            }
            Err(error) => {
                tracing::error!(
                    user = owed.name.as_str(),
                    error = %error,
                    "the account of a deleted hosting user is neither removed nor locked; it is tried again"
                );
                owed.error = reason(&error);
            }
        }
        removal::keep(db, &owed).await?;
        Ok(Some(owed.error))
    }

    pub(crate) async fn finish_removals(self, db: Db) {
        let (effects, db) = (&self, &db);
        let mut started = true;
        again(
            "the account of a deleted hosting user still waits for its removal",
            || effects.look_at_removals(db, mem::take(&mut started)),
        )
        .await;
    }

    async fn look_at_removals(&self, db: &Db, started: bool) -> Result<Option<String>> {
        let old = self.clock.now() - STALE;
        let rows: Vec<removal::Model> = removal::waiting(db)
            .await?
            .into_iter()
            .filter(|row| started || row.error != removal::UNTRIED || row.created_at <= old)
            .collect();
        if rows.is_empty() {
            return Ok(None);
        }
        let request = Id::generate().to_string();
        let origin = Origin::installation(PRODUCT, &request);
        let refusal = if rows.iter().any(|row| row.confirmed) {
            let told = self.watches.tell(db).await;
            told.err().map(|error| reason(&error))
        } else {
            None
        };
        let mut left = None;
        for row in rows {
            let Ok(_turn) = self.making.turn(&row.id).try_lock_owned() else {
                continue;
            };
            let Some(row) = removal::find(db, &row.id).await? else {
                continue;
            };
            if let Some(why) = self.finish(db, &origin, &row, refusal.as_deref()).await? {
                if why != row.error {
                    removal::held_up_by(db, &row.id, &why).await?;
                }
                left = Some(why);
            }
        }
        Ok(left)
    }

    async fn finish(
        &self,
        db: &Db,
        origin: &Origin,
        row: &removal::Model,
        refusal: Option<&str>,
    ) -> Result<Option<String>> {
        if !row.confirmed {
            let host = self.host.on(origin.clone());
            return match self.holds(&host.users(), &row.name, Claim::Owed(row)).await {
                Ok(false) => removal::over(db, &row.id).await.map(|()| None),
                Ok(true) => Ok(Some(row.error.clone())),
                Err(error) => Ok(Some(reason(&error))),
            };
        }
        let made = self.making.made(&row.id);
        let claim = match &made {
            Some(made) => Claim::Made(made),
            None => Claim::Owed(row),
        };
        let left = match refusal {
            Some(why) if row.locked => Some(why.to_owned()),
            Some(why) => {
                let why = why.to_owned();
                self.hold_back(db, origin, row, why, claim).await?
            }
            None => {
                let removed = self.remove_one(db, origin, row, claim).await;
                removed.err().map(|error| reason(&error))
            }
        };
        if left.is_none() {
            self.making.forget(&row.id);
        }
        Ok(left)
    }

    async fn remove_one(
        &self,
        db: &Db,
        origin: &Origin,
        owed: &removal::Model,
        claim: Claim<'_>,
    ) -> Result<()> {
        let Some(tx) = self.still_owed(db, owed).await? else {
            return Ok(());
        };
        let host = self.host.on(origin.clone());
        let users = host.users();
        let name = owed.name.as_str();
        let found = OnceLock::new();
        let removed = delete_with_retry(
            || self.take_away(&users, name, claim, &found),
            name,
            DELETE_ATTEMPTS,
            DELETE_PAUSE,
        )
        .await;
        let recorded = match &removed {
            Ok(_) => removal::over(&tx, &owed.id).await,
            Err(error) => {
                let mut owed = removal::Model {
                    error: reason(error),
                    ..met(owed, found.get())
                };
                if !owed.locked {
                    match self.lock(&users, name, claim).await {
                        Ok(locked) => owed.locked = locked.is_some(),
                        Err(error) => tracing::warn!(
                            user = name,
                            error = %error,
                            "the account that could not be removed could not be locked either"
                        ),
                    }
                }
                removal::keep(&tx, &owed).await
            }
        };
        let left = removed
            .as_ref()
            .is_ok_and(|removed| removed.home_removed == Some(false));
        finish(tx, removed.map(drop)).await.and(recorded)?;
        if left {
            tracing::warn!(
                user = name,
                "the account is removed but the host agent left its home in place; an administrator removes it on the host"
            );
        }
        Ok(())
    }

    async fn still_owed(&self, db: &Db, owed: &removal::Model) -> Result<Option<Db>> {
        let tx = begin(db).await?;
        hold_name(&tx, &owed.name).await?;
        if removal::find(&tx, &owed.id).await?.is_some() {
            if !self.is_taken(&tx, &owed.name).await? {
                return Ok(Some(tx));
            }
            removal::over(&tx, &owed.id).await?;
        }
        commit(tx).await.map(|()| None)
    }

    async fn is_taken(&self, tx: &Db, name: &str) -> Result<bool> {
        let row = user::Entity::find()
            .filter(user::Column::Name.eq(name))
            .one(tx)
            .await?;
        let is_taken =
            row.is_some_and(|row| user::may_hold(&row) || self.making.told(&row.id).is_some());
        if is_taken {
            tracing::warn!(
                user = name,
                "another hosting user has an account of this name, or may have one; it is left as it is"
            );
        }
        Ok(is_taken)
    }

    async fn told(&self, db: &Db) -> Result<()> {
        let mut attempt = 1;
        loop {
            match self.watches.tell(db).await {
                Err(error) if attempt < TELL_ATTEMPTS && error.code() != ErrorCode::Unavailable => {
                    tracing::warn!(
                        attempt,
                        error = %error,
                        "a module still counts on the uid of a hosting user that goes, telling it again"
                    );
                    tokio::time::sleep(DELETE_PAUSE).await;
                    attempt += 1;
                }
                outcome => return outcome,
            }
        }
    }

    async fn shut(
        &self,
        db: &Db,
        origin: &Origin,
        owed: &removal::Model,
        claim: Claim<'_>,
    ) -> Result<Option<User>> {
        let Some(tx) = self.still_owed(db, owed).await? else {
            return Ok(None);
        };
        let host = self.host.on(origin.clone());
        let locked = self.lock(&host.users(), &owed.name, claim).await;
        finish(tx, locked).await
    }

    async fn lock(&self, users: &Users<'_>, name: &str, claim: Claim<'_>) -> Result<Option<User>> {
        if !self.holds(users, name, claim).await? {
            return Ok(None);
        }
        match users.lock(name).await {
            Ok(found) => {
                tracing::warn!(
                    user = name,
                    "the account of a deleted hosting user cannot be removed yet, so it is locked"
                );
                Ok(Some(found))
            }
            Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn take_away(
        &self,
        users: &Users<'_>,
        name: &str,
        claim: Claim<'_>,
        seen: &OnceLock<User>,
    ) -> Result<Removed> {
        let Some(found) = self.find(users, name, claim).await? else {
            return Ok(Removed {
                removed: false,
                home_removed: None,
            });
        };
        seen.get_or_init(|| found);
        users.remove(name, true).await
    }

    async fn holds(&self, users: &Users<'_>, name: &str, claim: Claim<'_>) -> Result<bool> {
        if matches!(claim, Claim::Confirmed) {
            return Ok(true);
        }
        Ok(self.find(users, name, claim).await?.is_some())
    }

    async fn find(&self, users: &Users<'_>, name: &str, claim: Claim<'_>) -> Result<Option<User>> {
        let found = match users.get(name).await {
            Ok(found) => found,
            Err(error) if error.code() == ErrorCode::NotFound => {
                tracing::warn!(
                    user = name,
                    "the host has no account of the hosting user; nothing is sent to the host"
                );
                return Ok(None);
            }
            Err(error) if !claim.has_uid() && error.key() == HOST_POLICY => {
                tracing::warn!(
                    user = name,
                    detail = ?error.params().get("detail"),
                    "the host agent does not call the account of that name one of the panel; it is left as it is"
                );
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let ours = match claim {
            Claim::Confirmed => true,
            Claim::Made(made) => same(made, &found),
            Claim::Home(home) => found.home == home,
            Claim::Owed(row) => {
                let is_placed = match &row.home {
                    Some(home) => found.home == *home,
                    None => self.placed(users, name, &found.home).await?,
                };
                if is_placed && row.uid.is_none() {
                    return Err(unsure(name));
                }
                is_placed && row.uid == Some(i64::from(found.uid))
            }
            Claim::Unplaced => self.placed(users, name, &found.home).await?,
        };
        if !ours {
            tracing::warn!(
                user = name,
                uid = found.uid,
                home = found.home.as_str(),
                "nothing shows that the account of that name is the one of the hosting user; it is left as it is"
            );
            if claim.has_uid() {
                return Err(unsure(name));
            }
            return Ok(None);
        }
        Ok(Some(found))
    }

    async fn placed(&self, users: &Users<'_>, name: &str, home: &str) -> Result<bool> {
        let naming = self.naming.naming().await;
        match &naming.home_root {
            Some(root) if naming.is_bare() => {
                let check = users.check(name).await?;
                Ok(check
                    .homes
                    .iter()
                    .any(|placed| placed.root == *root && placed.path == home))
            }
            _ => Ok(Path::new(home)
                .file_name()
                .is_some_and(|dir| dir == strict_home(&naming, name).as_str())),
        }
    }
}

async fn apply(users: &Users<'_>, row: &user::Model, touch: Touch) -> Result<()> {
    let name = row.name.as_str();
    match touch {
        Touch::State if row.state == user::STATE_SUSPENDED => users.lock(name).await.map(drop),
        Touch::State => users.unlock(name).await.map(drop),
        Touch::Shell => users.set_shell(name, shell_of(row.shell)).await.map(drop),
    }
}

fn without_row(told: Option<Told>) -> Outcome {
    match told {
        Some(Told::Made(made)) => Outcome::Gone(made),
        Some(Told::Lost(..) | Told::Unsure) | None => Outcome::Over,
    }
}

fn unsure(name: &str) -> KeelError {
    KeelError::conflict(removal::UNSURE).param("name", name)
}

fn identified(owed: removal::Model, made: &User) -> removal::Model {
    removal::Model {
        uid: Some(i64::from(made.uid)),
        home: Some(made.home.clone()),
        ..owed
    }
}

fn met(owed: &removal::Model, found: Option<&User>) -> removal::Model {
    match found {
        Some(found) if owed.uid.is_none() => identified(owed.clone(), found),
        Some(_) | None => owed.clone(),
    }
}

fn not_removed(owed: &removal::Model, error: &KeelError) {
    tracing::error!(
        id = owed.id.as_str(),
        user = owed.name.as_str(),
        uid = owed.uid,
        error = %error,
        "the account of a deleted hosting user is not removed yet; the panel keeps its name and tries again"
    );
}

async fn again<F, Fut>(waits: &str, mut look: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Option<String>>>,
{
    let mut pause = AGAIN;
    let mut said = None;
    loop {
        let left = match look().await {
            Ok(left) => left,
            Err(error) => Some(reason(&error)),
        };
        if left != said
            && let Some(why) = &left
        {
            tracing::warn!(why, "{waits}");
        }
        pause = match left {
            Some(_) => (pause * 2).min(AGAIN_MAX),
            None => AGAIN,
        };
        said = left;
        tokio::time::sleep(pause).await;
    }
}

fn same(made: &User, found: &User) -> bool {
    made.name == found.name
        && made.uid == found.uid
        && made.gid == found.gid
        && made.home == found.home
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

async fn finish<T>(tx: Db, sent: Result<T>) -> Result<T> {
    match (sent, commit(tx).await) {
        (Ok(answer), released) => released.map(|()| answer),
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
        _ => Dest::new(HOME_ROOT, &strict_home(naming, name)),
    }
}

fn strict_home(naming: &Naming, name: &str) -> String {
    format!(
        "{HOME_PREFIX}{}",
        name.strip_prefix(naming.prefix.as_str()).unwrap_or(name)
    )
}

fn shell_of(shell: bool) -> &'static str {
    if shell { LOGIN_SHELL } else { NO_LOGIN }
}

fn origin(ctx: &AfterContext) -> Origin {
    Origin::new(PRODUCT, ctx.principal(), ctx.request_id())
}

pub(crate) fn failed(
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
