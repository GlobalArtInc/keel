mod accept;
mod list;
mod plan;
mod row;
mod task;
mod window;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::{IntoCondition, OnConflict};
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, NotSet, QueryFilter, QuerySelect, Set,
};
use keel::sdk::system::{ContextExt, TaskRunner};
use keel::sdk::{serde_json, tokio};
use keel::types::{ErrorCode, TaskState};
use keel_hosting_users::api::HostingUsers;
use keel_hosting_web::api::Sites;
use keel_system::backup::api::Copies;

pub(crate) use accept::{accept, preview};
pub(crate) use list::{Absence, Gone, LIST, gone, list};
pub(crate) use plan::{Share, planned};
pub(crate) use row::Column;
use row::{ActiveModel, Entity, Late, Missing, Model, left};
pub(crate) use task::{IMPORTING, UNPACKING, reached, run, start};
pub(crate) use window::{MORE, window};

use crate::STATE_ACTIVE;
use crate::away::{SOURCE as ARCHIVES, begin, commit};
use crate::back::is_there;
use crate::backup::{self, Names};
use crate::config::BackupConfig;
use crate::run::{Restored, SITE_ROW, SiteView, origin};

const SOURCE: &str = "hosting_backup.rebuild";
const WAITS: &str = "hosting.backup.error.waits";
const WAITING: &str = "waiting";
const QUEUED: &str = "queued";
const RUNNING: &str = "running";
const DONE: &str = "done";
const PARTIAL: &str = "partial";
const FAILED: &str = "failed";
const STOPPED: &str = "hosting.backup.rebuild.error.stopped";
const AWAITED: [&str; 5] = [WAITING, QUEUED, RUNNING, FAILED, PARTIAL];
const UNRESTORED: [&str; 3] = [WAITING, QUEUED, RUNNING];
const AT_REST: [&str; 3] = [WAITING, FAILED, PARTIAL];
const PAUSE: Duration = Duration::from_secs(2);
const PAUSE_MAX: Duration = Duration::from_secs(300);
const BATCH: usize = 500;

struct Watch {
    users: Arc<dyn HostingUsers>,
    sites: Arc<dyn Sites>,
    copies: Arc<dyn Copies>,
    config: Arc<BackupConfig>,
    runner: Arc<dyn TaskRunner>,
    now: DateTime<Utc>,
}

impl Watch {
    fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            users: call.require::<dyn HostingUsers>()?,
            sites: call.require::<dyn Sites>()?,
            copies: call.require::<dyn Copies>()?,
            config: call.config::<BackupConfig>()?,
            runner: call.require::<dyn TaskRunner>()?,
            now: call.require::<dyn Clock>()?.now(),
        })
    }

    fn row(
        &self,
        account: String,
        user: String,
        site: Option<String>,
        name: String,
    ) -> ActiveModel {
        ActiveModel {
            id: Set(Id::generate().to_string()),
            account_id: Set(account),
            user_id: Set(user),
            site_id: Set(site),
            name: Set(name),
            state: Set(WAITING.to_owned()),
            lost: Set(false),
            step: Set(None),
            backup_id: Set(None),
            databases: Set(Names::default()),
            postgres: Set(Names::default()),
            missing: Set(None),
            returned_at: Set(None),
            live: Set(false),
            broken: Set(false),
            late: Set(Late::default()),
            error: Set(None),
            error_params: Set(None),
            task_id: Set(None),
            started_at: Set(None),
            finished_at: Set(None),
            created_at: Set(self.now),
            updated_at: Set(self.now),
        }
    }

    async fn copied(&self, db: &Db, sites: &[String]) -> Result<BTreeSet<String>> {
        let held = held(db).await?;
        let mut copied = BTreeSet::new();
        for batch in sites.chunks(BATCH) {
            let mut rows = backup::Entity::find()
                .filter(backup::Column::SiteId.is_in(batch))
                .filter(backup::Column::State.eq(STATE_ACTIVE))
                .all(db)
                .await?;
            rows.retain(|row| brings_back(&held, row));
            let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
            let away: BTreeSet<String> = self
                .copies
                .of(db, ARCHIVES, &ids)
                .await?
                .into_iter()
                .map(|copy| copy.source_id)
                .collect();
            for row in rows {
                if copied.contains(&row.site_id) {
                    continue;
                }
                let may_be_away = !row.local || row.storage_id.is_some() || away.contains(&row.id);
                if may_be_away || is_there(Path::new(&self.config.archive_path(&row.file))).await {
                    copied.insert(row.site_id);
                }
            }
        }
        Ok(copied)
    }

    async fn record(&self, db: &Db) -> Result<()> {
        let absent = self.users.absent(db).await?;
        if absent.is_empty() {
            return Ok(());
        }
        let ids: Vec<Id> = absent.iter().map(|user| user.id).collect();
        for batch in ids.chunks(BATCH) {
            for (row, lacking) in [
                (anew(), lacks_data()),
                (from_the_start(), lacks_data().not()),
            ] {
                Entity::update_many()
                    .set(ActiveModel {
                        backup_id: Set(None),
                        updated_at: Set(self.now),
                        ..row
                    })
                    .filter(Column::UserId.is_in(batch.iter().map(ToString::to_string)))
                    .filter(Column::State.is_in(AT_REST))
                    .filter(Column::Live.eq(true))
                    .filter(lacking)
                    .exec(db)
                    .await?;
            }
        }
        let sites = self.sites.of_users(db, &ids).await?;
        let housing: BTreeSet<String> = sites.iter().map(|site| site.user.clone()).collect();
        let named: Vec<String> = sites.iter().map(|site| site.id.clone()).collect();
        let copied = self.copied(db, &named).await?;
        let mut rows: Vec<ActiveModel> = sites
            .into_iter()
            .map(|site| ActiveModel {
                lost: Set(!copied.contains(&site.id)),
                ..self.row(site.account, site.user, Some(site.id), site.domain)
            })
            .collect();
        for user in absent {
            let id = user.id.to_string();
            if !housing.contains(&id) {
                rows.push(self.row(user.account.to_string(), id, None, user.name));
            }
        }
        let mut added = 0;
        for batch in rows.chunks(BATCH) {
            added += Entity::insert_many(batch.to_vec())
                .on_conflict(OnConflict::new().do_nothing().to_owned())
                .exec_without_returning(db)
                .await?;
        }
        if added > 0 {
            tracing::warn!(
                rows = added,
                "sites and hosting users that came back with the panel are not on this server and wait for their restore; no backups of them are made until then"
            );
        }
        Ok(())
    }

    async fn is_alive(&self, task: Option<&str>) -> Result<bool> {
        let Some(task) = task.and_then(|task| task.parse::<Id>().ok()) else {
            return Ok(false);
        };
        match self.runner.state(task).await {
            Ok(state) => Ok([
                TaskState::Queued,
                TaskState::Running,
                TaskState::Interrupted,
            ]
            .contains(&state)),
            Err(error) if error.code() == ErrorCode::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn free(&self, db: &Db) -> Result<()> {
        let held: BTreeSet<Option<String>> = Entity::find()
            .select_only()
            .column(Column::TaskId)
            .distinct()
            .filter(Column::State.is_in([QUEUED, RUNNING]))
            .into_tuple()
            .all(db)
            .await?
            .into_iter()
            .collect();
        for task in held {
            if !self.is_alive(task.as_deref()).await? {
                let_go(db, self.now, task.as_deref(), &KeelError::conflict(STOPPED)).await?;
            }
        }
        Ok(())
    }

    async fn settle(&self, db: &Db) -> Result<()> {
        self.free(db).await?;
        let rows = Entity::find().all(db).await?;
        if rows.is_empty() {
            return Ok(());
        }
        let away = homeless(self.users.as_ref(), db, &rows).await?;
        let standing: BTreeSet<String> = self.sites.standing(db).await?.into_iter().collect();
        let unsettled: Vec<String> = rows
            .iter()
            .filter(|row| AT_REST.contains(&row.state.as_str()))
            .filter_map(|row| row.site_id.clone())
            .collect();
        let copied = self.copied(db, &unsettled).await?;
        let mut parted = Vec::new();
        let mut gone = Vec::new();
        let mut back = Vec::new();
        let mut lost = Vec::new();
        let mut found = Vec::new();
        for row in rows {
            if let Some(site) = &row.site_id {
                if !standing.contains(site) {
                    parted.push(site.clone());
                } else if AT_REST.contains(&row.state.as_str()) {
                    match (row.lost, copied.contains(site)) {
                        (false, false) => lost.push(row.id),
                        (true, true) if away.contains(&row.user_id) => found.push(row.id),
                        _ => {}
                    }
                }
                continue;
            }
            let user: Id = row
                .user_id
                .parse()
                .map_err(|_| KeelError::internal(SITE_ROW).param("site", row.name.as_str()))?;
            match self.users.get(db, &user).await? {
                None => gone.push(row.id),
                Some(user)
                    if user.confirmed
                        && user.home.is_some()
                        && [WAITING, FAILED].contains(&row.state.as_str()) =>
                {
                    back.push(row.id);
                }
                Some(_) => {}
            }
        }
        if !gone.is_empty() {
            forget(db, Column::Id.is_in(gone)).await?;
        }
        if !back.is_empty() {
            Entity::update_many()
                .set(finished(DONE, self.now))
                .filter(Column::Id.is_in(back))
                .filter(Column::State.is_in([WAITING, FAILED]))
                .exec(db)
                .await?;
        }
        for (rows, is_lost) in [(lost, true), (found, false)] {
            if rows.is_empty() {
                continue;
            }
            let theirs = Condition::all().add(Column::Id.is_in(rows));
            let unsettled = Column::State.is_in([WAITING, FAILED]);
            give_back(db, self.now, theirs.clone().add(unsettled)).await?;
            Entity::update_many()
                .set(ActiveModel {
                    lost: Set(is_lost),
                    updated_at: Set(self.now),
                    ..Default::default()
                })
                .filter(theirs)
                .filter(Column::State.is_in(AT_REST))
                .exec(db)
                .await?;
        }
        forget_sites(db, &parted).await
    }
}

async fn homeless(users: &dyn HostingUsers, db: &Db, rows: &[Model]) -> Result<BTreeSet<String>> {
    let lost: BTreeSet<&str> = rows
        .iter()
        .filter(|row| row.lost)
        .map(|row| row.user_id.as_str())
        .collect();
    let mut homeless = BTreeSet::new();
    for user in lost {
        let id: Id = user
            .parse()
            .map_err(|_| KeelError::internal(SITE_ROW).param("site", user))?;
        if users
            .get(db, &id)
            .await?
            .is_some_and(|found| found.home.is_none())
        {
            homeless.insert(user.to_owned());
        }
    }
    Ok(homeless)
}

fn released() -> ActiveModel {
    ActiveModel {
        step: Set(None),
        error: Set(None),
        error_params: Set(None),
        task_id: Set(None),
        started_at: Set(None),
        finished_at: Set(None),
        ..Default::default()
    }
}

fn anew() -> ActiveModel {
    ActiveModel {
        state: Set(WAITING.to_owned()),
        databases: Set(Names::default()),
        postgres: Set(Names::default()),
        late: Set(Late::default()),
        live: Set(false),
        broken: Set(false),
        ..released()
    }
}

fn from_the_start() -> ActiveModel {
    ActiveModel {
        missing: Set(None),
        returned_at: Set(None),
        ..anew()
    }
}

async fn give_back(db: &Db, now: DateTime<Utc>, only: Condition) -> Result<()> {
    let waiting = ActiveModel {
        state: Set(WAITING.to_owned()),
        backup_id: Set(None),
        updated_at: Set(now),
        ..released()
    };
    let in_part = ActiveModel {
        state: Set(PARTIAL.to_owned()),
        updated_at: Set(now),
        ..released()
    };
    for (row, was) in [
        (waiting, Column::Live.eq(false)),
        (in_part, Column::Live.eq(true)),
    ] {
        Entity::update_many()
            .set(row)
            .filter(only.clone())
            .filter(was)
            .exec(db)
            .await?;
    }
    Ok(())
}

fn failed(error: &KeelError, now: DateTime<Utc>) -> ActiveModel {
    ActiveModel {
        error: Set(Some(error.key().to_owned())),
        error_params: Set(Some(Value::Object(error.params().clone()))),
        broken: Set(true),
        ..finished(FAILED, now)
    }
}

async fn let_go(db: &Db, now: DateTime<Utc>, task: Option<&str>, error: &KeelError) -> Result<()> {
    let theirs = match task {
        Some(task) => Column::TaskId.eq(task),
        None => Column::TaskId.is_null(),
    };
    Entity::update_many()
        .set(failed(error, now))
        .filter(theirs.clone())
        .filter(Column::State.eq(RUNNING))
        .exec(db)
        .await?;
    let queued = Condition::all().add(theirs).add(Column::State.eq(QUEUED));
    give_back(db, now, queued).await
}

fn finished(state: &str, now: DateTime<Utc>) -> ActiveModel {
    ActiveModel {
        state: Set(state.to_owned()),
        step: Set(None),
        error: Set(None),
        error_params: Set(None),
        finished_at: Set(Some(now)),
        updated_at: Set(now),
        ..Default::default()
    }
}

pub(crate) fn source() -> BackupSource {
    BackupSource::new(SOURCE, |_| async { Ok(()) }).restore(|dir: BackupDir| async move {
        forget(dir.db(), Column::State.eq(DONE)).await?;
        let in_part = ActiveModel {
            state: Set(PARTIAL.to_owned()),
            ..released()
        };
        for (row, was) in [
            (anew(), Column::Live.eq(false)),
            (in_part, Column::Live.eq(true)),
        ] {
            Entity::update_many()
                .set(row)
                .filter(was)
                .exec(dir.db())
                .await?;
        }
        Ok(())
    })
}

pub(crate) async fn watch(ctx: Context) -> Result<()> {
    let users = ctx.require::<dyn HostingUsers>()?;
    let sites = ctx.require::<dyn Sites>()?;
    let copies = ctx.require::<dyn Copies>()?;
    let config = ctx.config::<BackupConfig>()?;
    let runner = ctx.require::<dyn TaskRunner>()?;
    let clock = ctx.require::<dyn Clock>()?;
    let db = ctx.db();
    ctx.spawn(async move {
        let mut pause = PAUSE;
        loop {
            let watch = Watch {
                users: Arc::clone(&users),
                sites: Arc::clone(&sites),
                copies: Arc::clone(&copies),
                config: Arc::clone(&config),
                runner: Arc::clone(&runner),
                now: clock.now(),
            };
            match looked(&watch, &db).await {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => tracing::warn!(
                    error = %error,
                    "the sites that wait for their restore could not be found out; the panel looks again"
                ),
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(PAUSE_MAX);
        }
    });
    Ok(())
}

async fn looked(watch: &Watch, db: &Db) -> Result<bool> {
    let is_compared = watch.users.unconfirmed(db).await?.is_empty();
    watch.record(db).await?;
    watch.settle(db).await?;
    Ok(is_compared)
}

pub(crate) async fn note<P>(call: &Call<P>, tx: &Db) -> Result<()> {
    let watch = Watch::of(call)?;
    watch.record(tx).await?;
    watch.settle(tx).await
}

pub(crate) async fn expect(call: Call<Value>) -> Result<()> {
    Watch::of(&call)?.record(call.tx()?).await
}

pub(crate) async fn forget(db: &Db, filter: impl IntoCondition) -> Result<()> {
    Entity::delete_many()
        .filter(filter.into_condition())
        .exec(db)
        .await?;
    Ok(())
}

pub(crate) async fn forget_sites(db: &Db, sites: &[String]) -> Result<()> {
    if sites.is_empty() {
        return Ok(());
    }
    let theirs = Column::SiteId.is_in(sites.iter().map(String::as_str));
    let unsettled = Condition::all()
        .add(theirs.clone())
        .add(Column::State.is_in(AWAITED));
    Entity::delete_many()
        .filter(unsettled.clone())
        .filter(Column::Databases.eq(Names::default()))
        .filter(Column::Postgres.eq(Names::default()))
        .exec(db)
        .await?;
    Entity::update_many()
        .set(ActiveModel {
            state: Set(DONE.to_owned()),
            step: Set(None),
            ..Default::default()
        })
        .filter(unsettled)
        .exec(db)
        .await?;
    let awaiting: BTreeSet<String> = Entity::find()
        .select_only()
        .column(Column::UserId)
        .filter(Column::State.is_in(AWAITED))
        .filter(Column::Lost.eq(false))
        .into_tuple::<String>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let settled = Entity::find().filter(theirs).all(db).await?;
    let spent: Vec<String> = settled
        .into_iter()
        .filter(|row| !(row.has_databases_back() && awaiting.contains(&row.user_id)))
        .map(|row| row.id)
        .collect();
    if !spent.is_empty() {
        forget(db, Column::Id.is_in(spent)).await?;
    }
    Ok(())
}

pub(crate) async fn forget_users(call: Call<Value>) -> Result<()> {
    let ids: Vec<Id> = serde_json::from_value(call.params()["ids"].clone())?;
    let ids = ids.iter().map(ToString::to_string);
    forget(call.tx()?, Column::UserId.is_in(ids)).await
}

fn protected() -> Condition {
    let failed_away = Condition::all()
        .add(Column::State.eq(FAILED))
        .add(Column::Live.eq(false));
    let not_back = Condition::any()
        .add(Column::State.is_in(UNRESTORED))
        .add(failed_away);
    Condition::all().add(not_back).add(Column::Lost.eq(false))
}

fn lacks_data() -> Condition {
    Condition::any()
        .add(Column::Missing.is_null())
        .add(Column::Missing.ne(Missing::default()))
}

fn once_back() -> Condition {
    Condition::all()
        .add(Column::State.is_in(AWAITED))
        .add(Column::SiteId.is_not_null())
        .add(Column::ReturnedAt.is_not_null())
}

fn holding() -> Condition {
    once_back().add(lacks_data())
}

pub(crate) enum Hold {
    Nothing,
    Until(DateTime<Utc>),
    Everything,
}

impl Hold {
    pub(crate) async fn of(db: &Db, site: &str) -> Result<Self> {
        let broken = Entity::find()
            .filter(Column::SiteId.eq(site))
            .filter(Column::State.is_in(AWAITED))
            .filter(Column::Live.eq(true))
            .filter(Column::Broken.eq(true))
            .one(db)
            .await?;
        if broken.is_some() {
            return Ok(Self::Everything);
        }
        let until = Entity::find()
            .select_only()
            .column(Column::ReturnedAt)
            .filter(Column::SiteId.eq(site))
            .filter(holding())
            .into_tuple::<DateTime<Utc>>()
            .one(db)
            .await?;
        Ok(until.map_or(Self::Nothing, Self::Until))
    }

    pub(crate) fn covers(&self, made: DateTime<Utc>) -> bool {
        match self {
            Self::Nothing => false,
            Self::Until(returned) => made <= *returned,
            Self::Everything => true,
        }
    }
}

async fn held(db: &Db) -> Result<BTreeMap<String, DateTime<Utc>>> {
    Ok(Entity::find()
        .select_only()
        .column(Column::SiteId)
        .column(Column::ReturnedAt)
        .filter(once_back())
        .filter(Column::Live.eq(true))
        .filter(lacks_data().add(Column::Broken.eq(true)))
        .into_tuple::<(String, DateTime<Utc>)>()
        .all(db)
        .await?
        .into_iter()
        .collect())
}

fn brings_back(held: &BTreeMap<String, DateTime<Utc>>, row: &backup::Model) -> bool {
    held.get(&row.site_id)
        .is_none_or(|until| row.created_at <= *until)
}

pub(crate) async fn awaited(db: &Db) -> Result<BTreeSet<String>> {
    Ok(Entity::find()
        .select_only()
        .column(Column::SiteId)
        .filter(Column::SiteId.is_not_null())
        .filter(protected())
        .into_tuple::<String>()
        .all(db)
        .await?
        .into_iter()
        .collect())
}

pub(crate) async fn left_alone<P>(call: &Call<P>) -> Result<BTreeSet<String>> {
    let db = call.db();
    let users = call.require::<dyn HostingUsers>()?;
    let mut away = users.unconfirmed(db).await?;
    away.extend(users.absent(db).await?);
    let away: Vec<Id> = away.into_iter().map(|user| user.id).collect();
    let sites = call.require::<dyn Sites>()?.of_users(db, &away).await?;
    let mut alone = awaited(db).await?;
    alone.extend(sites.into_iter().map(|site| site.id));
    Ok(alone)
}

pub(crate) async fn awaits(db: &Db, site: &str) -> Result<bool> {
    let awaiting = Entity::find()
        .filter(Column::SiteId.eq(site))
        .filter(protected())
        .one(db)
        .await?;
    Ok(awaiting.is_some())
}

pub(crate) async fn refuse(db: &Db, site: &SiteView) -> Result<()> {
    if awaits(db, &site.id).await? {
        return Err(KeelError::conflict(WAITS).param("site", site.domain.as_str()));
    }
    Ok(())
}

pub(crate) async fn lacks_php<P>(call: &Call<P>, site: &str) -> Result<bool> {
    let db = call.db();
    let row = Entity::find()
        .filter(Column::SiteId.eq(site))
        .filter(Column::State.ne(DONE))
        .one(db)
        .await?;
    if row.is_none() {
        return Ok(false);
    }
    let lacking = call
        .require::<dyn Sites>()?
        .php_lacking(db, origin(call), &[site.to_owned()])
        .await?;
    Ok(!lacking.is_empty())
}

fn joined(back: Names, restored: &[String]) -> Names {
    let mut names = back.0;
    for name in restored {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    Names(names)
}

async fn still_missing(db: &Db, row: &Model) -> Result<Missing> {
    let Some(mut missing) = row.missing.clone() else {
        return Ok(Missing::default());
    };
    let others = Entity::find()
        .filter(Column::UserId.eq(row.user_id.as_str()))
        .filter(Column::Id.ne(row.id.as_str()))
        .all(db)
        .await?;
    for other in others {
        let back = other.proven();
        missing.databases = left(&missing.databases, &back.databases);
        missing.postgres = left(&missing.postgres, &back.postgres);
    }
    Ok(missing)
}

pub(crate) async fn returned(
    db: &Db,
    now: DateTime<Utc>,
    from: &backup::Model,
    restored: &Restored,
    share: Option<&Share>,
    lacks_php: bool,
) -> Result<()> {
    let missing = Missing::of(from, restored, share);
    let tx = begin(db).await?;
    let row = Entity::find()
        .filter(Column::SiteId.eq(from.site_id.as_str()))
        .lock_exclusive()
        .one(&tx)
        .await?;
    if let Some(row) = row {
        let holders = Entity::find()
            .filter(Column::UserId.eq(row.user_id.as_str()))
            .filter(holding())
            .all(&tx)
            .await?;
        let is_holding = holders.iter().any(|holder| holder.id == row.id);
        let after: Vec<Model> = holders
            .into_iter()
            .filter(|holder| holder.returned_at.is_some_and(|at| at < from.created_at))
            .collect();
        let is_late = after.iter().any(|holder| holder.id == row.id);
        let late = row.late.after(restored, &after);
        let settled = if row.state == DONE {
            ActiveModel {
                updated_at: Set(now),
                ..Default::default()
            }
        } else {
            let missing = if is_late {
                row.missing.clone().unwrap_or_default().with(missing)
            } else {
                let before = still_missing(&tx, &row).await?;
                before.after(restored, missing)
            };
            let is_whole = !is_late && !lacks_php && missing.is_empty();
            let state = if is_whole { DONE } else { PARTIAL };
            let first = row.returned_at.filter(|_| is_holding);
            ActiveModel {
                backup_id: Set(Some(from.id.clone())),
                lost: Set(false),
                live: Set(true),
                broken: Set(false),
                missing: if is_late && missing.is_empty() {
                    NotSet
                } else {
                    Set((!is_whole).then_some(missing))
                },
                returned_at: Set(first.or(Some(now))),
                ..finished(state, now)
            }
        };
        Entity::update_many()
            .set(ActiveModel {
                databases: Set(joined(row.databases, &restored.databases)),
                postgres: Set(joined(row.postgres, &restored.postgres)),
                late: Set(late),
                ..settled
            })
            .filter(Column::Id.eq(row.id))
            .exec(&tx)
            .await?;
    }
    commit(tx).await
}
