use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QuerySelect, Set};
use keel::sdk::system::Caller;
use keel_host::api::HostExecutor;
use keel_system::backup::api::{Copies, choices};
use keel_system::notify::api::Problems;

use crate::away::{SOURCE, Sent, send};
use crate::count::{PROBLEM, count};
use crate::{STATE_ACTIVE, backup, run};

pub(crate) const TEND: &str = "hosting.backup.tend";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Default, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Tended {
    queued: u64,
    removed: u64,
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
            tended(&call).await
        })
}

async fn tended<P>(call: &Call<P>) -> Result<Tended> {
    let db = call.db();
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(run::origin(call));
    let mut done = Tended::default();
    let mut outcome = Ok(());
    come_home(call).await?;
    for row in unsent(call).await? {
        match send(call, &host, &row).await {
            Ok(Sent::Queued) => done.queued += 1,
            Ok(Sent::Nowhere | Sent::Refused(_)) => {}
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
    let mut waiting = BTreeSet::new();
    for site in sites {
        match count(call, &host, &site).await {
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
    calm(call, &waiting).await?;
    outcome.map(|()| done)
}

async fn come_home<P>(call: &Call<P>) -> Result<()> {
    let db = call.db();
    let mut gone: Vec<String> = backup::Entity::find()
        .select_only()
        .column(backup::Column::StorageId)
        .distinct()
        .filter(backup::Column::StorageId.is_not_null())
        .into_tuple()
        .all(db)
        .await?;
    if gone.is_empty() {
        return Ok(());
    }
    let standing: BTreeSet<String> = choices(db)
        .await?
        .into_iter()
        .map(|storage| storage.id)
        .collect();
    gone.retain(|storage| !standing.contains(storage));
    if gone.is_empty() {
        return Ok(());
    }
    backup::Entity::update_many()
        .set(backup::ActiveModel {
            storage_id: Set(None),
            unsent: Set(None),
            updated_at: Set(call.require::<dyn Clock>()?.now()),
            ..Default::default()
        })
        .filter(backup::Column::StorageId.is_in(gone))
        .exec(db)
        .await?;
    Ok(())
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

async fn calm<P>(call: &Call<P>, waiting: &BTreeSet<String>) -> Result<()> {
    let open = Problems::open(call.db(), PROBLEM).await?;
    if open.is_empty() {
        return Ok(());
    }
    let caller = call.require::<dyn Caller>()?;
    for problem in open {
        if !waiting.contains(&problem.subject) {
            Problems::clear(caller.as_ref(), PROBLEM, &problem.subject).await?;
        }
    }
    Ok(())
}
