use std::collections::HashSet;

use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    Select, Set,
};
use keel::sdk::serde_json;
use keel::sdk::system::{CallerOptions, account_in_service};
use keel_system::cron::api::owner;
use keel_vm_nodes::api::Polled;

use crate::drive::Links;
use crate::inventory::Inventory;
use crate::numbers::PowerNumbers;
use crate::observe::is_off;
use crate::operation::{self, Begin, OperationKind, idle_and_made};
use crate::run::{self, Job};
use crate::state::State;
use crate::view::within_transaction;
use crate::{disk, machine};

const AUTOSTART: &str = "vm.machine.autostart";
pub(crate) const ACCOUNT: &str = "\"vm_machine\".\"account_id\"";
const AT_ONCE: usize = 4;
const AT_MOST: usize = 8;
const COUNTED_FOR: TimeDelta = TimeDelta::minutes(15);

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Raise {
    machine: Id,
    node: Id,
    epoch: i64,
    boot: String,
}

fn left_off(node: &Id, boot: &str) -> Select<machine::Entity> {
    let is_untried = Condition::any()
        .add(machine::Column::TriedBoot.is_null())
        .add(machine::Column::TriedBoot.ne(boot));
    machine::Entity::find()
        .filter(idle_and_made())
        .filter(machine::Column::NodeId.eq(node.to_string()))
        .filter(machine::Column::Want.eq(State::Running.as_str()))
        .filter(machine::Column::State.eq(State::Stopped.as_str()))
        .filter(machine::Column::Hold.eq(false))
        .filter(machine::Column::SeenBoot.ne(boot))
        .filter(is_untried)
        .filter(Expr::cust(account_in_service(ACCOUNT)))
}

async fn without_a_storage(
    links: &Links,
    node: &Id,
    waiting: &[machine::Model],
) -> Result<HashSet<String>> {
    let rooms = links.directory.room(&links.db, node).await?;
    let ready = rooms
        .iter()
        .filter(|room| room.prepared && !room.is_away())
        .map(|room| room.storage.to_string());
    let machines = waiting.iter().map(|machine| machine.id.as_str());
    let stranded = disk::Entity::find()
        .select_only()
        .column(disk::Column::MachineId)
        .distinct()
        .filter(disk::Column::MachineId.is_in(machines))
        .filter(disk::Column::StorageId.is_not_in(ready))
        .into_tuple::<String>()
        .all(&links.db)
        .await?;
    Ok(stranded.into_iter().collect())
}

pub(crate) async fn look(
    links: &Links,
    polled: &Polled,
    inventory: &mut Inventory<'_>,
) -> Result<()> {
    let node = &polled.node;
    let Some(boot) = polled.boot_id.as_deref() else {
        return Ok(());
    };
    let going = operation::begun_on(&links.db, node, &[OperationKind::Start]).await?;
    let counted_since = links.clock.now() - COUNTED_FOR;
    let counted = going.iter().filter(|open| open.created_at >= counted_since);
    let mut free = AT_ONCE
        .saturating_sub(counted.count())
        .min(AT_MOST.saturating_sub(going.len()));
    if free == 0 {
        return Ok(());
    }
    let waiting = left_off(node, boot)
        .order_by_asc(machine::Column::Id)
        .all(&links.db)
        .await?;
    if waiting.is_empty() {
        return Ok(());
    }
    let without = without_a_storage(links, node, &waiting).await?;
    let (stranded, ready): (Vec<_>, Vec<_>) = waiting
        .into_iter()
        .partition(|machine| without.contains(&machine.id));
    if !stranded.is_empty() {
        let machines = stranded.len();
        tracing::warn!(%node, machines, "machines are started again only once their storage is back");
    }
    let mut raises = Vec::new();
    for machine in ready {
        raises.push(Raise {
            machine: machine.id.parse().map_err(|_| machine.unreadable("id"))?,
            node: *node,
            epoch: machine.epoch,
            boot: boot.to_owned(),
        });
    }
    let Some(last) = raises.iter().map(|raise| raise.machine).max() else {
        return Ok(());
    };
    let Some(told) = inventory.machines(last, Some(boot)).await? else {
        return Ok(());
    };
    if told.is_node_stopping {
        return Ok(());
    }
    for raise in raises {
        let Raise { machine, epoch, .. } = raise;
        let seen = told.machines.get(&machine);
        let is_left_off = seen.is_some_and(|seen| is_off(seen, epoch));
        if !is_left_off {
            continue;
        }
        let params = serde_json::to_value(raise)?;
        let options = CallerOptions::default();
        if let Err(error) = links.caller.call(owner(), AUTOSTART, params, options).await {
            tracing::error!(%machine, error = %error, "a machine that is off since its node was started again is not started, the next look at the node tries again");
            continue;
        }
        free -= 1;
        if free == 0 {
            return Ok(());
        }
    }
    Ok(())
}

pub(crate) fn autostart() -> FunctionDef {
    function::<Raise, ()>(AUTOSTART)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("machine")
        .handler(|call: Call<Raise>| async move { raised(&call).await })
}

async fn raised(call: &Call<Raise>) -> Result<()> {
    let Raise {
        machine,
        node,
        epoch,
        boot,
    } = call.params();
    let tx = call.tx()?;
    within_transaction(tx)?;
    let row = machine::Entity::find_by_id(machine.to_string());
    row.lock_exclusive().one(tx).await?;
    let found = left_off(node, boot)
        .filter(machine::Column::Id.eq(machine.to_string()))
        .filter(machine::Column::Epoch.eq(*epoch))
        .one(tx)
        .await?;
    let Some(found) = found else {
        return Ok(());
    };
    let numbers = PowerNumbers {
        is_autostart: true,
        ..PowerNumbers::fresh()
    };
    let begin = Begin {
        machine,
        kind: OperationKind::Start,
        principal: None,
        numbers: serde_json::to_value(numbers)?,
        at: call.require::<dyn Clock>()?.now(),
    };
    let operation = operation::write(tx, begin, &found).await?;
    machine::ActiveModel {
        id: Set(found.id.clone()),
        off_seen_at: Set(None),
        tried_boot: Set(Some(boot.clone())),
        ..Default::default()
    }
    .update(tx)
    .await?;
    let job = Job {
        operation: &operation.to_string(),
        kind: OperationKind::Start,
        machine: &found.id,
        name: &found.name,
        node,
    };
    run::enqueue(call, job).await
}
