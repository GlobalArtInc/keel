mod plan;
mod row;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::{IntoCondition, OnConflict};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set};
use keel::sdk::system::ContextExt;
use keel::sdk::{serde_json, tokio};
use keel_hosting_users::api::HostingUsers;
use keel_hosting_web::api::Sites;
use keel_system::backup::api::Copies;

pub(crate) use plan::{Share, planned};
pub(crate) use row::Column;
use row::{ActiveModel, Entity};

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
const AWAITED: [&str; 4] = [WAITING, QUEUED, RUNNING, FAILED];
const PAUSE: Duration = Duration::from_secs(2);
const PAUSE_MAX: Duration = Duration::from_secs(300);
const BATCH: usize = 500;

struct Watch {
    users: Arc<dyn HostingUsers>,
    sites: Arc<dyn Sites>,
    copies: Arc<dyn Copies>,
    config: Arc<BackupConfig>,
    now: DateTime<Utc>,
}

impl Watch {
    fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            users: call.require::<dyn HostingUsers>()?,
            sites: call.require::<dyn Sites>()?,
            copies: call.require::<dyn Copies>()?,
            config: call.config::<BackupConfig>()?,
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
            step: Set(None),
            backup_id: Set(None),
            databases: Set(Names::default()),
            postgres: Set(Names::default()),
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
        let mut copied = BTreeSet::new();
        for batch in sites.chunks(BATCH) {
            let rows = backup::Entity::find()
                .filter(backup::Column::SiteId.is_in(batch))
                .filter(backup::Column::State.eq(STATE_ACTIVE))
                .all(db)
                .await?;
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
        let sites = self.sites.of_users(db, &ids).await?;
        let housing: BTreeSet<String> = sites.iter().map(|site| site.user.clone()).collect();
        let named: Vec<String> = sites.iter().map(|site| site.id.clone()).collect();
        let copied = self.copied(db, &named).await?;
        let mut rows: Vec<ActiveModel> = sites
            .into_iter()
            .filter(|site| copied.contains(&site.id))
            .map(|site| self.row(site.account, site.user, Some(site.id), site.domain))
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

    async fn settle(&self, db: &Db) -> Result<()> {
        let rows = Entity::find().all(db).await?;
        if rows.is_empty() {
            return Ok(());
        }
        let standing: BTreeSet<String> = self.sites.standing(db).await?.into_iter().collect();
        let unsettled: Vec<String> = rows
            .iter()
            .filter(|row| [WAITING, FAILED].contains(&row.state.as_str()))
            .filter_map(|row| row.site_id.clone())
            .collect();
        let copied = self.copied(db, &unsettled).await?;
        let mut parted = Vec::new();
        let mut gone = Vec::new();
        let mut back = Vec::new();
        for row in rows {
            if let Some(site) = &row.site_id {
                let is_unsettled = [WAITING, FAILED].contains(&row.state.as_str());
                if !standing.contains(site) || (is_unsettled && !copied.contains(site)) {
                    parted.push(site.clone());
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
        forget_sites(db, &parted).await
    }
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
        forget(dir.db(), Column::State.is_in([DONE, PARTIAL])).await?;
        Entity::update_many()
            .set(ActiveModel {
                state: Set(WAITING.to_owned()),
                step: Set(None),
                error: Set(None),
                error_params: Set(None),
                task_id: Set(None),
                started_at: Set(None),
                finished_at: Set(None),
                ..Default::default()
            })
            .exec(dir.db())
            .await?;
        Ok(())
    })
}

pub(crate) async fn watch(ctx: Context) -> Result<()> {
    let users = ctx.require::<dyn HostingUsers>()?;
    let sites = ctx.require::<dyn Sites>()?;
    let copies = ctx.require::<dyn Copies>()?;
    let config = ctx.config::<BackupConfig>()?;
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
    Entity::delete_many()
        .filter(theirs.clone())
        .filter(Column::State.is_in(AWAITED))
        .exec(db)
        .await?;
    let awaiting: BTreeSet<String> = Entity::find()
        .select_only()
        .column(Column::UserId)
        .filter(Column::State.is_in(AWAITED))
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

pub(crate) async fn awaited(db: &Db) -> Result<BTreeSet<String>> {
    Ok(Entity::find()
        .select_only()
        .column(Column::SiteId)
        .filter(Column::SiteId.is_not_null())
        .filter(Column::State.is_in(AWAITED))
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
    let waiting = Entity::find()
        .filter(Column::SiteId.eq(site))
        .filter(Column::State.is_in(AWAITED))
        .one(db)
        .await?;
    Ok(waiting.is_some())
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

fn are_among(wanted: &[String], found: &[String]) -> bool {
    wanted.iter().all(|name| found.contains(name))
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

pub(crate) async fn returned(
    db: &Db,
    now: DateTime<Utc>,
    from: &backup::Model,
    restored: &Restored,
    share: Option<&Share>,
    lacks_php: bool,
) -> Result<()> {
    let (databases, postgres, without) = match share {
        Some(share) => (&share.databases, &share.postgres, share.without.as_slice()),
        None => (&from.databases.0, &from.postgres.0, [].as_slice()),
    };
    let is_whole = !lacks_php
        && !from.is_incomplete()
        && without.is_empty()
        && are_among(databases, &restored.databases)
        && are_among(postgres, &restored.postgres)
        && are_among(&from.mailboxes.0, &restored.mailboxes);
    let state = if is_whole { DONE } else { PARTIAL };
    let tx = begin(db).await?;
    let row = Entity::find()
        .filter(Column::SiteId.eq(from.site_id.as_str()))
        .filter(Column::State.ne(DONE))
        .lock_exclusive()
        .one(&tx)
        .await?;
    if let Some(row) = row {
        Entity::update_many()
            .set(ActiveModel {
                backup_id: Set(Some(from.id.clone())),
                databases: Set(joined(row.databases, &restored.databases)),
                postgres: Set(joined(row.postgres, &restored.postgres)),
                ..finished(state, now)
            })
            .filter(Column::Id.eq(row.id))
            .exec(&tx)
            .await?;
    }
    commit(tx).await
}
