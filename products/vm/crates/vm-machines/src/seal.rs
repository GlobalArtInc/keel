use std::sync::Mutex;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::sea_query::Query;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, EntityTrait, QueryFilter, QuerySelect, Set,
};
use keel::sdk::system::{CallerOptions, TaskRunner};
use keel::sdk::tokio::time::Instant;
use keel::sdk::{TaskHandle, serde_json};
use keel::types::TaskState;
use keel_system::cron::api::owner;
use keel_vm_agent::hypervisor::DomainState;
use keel_vm_agent::names::{HOST_INVENTORY, SEED_WRITE};
use keel_vm_agent::ops::host::{HostInventory, InventoryArgs};
use keel_vm_agent::ops::seed::{SeedAddress, SeedSources, SeedWriteArgs};

use crate::api::Machines;
use crate::config::MachineConfig;
use crate::drive::{
    Halt, Heed, Links, Operations, PAGE, SECOND, Step, Tries, detail_of, is_due, named,
};
use crate::machine;
use crate::operation::{self, row};
use crate::run::{CLASS, Work, end_of, queue};
use crate::state::State;
use crate::view::within_transaction;

const SEAL: &str = "vm.machine.seal";
const TEND: &str = "vm.machine.seal.tend";
const DONE: &str = "vm.machine.seal.done";
const SEALING: &str = "vm.machine.task.seal";
const AT_ONCE: usize = 20;
const AGAIN_AFTER: TimeDelta = TimeDelta::hours(1);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Seal {
    machine: Id,
    operation: Id,
    epoch: i64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Tend {
    machine: Id,
    epoch: i64,
    is_running: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Sealed {
    machine: Id,
    epoch: i64,
    instance: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Waiting {
    machine: Id,
    epoch: i64,
    is_counted: bool,
}

struct Sealing<'a> {
    links: &'a Links,
    task: Option<&'a TaskHandle>,
    machine: &'a machine::Model,
    seal: Seal,
    looked: Mutex<Option<Instant>>,
}

pub(crate) struct StoredMachines;

#[async_trait]
impl Machines for StoredMachines {
    async fn is_sealed(&self, db: &Db, id: &Id) -> Result<bool> {
        let machine = machine::Entity::find_by_id(id.to_string()).one(db).await?;
        Ok(machine.is_some_and(|machine| machine.seed_sealed))
    }
}

fn unsealed() -> Condition {
    let with_an_open_operation = Query::select()
        .column(row::Column::MachineId)
        .from(row::Entity)
        .and_where(row::Column::EndedAt.is_null())
        .to_owned();
    Condition::all()
        .add(machine::Column::SeedSealed.eq(false))
        .add(machine::Column::DeletedAt.is_null())
        .add(machine::Column::Id.not_in_subquery(with_an_open_operation))
}

fn uncounted_or_ripe(before: DateTime<Utc>) -> Condition {
    let started = Condition::any()
        .add(machine::Column::StartedAt.is_null())
        .add(machine::Column::StartedAt.lte(before));
    unsealed()
        .add(machine::Column::State.eq(State::Running.as_str()))
        .add(machine::Column::Want.eq(State::Running.as_str()))
        .add(started)
}

fn same(epoch: i64, instance: &str) -> Condition {
    unsealed()
        .add(machine::Column::Epoch.eq(epoch))
        .add(machine::Column::Instance.eq(instance))
}

fn runs(seen: Option<(DomainState, Option<i64>)>, epoch: i64) -> Option<bool> {
    match seen {
        Some((DomainState::Running, seen)) => (seen == Some(epoch)).then_some(true),
        Some((DomainState::Unknown, _)) => None,
        Some(_) | None => Some(false),
    }
}

async fn is_free(
    runner: &dyn TaskRunner,
    machine: &machine::Model,
    now: DateTime<Utc>,
) -> Result<bool> {
    let end = end_of(runner, machine.seal_task_id.as_deref()).await?;
    Ok(match end {
        None => false,
        Some(TaskState::Failed | TaskState::Cancelled) => machine
            .seal_asked_at
            .is_none_or(|asked| now - asked >= AGAIN_AFTER),
        Some(_) => true,
    })
}

async fn candidates(links: &Links, node: &Id) -> Result<Vec<Waiting>> {
    let now = links.clock.now();
    let found = machine::Entity::find()
        .filter(machine::Column::NodeId.eq(node.to_string()))
        .filter(uncounted_or_ripe(now - links.config.seal_after()))
        .all(&links.db)
        .await?;
    let mut candidates = Vec::new();
    for machine in found {
        let is_counted = machine.started_at.is_some();
        if is_counted && !is_free(links.runner.as_ref(), &machine, now).await? {
            continue;
        }
        candidates.push(Waiting {
            machine: machine.id.parse().map_err(|_| machine.unreadable("id"))?,
            epoch: machine.epoch,
            is_counted,
        });
    }
    candidates.sort_unstable();
    Ok(candidates)
}

pub(crate) async fn look(operations: &Operations, node: Id) -> Result<()> {
    let links = operations.links()?;
    let mut waiting = candidates(links, &node).await?;
    if waiting.is_empty() {
        return Ok(());
    }
    let remote = links.nodes.host(&node, &Id::generate().to_string())?;
    let mut left = AT_ONCE;
    let mut after = None;
    while !waiting.is_empty() {
        let page = InventoryArgs { after, limit: PAGE };
        let told = remote.op::<_, HostInventory>(HOST_INVENTORY, &page).await;
        let HostInventory { machines, next, .. } = match told {
            Ok(told) => told,
            Err(error) => {
                tracing::warn!(%node, error = %error, "which machines run is not known, and no settings disk is sealed until the next look at the node");
                return Ok(());
            }
        };
        if next.is_some() && next <= after {
            tracing::warn!(%node, "the node tells its machines without an end, and no settings disk is sealed until the next look at it");
            return Ok(());
        }
        let passed = next.map_or(waiting.len(), |next| {
            waiting.partition_point(|waiting| waiting.machine <= next)
        });
        for Waiting {
            machine,
            epoch,
            is_counted,
        } in waiting.drain(..passed)
        {
            let seen = machines.iter().find(|seen| seen.id == machine);
            let seen = seen.map(|seen| (seen.state, seen.epoch));
            let Some(is_running) = runs(seen, epoch) else {
                continue;
            };
            if !is_running && !is_counted {
                continue;
            }
            if left == 0 {
                return Ok(());
            }
            left -= 1;
            let params = serde_json::to_value(Tend {
                machine,
                epoch,
                is_running,
            })?;
            let options = CallerOptions::default();
            if let Err(error) = links.caller.call(owner(), TEND, params, options).await {
                tracing::error!(%machine, error = %error, "a settings disk that holds secrets is left as it is, the next look at the node tries again");
            }
        }
        after = next;
    }
    Ok(())
}

pub(crate) fn tend() -> FunctionDef {
    function::<Tend, ()>(TEND)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("machine")
        .handler(|call: Call<Tend>| async move { tended(&call).await })
}

async fn tended(call: &Call<Tend>) -> Result<()> {
    let Tend {
        machine,
        epoch,
        is_running,
    } = *call.params();
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    let runner = call.require::<dyn TaskRunner>()?;
    let before = now - call.config::<MachineConfig>()?.seal_after();
    let Some(found) = held(tx, &machine, uncounted_or_ripe(before)).await? else {
        return Ok(());
    };
    let is_counted = found.started_at.is_some();
    if found.epoch != epoch || (is_counted && !is_free(runner.as_ref(), &found, now).await?) {
        return Ok(());
    }
    let mut kept = machine::ActiveModel {
        id: Set(found.id.clone()),
        ..Default::default()
    };
    match (is_counted, is_running) {
        (false, false) => return Ok(()),
        (false, true) => kept.started_at = Set(Some(now)),
        (true, false) => kept.started_at = Set(None),
        (true, true) => {
            let node = found.node_id.parse::<Id>();
            let work = Work {
                function: SEAL,
                params: serde_json::to_value(Seal {
                    machine,
                    operation: Id::generate(),
                    epoch,
                })?,
                title: SEALING,
                machine: &found.id,
                name: &found.name,
                node: &node.map_err(|_| found.unreadable("node"))?,
            };
            kept.seal_task_id = Set(Some(queue(call, work).await?.to_string()));
            kept.seal_asked_at = Set(Some(now));
        }
    }
    kept.update(tx).await?;
    Ok(())
}

async fn held(tx: &Db, machine: &Id, rule: Condition) -> Result<Option<machine::Model>> {
    within_transaction(tx)?;
    let by_id = machine::Entity::find_by_id(machine.to_string());
    by_id.clone().lock_exclusive().one(tx).await?;
    Ok(by_id.filter(rule).one(tx).await?)
}

pub(crate) fn seal(operations: Arc<Operations>) -> FunctionDef {
    function::<Seal, ()>(SEAL)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(move |call: Call<Seal>| {
            let operations = Arc::clone(&operations);
            async move { sealed(&call, &operations).await }
        })
}

async fn sealed(call: &Call<Seal>, operations: &Operations) -> Result<()> {
    let links = operations.links()?;
    let seal = *call.params();
    let task = call.task();
    let machine = machine::Entity::find_by_id(seal.machine.to_string())
        .one(&links.db)
        .await?;
    let Some(machine) = machine else {
        return Ok(());
    };
    let sealing = Sealing {
        links,
        task,
        machine: &machine,
        seal,
        looked: Mutex::default(),
    };
    match (sealing.write().await, task) {
        (Err(Halt::Stopped(stop)), Some(task)) => Err(task.stopped(stop)),
        (Err(Halt::Refused(error)), _) => {
            let (error, detail) = (named(error.key()), detail_of(&error));
            tracing::warn!(machine = %seal.machine, key = error, detail, "a settings disk that holds secrets is not sealed");
            Err(KeelError::unavailable(error).param("detail", detail.unwrap_or_default()))
        }
        (Err(Halt::Broken(error)), _) => Err(error),
        (Ok(()) | Err(Halt::Stopped(_) | Halt::Off | Halt::Undone | Halt::Ended), _) => Ok(()),
    }
}

impl Sealing<'_> {
    async fn write(&self) -> Step<()> {
        let Self { links, machine, .. } = self;
        let own = |member: &str, id: &str| id.parse::<Id>().map_err(|_| machine.unreadable(member));
        let request = Id::generate().to_string();
        let remote = links
            .nodes
            .host(&own("node", &machine.node_id)?, &request)?;
        let args = SeedWriteArgs {
            operation: self.seal.operation,
            machine: self.seal.machine,
            epoch: self.seal.epoch,
            sources: SeedSources {
                instance: own("instance", &machine.instance)?,
                hostname: machine.name.clone(),
                addresses: self.addresses().await?,
                secrets: None,
            },
            sealed: true,
        };
        let mut tries = Tries::default();
        loop {
            self.stays().await?;
            let told: Result<()> = self.attended(remote.op(SEED_WRITE, &args)).await?;
            let Err(error) = told else {
                return Ok(self.done(request).await?);
            };
            if let Err(halt) = tries.bear(error) {
                self.stays().await?;
                return Err(halt);
            }
            self.pause(tries.rung(&links.config)).await?;
        }
    }

    async fn addresses(&self) -> Result<Vec<SeedAddress>> {
        let made = operation::creation_of(&self.links.db, &self.machine.id).await?;
        let made = made.ok_or_else(|| self.machine.unreadable("addresses"))?;
        Ok(made.numbers()?.addresses)
    }

    async fn stays(&self) -> Step<()> {
        let machine = machine::Entity::find_by_id(self.machine.id.as_str())
            .filter(same(self.seal.epoch, &self.machine.instance))
            .one(&self.links.db)
            .await
            .map_err(KeelError::from)?;
        machine.map(|_| ()).ok_or(Halt::Ended)
    }

    async fn done(&self, request: String) -> Result<()> {
        let params = serde_json::to_value(Sealed {
            machine: self.seal.machine,
            epoch: self.seal.epoch,
            instance: self.machine.instance.clone(),
        })?;
        let options = CallerOptions {
            request_id: Some(request),
            task: None,
        };
        self.links
            .caller
            .call(owner(), DONE, params, options)
            .await?;
        Ok(())
    }
}

impl Heed for Sealing<'_> {
    async fn heed(&self) -> Step<()> {
        if let Some(stop) = self.task.and_then(TaskHandle::stop) {
            return Err(Halt::Stopped(stop));
        }
        if is_due(&self.looked, SECOND) {
            self.stays().await?;
        }
        Ok(())
    }
}

pub(crate) fn done() -> FunctionDef {
    function::<Sealed, ()>(DONE)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("machine")
        .handler(|call: Call<Sealed>| async move { kept(&call).await })
}

async fn kept(call: &Call<Sealed>) -> Result<()> {
    let Sealed {
        machine,
        epoch,
        instance,
    } = call.params();
    let tx = call.tx()?;
    let Some(found) = held(tx, machine, same(*epoch, instance)).await? else {
        return Ok(());
    };
    machine::ActiveModel {
        id: Set(found.id),
        seed_sealed: Set(true),
        ..Default::default()
    }
    .update(tx)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_machine_that_runs_with_the_same_epoch_is_sealed_and_a_doubt_changes_nothing() {
        for (seen, told) in [
            (Some((DomainState::Running, Some(7))), Some(true)),
            (Some((DomainState::Running, Some(8))), None),
            (Some((DomainState::Running, None)), None),
            (Some((DomainState::Unknown, Some(7))), None),
            (Some((DomainState::Paused, Some(7))), Some(false)),
            (Some((DomainState::ShuttingDown, Some(7))), Some(false)),
            (Some((DomainState::Stopped, Some(7))), Some(false)),
            (Some((DomainState::Crashed, Some(7))), Some(false)),
            (None, Some(false)),
        ] {
            assert_eq!(runs(seen, 7), told, "{seen:?}");
        }
    }
}
