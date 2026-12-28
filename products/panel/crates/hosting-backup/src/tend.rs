use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use keel::sdk::system::Caller;
use keel_host::api::{Host, HostExecutor};
use keel_system::backup::api::{Copies, choices};
use keel_system::notify::api::Problems;

use crate::away::{SOURCE, Sent, begin, commit, send, stay};
use crate::count::{Moment, count};
use crate::plan::Plan;
use crate::sites::{OfASite, PROBLEM};
use crate::{STATE_ACTIVE, backup, databases, rebuild, rule, rules, run, schedule};

pub(crate) const TEND: &str = "hosting.backup.tend";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Default, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Tended {
    pub(crate) queued: u64,
    pub(crate) removed: u64,
}

pub(crate) fn tend() -> FunctionDef {
    function::<Nothing, Tended>(TEND)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Nothing>| async move {
            if call.require::<dyn Components>()?.paused(TEND) {
                return Ok(Tended::default());
            }
            come_home(&call).await?;
            let mut done = Tended::default();
            let sites = tended(&call, &mut done).await;
            let databases = databases::tended(&call, &mut done).await;
            sites.and(databases).map(|()| done)
        })
}

async fn tended<P>(call: &Call<P>, done: &mut Tended) -> Result<()> {
    let db = call.db();
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(run::origin(call));
    let mut outcome = Ok(());
    let alone = rebuild::left_alone(call).await?;
    for row in unsent(call).await? {
        if alone.contains(&row.site_id) {
            continue;
        }
        match offered(call, &host, &row).await {
            Ok(Sent::Queued) => done.queued += 1,
            Ok(Sent::Nowhere | Sent::Refused) => {}
            Err(error) => outcome = outcome.and(Err(error)),
        }
    }
    let sites: Vec<String> = backup::Entity::find()
        .select_only()
        .column(backup::Column::SiteId)
        .distinct()
        .filter(backup::Column::State.eq(STATE_ACTIVE))
        .filter(
            Condition::any()
                .add(backup::Column::StorageId.is_not_null())
                .add(backup::Column::Local.eq(false)),
        )
        .into_tuple()
        .all(db)
        .await?;
    let mut waiting = alone.clone();
    for site in sites {
        if alone.contains(&site) {
            continue;
        }
        match count(call, &OfASite(&site), &host, Moment::Hour).await {
            Ok(counted) => {
                done.removed += u64::try_from(counted.removed).unwrap_or(u64::MAX);
                if counted.is_waiting {
                    waiting.insert(site);
                }
            }
            Err(error) => {
                tracing::error!(site, error = %error, "the backups of a site could not be counted");
                waiting.insert(site);
                outcome = outcome.and(Err(error));
            }
        }
    }
    calm(call, PROBLEM, &waiting).await?;
    outcome
}

async fn offered<P>(call: &Call<P>, host: &Host<'_>, row: &backup::Model) -> Result<Sent> {
    if Plan::of_site(call.db(), &row.site_id)
        .await?
        .remote
        .is_none()
    {
        stay(call, row).await?;
        return Ok(Sent::Nowhere);
    }
    send(call, host, row).await
}

async fn come_home<P>(call: &Call<P>) -> Result<()> {
    let db = call.db();
    let mut gone = named(db).await?;
    if gone.is_empty() {
        return Ok(());
    }
    for standing in choices(db).await? {
        gone.remove(&standing.id);
    }
    if gone.is_empty() {
        return Ok(());
    }
    let gone: Vec<String> = gone.into_iter().collect();
    tracing::warn!(
        storages = gone.len(),
        "storages that are not connected any more were still named by backups and their rules, which let go of them now"
    );
    let now = call.require::<dyn Clock>()?.now();
    let tx = begin(db).await?;
    let left: Vec<String> = backup::Entity::find()
        .select_only()
        .column(backup::Column::Id)
        .filter(backup::Column::StorageId.is_in(&gone))
        .order_by_asc(backup::Column::Id)
        .lock_exclusive()
        .into_tuple()
        .all(&tx)
        .await?;
    if !left.is_empty() {
        backup::Entity::update_many()
            .set(backup::ActiveModel {
                storage_id: Set(None),
                unsent: Set(None),
                updated_at: Set(now),
                ..Default::default()
            })
            .filter(backup::Column::Id.is_in(left))
            .exec(&tx)
            .await?;
    }
    databases::come_home(&tx, &gone).await?;
    rules::without(&tx, now, &gone).await?;
    commit(tx).await
}

async fn named(db: &Db) -> Result<BTreeSet<String>> {
    let mut storages: Vec<String> = backup::Entity::find()
        .select_only()
        .column(backup::Column::StorageId)
        .distinct()
        .filter(backup::Column::StorageId.is_not_null())
        .into_tuple()
        .all(db)
        .await?;
    storages.extend(databases::storages(db).await?);
    let ruled: Vec<String> = rule::Entity::find()
        .select_only()
        .column(rule::Column::StorageId)
        .distinct()
        .filter(rule::Column::StorageId.is_not_null())
        .into_tuple()
        .all(db)
        .await?;
    storages.extend(ruled);
    let excepted: Vec<String> = schedule::Entity::find()
        .select_only()
        .column(schedule::Column::StorageId)
        .distinct()
        .filter(schedule::Column::StorageId.is_not_null())
        .into_tuple()
        .all(db)
        .await?;
    storages.extend(excepted);
    Ok(storages.into_iter().collect())
}

async fn unsent<P>(call: &Call<P>) -> Result<Vec<backup::Model>> {
    let db = call.db();
    let mut rows = backup::Entity::find()
        .filter(backup::Column::State.eq(STATE_ACTIVE))
        .filter(backup::Column::Local.eq(true))
        .filter(backup::Column::StorageId.is_not_null())
        .all(db)
        .await?;
    if rows.is_empty() {
        return Ok(rows);
    }
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let known: BTreeSet<String> = call
        .require::<dyn Copies>()?
        .of(db, SOURCE, &ids)
        .await?
        .into_iter()
        .map(|copy| copy.source_id)
        .collect();
    rows.retain(|row| !known.contains(&row.id));
    Ok(rows)
}

pub(crate) async fn calm<P>(
    call: &Call<P>,
    problem: &str,
    waiting: &BTreeSet<String>,
) -> Result<()> {
    let open = Problems::open(call.db(), problem).await?;
    if open.is_empty() {
        return Ok(());
    }
    let caller = call.require::<dyn Caller>()?;
    for raised in open {
        if !waiting.contains(&raised.subject) {
            Problems::clear(caller.as_ref(), problem, &raised.subject).await?;
        }
    }
    Ok(())
}
