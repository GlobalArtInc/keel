use std::collections::HashMap;

use keel::prelude::*;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::sea_query::{Expr, Func, Query, SimpleExpr};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, FromQueryResult, QueryFilter, QuerySelect, Select,
    Set,
};
use keel::sdk::serde_json;
use keel::sdk::system::CallerOptions;
use keel_system::cron::api::owner;
use keel_vm_agent::hypervisor::{DomainReason, DomainState};
use keel_vm_agent::ops::host::MachineSeen;
use keel_vm_nodes::api::Polled;

use crate::close::{DELETED, announce};
use crate::drive::Links;
use crate::history::{self, Entry, EventKind};
use crate::inventory::Inventory;
use crate::machine::{self, ROW};
use crate::operation::{idle_and_made, row};
use crate::state::State;
use crate::view::within_transaction;

const OBSERVE: &str = "vm.machine.observe";
const SEEN_RUNNING: &str = "vm.machine.seen.running";
const SEEN_STOPPED: &str = "vm.machine.seen.stopped";
const OPERATIONS: &str = "operations";
const OBSERVED: [State; 3] = [State::Running, State::Stopped, State::Unknown];

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema, FromQueryResult)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Known {
    id: String,
    epoch: i64,
    state: String,
    seen_boot: Option<String>,
    operations: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Seen {
    is_running: bool,
    is_deliberate: bool,
    boot: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Sight {
    machine: Id,
    node: Id,
    known: Known,
    seen: Seen,
}

impl Seen {
    fn of(machine: &MachineSeen, epoch: i64, boot: Option<&str>) -> Option<Self> {
        let is_running = match machine.state {
            DomainState::Running => true,
            DomainState::Stopped => false,
            _ => return None,
        };
        let is_ours = machine.described && machine.epoch == Some(epoch);
        is_ours.then(|| Self {
            is_running,
            is_deliberate: matches!(machine.reason, DomainReason::Guest | DomainReason::Host),
            boot: boot.map(str::to_owned),
        })
    }

    const fn state(&self) -> State {
        if self.is_running {
            State::Running
        } else {
            State::Stopped
        }
    }
}

impl Known {
    fn machine(&self) -> Result<Id> {
        let unreadable = |_| {
            KeelError::internal(ROW)
                .param("id", self.id.as_str())
                .param("member", "id")
        };
        self.id.parse().map_err(unreadable)
    }

    fn differs_from(&self, seen: &Seen) -> bool {
        self.state != seen.state().as_str()
    }

    fn is_of_the_boot(&self, seen: &Seen) -> bool {
        seen.boot.is_some() && self.seen_boot == seen.boot
    }

    fn is_news(&self, seen: &Seen) -> bool {
        self.differs_from(seen) || (seen.boot.is_some() && !self.is_of_the_boot(seen))
    }

    fn was_switched_on(&self, seen: &Seen) -> bool {
        self.state == State::Stopped.as_str() && seen.is_running
    }

    fn was_switched_off(&self, seen: &Seen) -> bool {
        self.differs_from(seen)
            && !seen.is_running
            && seen.is_deliberate
            && self.is_of_the_boot(seen)
    }
}

fn observed(node: &Id) -> Select<machine::Entity> {
    let of_the_machine = Expr::col((row::Entity, row::Column::MachineId))
        .equals((machine::Entity, machine::Column::Id));
    let operations = Query::select()
        .expr(Func::count(Expr::col((row::Entity, row::Column::Id))))
        .from(row::Entity)
        .and_where(of_the_machine)
        .to_owned()
        .into_sub_query_statement();
    machine::Entity::find()
        .select_only()
        .columns([
            machine::Column::Id,
            machine::Column::Epoch,
            machine::Column::State,
            machine::Column::SeenBoot,
        ])
        .expr_as(SimpleExpr::SubQuery(None, Box::new(operations)), OPERATIONS)
        .filter(idle_and_made())
        .filter(machine::Column::NodeId.eq(node.to_string()))
        .filter(machine::Column::Want.ne(DELETED))
        .filter(machine::Column::State.is_in(OBSERVED.map(State::as_str)))
}

pub(crate) async fn look(
    links: &Links,
    polled: &Polled,
    inventory: &mut Inventory<'_>,
) -> Result<()> {
    let Polled { node, boot_id, .. } = polled;
    let known = observed(node).into_model::<Known>().all(&links.db).await?;
    let ids: Vec<Id> = known.iter().map(Known::machine).collect::<Result<_>>()?;
    let Some(last) = ids.iter().copied().max() else {
        return Ok(());
    };
    let Some(pages) = inventory.through(last).await? else {
        return Ok(());
    };
    if pages.iter().any(|page| page.boot_id != *boot_id) {
        tracing::warn!(%node, "the node was started again while it was asked, and what it told of its machines is not used");
        return Ok(());
    }
    let machines = pages.iter().flat_map(|page| &page.machines);
    let machines: HashMap<Id, &MachineSeen> =
        machines.map(|machine| (machine.id, machine)).collect();
    for (machine, known) in ids.into_iter().zip(known) {
        let Some(told) = machines.get(&machine) else {
            continue;
        };
        let seen = Seen::of(told, known.epoch, boot_id.as_deref());
        let Some(seen) = seen.filter(|seen| known.is_news(seen)) else {
            continue;
        };
        let params = serde_json::to_value(Sight {
            machine,
            node: *node,
            known,
            seen,
        })?;
        let options = CallerOptions::default();
        if let Err(error) = links.caller.call(owner(), OBSERVE, params, options).await {
            tracing::error!(%machine, error = %error, "what the node says of a machine is not written down, the next look at the node tries again");
        }
    }
    Ok(())
}

pub(crate) fn observe() -> FunctionDef {
    function::<Sight, ()>(OBSERVE)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("machine")
        .handler(|call: Call<Sight>| async move { kept(&call).await })
}

async fn kept(call: &Call<Sight>) -> Result<()> {
    let Sight {
        machine,
        node,
        known,
        seen,
    } = call.params();
    let tx = call.tx()?;
    within_transaction(tx)?;
    let row = machine::Entity::find_by_id(machine.to_string());
    let Some(row) = row.lock_exclusive().one(tx).await? else {
        return Ok(());
    };
    let still = observed(node)
        .filter(machine::Column::Id.eq(machine.to_string()))
        .into_model::<Known>()
        .one(tx)
        .await?;
    if still.as_ref() != Some(known) {
        return Ok(());
    }
    let now = call.require::<dyn Clock>()?.now();
    let mut change = machine::ActiveModel {
        id: Set(machine.to_string()),
        ..Default::default()
    };
    if seen.boot.is_some() {
        change.seen_boot = Set(seen.boot.clone());
    }
    let is_changed = known.differs_from(seen);
    if is_changed {
        change.state = Set(seen.state().as_str().to_owned());
    }
    if is_changed && seen.is_running {
        change.started_at = Set(Some(now));
    }
    if known.was_switched_off(seen) {
        change.want = Set(State::Stopped.as_str().to_owned());
    }
    if known.was_switched_on(seen) && !row.hold {
        change.want = Set(State::Running.as_str().to_owned());
    }
    let row = change.update(tx).await?;
    if !is_changed {
        return Ok(());
    }
    let (kind, reason) = if seen.is_running {
        (EventKind::Started, SEEN_RUNNING)
    } else {
        (EventKind::Stopped, SEEN_STOPPED)
    };
    let entry = Entry {
        machine,
        kind,
        reason: Some(reason),
        operation: None,
        principal: None,
        node: Some(node),
        at: now,
    };
    history::record(tx, entry).await?;
    announce(call, &row)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOOT: &str = "the-boot";

    fn told(state: DomainState) -> MachineSeen {
        let id = Id::generate();
        MachineSeen {
            id,
            uuid: String::new(),
            name: "web".to_owned(),
            state,
            reason: DomainReason::Guest,
            autostart: false,
            defined: true,
            described: true,
            macs: Vec::new(),
            addresses: Vec::new(),
            ownership: None,
            epoch: Some(7),
            spec_rev: None,
            set: None,
            making: None,
            strange: Vec::new(),
        }
    }

    fn known(state: State, seen_boot: Option<&str>) -> Known {
        Known {
            id: Id::generate().to_string(),
            epoch: 7,
            state: state.as_str().to_owned(),
            seen_boot: seen_boot.map(str::to_owned),
            operations: 1,
        }
    }

    #[test]
    fn only_a_machine_that_is_surely_on_or_off_with_the_same_epoch_is_seen() {
        let of = |machine: &MachineSeen| {
            let seen = Seen::of(machine, 7, Some(BOOT));
            seen.map(|seen| seen.is_running)
        };
        for (state, is_running) in [
            (DomainState::Running, Some(true)),
            (DomainState::Stopped, Some(false)),
            (DomainState::Paused, None),
            (DomainState::ShuttingDown, None),
            (DomainState::Crashed, None),
            (DomainState::Unknown, None),
        ] {
            let machine = told(state);
            assert_eq!(of(&machine), is_running, "{state:?}");
            let undescribed = MachineSeen {
                described: false,
                ..machine.clone()
            };
            assert_eq!(of(&undescribed), None, "{state:?}");
            for epoch in [None, Some(6), Some(8)] {
                let foreign = MachineSeen {
                    epoch,
                    ..machine.clone()
                };
                assert_eq!(of(&foreign), None, "{state:?} {epoch:?}");
            }
        }
    }

    #[test]
    fn a_machine_that_went_off_is_meant_to_be_off_only_when_the_node_ran_on_and_somebody_did_it() {
        for (state, seen_boot, reason, boot, is_accepted) in [
            (
                State::Running,
                Some(BOOT),
                DomainReason::Guest,
                Some(BOOT),
                true,
            ),
            (
                State::Unknown,
                Some(BOOT),
                DomainReason::Host,
                Some(BOOT),
                true,
            ),
            (
                State::Running,
                Some(BOOT),
                DomainReason::Unknown,
                Some(BOOT),
                false,
            ),
            (
                State::Running,
                Some(BOOT),
                DomainReason::Failed,
                Some(BOOT),
                false,
            ),
            (
                State::Running,
                Some("before"),
                DomainReason::Guest,
                Some(BOOT),
                false,
            ),
            (State::Running, None, DomainReason::Guest, Some(BOOT), false),
            (State::Running, Some(BOOT), DomainReason::Guest, None, false),
            (State::Running, None, DomainReason::Guest, None, false),
            (
                State::Stopped,
                Some(BOOT),
                DomainReason::Guest,
                Some(BOOT),
                false,
            ),
        ] {
            let machine = MachineSeen {
                reason,
                ..told(DomainState::Stopped)
            };
            let seen = Seen::of(&machine, 7, boot).expect("a machine that is off");
            let known = known(state, seen_boot);
            let case = format!("{known:?} {seen:?}");
            assert_eq!(known.was_switched_off(&seen), is_accepted, "{case}");
        }
    }

    #[test]
    fn a_machine_the_panel_knows_as_it_is_is_news_only_after_the_node_was_started_again() {
        for (state, seen_boot, boot, is_news) in [
            (State::Running, Some(BOOT), Some(BOOT), false),
            (State::Running, Some("before"), Some(BOOT), true),
            (State::Running, None, Some(BOOT), true),
            (State::Running, Some(BOOT), None, false),
            (State::Stopped, Some(BOOT), Some(BOOT), true),
            (State::Unknown, Some(BOOT), None, true),
        ] {
            let machine = told(DomainState::Running);
            let seen = Seen::of(&machine, 7, boot).expect("a machine that runs");
            let known = known(state, seen_boot);
            assert_eq!(known.is_news(&seen), is_news, "{known:?} {seen:?}");
        }
    }
}
