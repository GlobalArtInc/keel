use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::system::TaskRunner;
use keel::types::Scope;
use keel_system::tasks::api::waiting;

use crate::functions::{CREATE, RUN, Started, ready, run_of, under_the_rule};
use crate::{CLASS, MANAGE, STATE_PENDING, backup, rule, schedule};

pub(crate) const RUN_NOW: &str = "hosting.backup.rules.run";
const MISSING: &str = "hosting.backup.schedule.error.id";
const ID_MAX: usize = 64;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Chosen {
    #[schemars(length(min = 1), inner(length(min = 1, max = ID_MAX)))]
    ids: Vec<String>,
}

async fn sites_of(call: &Call<Chosen>) -> Result<BTreeSet<String>> {
    let tx = call.tx()?;
    rule::of_sites().lock_exclusive().one(tx).await?;
    let (all_sites, own): (Vec<&str>, Vec<&str>) = call
        .params()
        .ids
        .iter()
        .map(String::as_str)
        .partition(|id| *id == rule::SITES);
    let exceptions = schedule::Entity::find()
        .filter(schedule::Column::Id.is_in(own.iter().copied()))
        .order_by_asc(schedule::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?;
    if let Some(unknown) = own
        .iter()
        .find(|id| !exceptions.iter().any(|known| known.id == **id))
    {
        return Err(KeelError::not_found(MISSING).param("id", *unknown));
    }
    let mut sites: BTreeSet<String> = exceptions.into_iter().map(|own| own.site_id).collect();
    if !all_sites.is_empty() {
        sites.extend(under_the_rule(call, tx).await?);
    }
    Ok(sites)
}

async fn underway(tx: &Db) -> Result<BTreeSet<String>> {
    let mut sites = BTreeSet::new();
    for function in [RUN, CREATE] {
        let tasks = waiting(tx, CLASS, function).await?;
        sites.extend(
            tasks
                .iter()
                .filter_map(|params| params["site"].as_str())
                .map(str::to_owned),
        );
    }
    let being_made: Vec<String> = backup::Entity::find()
        .select_only()
        .column(backup::Column::SiteId)
        .distinct()
        .filter(backup::Column::State.eq(STATE_PENDING))
        .into_tuple()
        .all(tx)
        .await?;
    sites.extend(being_made);
    Ok(sites)
}

async fn started(call: &Call<Chosen>) -> Result<Started> {
    let mut sites = sites_of(call).await?;
    let tx = call.tx()?;
    let underway = underway(tx).await?;
    sites.retain(|site| !underway.contains(site));
    let sites = ready(call, sites.into_iter().collect()).await?;
    let runner = call.require::<dyn TaskRunner>()?;
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions(vec![RUN.to_owned()]);
    let mut tasks = Vec::with_capacity(sites.len());
    for site in &sites {
        let task = run_of(site, principal.clone(), call.request_id());
        tasks.push(runner.enqueue(tx, task).await?);
    }
    call.after_commit(move |_| async move {
        for task in tasks {
            runner.wake(task).await?;
        }
        Ok(())
    });
    Ok(Started {
        started: u64::try_from(sites.len()).unwrap_or(u64::MAX),
    })
}

pub(crate) fn run() -> FunctionDef {
    function::<Chosen, Started>(RUN_NOW)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("ids")
        .unowned()
        .handler(|call: Call<Chosen>| async move { started(&call).await })
}
