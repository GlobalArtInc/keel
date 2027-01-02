use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::sea_query::{Expr, Func, Query, SimpleExpr};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, FromQueryResult, QueryFilter, QuerySelect, Select,
    Set,
};
use keel::sdk::serde_json;
use keel::sdk::system::{CallerOptions, account_in_service};
use keel_system::cron::api::owner;
use keel_vm_agent::hypervisor::{DomainReason, DomainState};
use keel_vm_agent::ops::host::MachineSeen;
use keel_vm_nodes::api::Polled;

use crate::autostart::ACCOUNT;
use crate::close::{DELETED, announce};
use crate::drive::Links;
use crate::history::{self, Entry, EventKind};
use crate::inventory::Inventory;
use crate::machine::{self, ROW};
use crate::numbers::PowerNumbers;
use crate::operation::{self, FAILED, OperationKind, idle_and_made, row};
use crate::power::begun;
use crate::state::State;
use crate::view::within_transaction;

const OBSERVE: &str = "vm.machine.observe";
const SEEN_RUNNING: &str = "vm.machine.seen.running";
const SEEN_STOPPED: &str = "vm.machine.seen.stopped";
const OPERATIONS: &str = "operations";
const IS_BANNED: &str = "is_banned";
const REFUSED_AT: &str = "refused_at";
const SURE_AFTER: TimeDelta = TimeDelta::minutes(2);
const STOPPED_AGAIN_AFTER: TimeDelta = TimeDelta::minutes(15);
const OBSERVED: [State; 3] = [State::Running, State::Stopped, State::Unknown];

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema, FromQueryResult)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Known {
    id: String,
    epoch: i64,
    state: String,
    seen_boot: Option<String>,
    off_seen_at: Option<DateTime<Utc>>,
    operations: i64,
    is_banned: bool,
    refused_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Seen {
    is_running: bool,
    is_deliberate: bool,
    is_node_stopping: bool,
    boot: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Sight {
    machine: Id,
    node: Id,
    at: DateTime<Utc>,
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
            is_node_stopping: false,
            boot: boot.map(str::to_owned),
        })
    }

    fn on_a_node(self, is_node_stopping: bool) -> Self {
        Self {
            is_node_stopping,
            ..self
        }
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

    fn is_news(&self, seen: &Seen, at: DateTime<Utc>) -> bool {
        let runs_in_another_boot =
            seen.is_running && seen.boot.is_some() && !self.is_of_the_boot(seen);
        self.differs_from(seen)
            || runs_in_another_boot
            || self.stays_off(seen, at)
            || self.is_past_doubt(seen)
            || self.is_to_go_off(seen, at)
    }

    fn is_to_go_off(&self, seen: &Seen, at: DateTime<Utc>) -> bool {
        let refused_at = self.refused_at;
        let is_due = refused_at.is_none_or(|refused| at - refused >= STOPPED_AGAIN_AFTER);
        self.is_banned && seen.is_running && !seen.is_node_stopping && is_due
    }

    fn is_past_doubt(&self, seen: &Seen) -> bool {
        seen.is_node_stopping && self.off_seen_at.is_some()
    }

    fn was_switched_on(&self, seen: &Seen) -> bool {
        self.state == State::Stopped.as_str() && seen.is_running
    }

    fn was_switched_off(&self, seen: &Seen) -> bool {
        self.differs_from(seen)
            && !seen.is_running
            && seen.is_deliberate
            && !seen.is_node_stopping
            && self.is_of_the_boot(seen)
    }

    fn stays_off(&self, seen: &Seen, at: DateTime<Utc>) -> bool {
        let is_sure = self.off_seen_at.is_some_and(|off| at - off >= SURE_AFTER);
        is_sure
            && !self.differs_from(seen)
            && !seen.is_running
            && !seen.is_node_stopping
            && self.is_of_the_boot(seen)
    }
}

pub(crate) fn is_off(machine: &MachineSeen, epoch: i64) -> bool {
    Seen::of(machine, epoch, None).is_some_and(|seen| !seen.is_running)
}

fn observed(node: &Id) -> Select<machine::Entity> {
    let of_the_machine = Expr::col((row::Entity, row::Column::MachineId))
        .equals((machine::Entity, machine::Column::Id));
    let operations = Query::select()
        .expr(Func::count(Expr::col((row::Entity, row::Column::Id))))
        .from(row::Entity)
        .and_where(of_the_machine.clone())
        .to_owned()
        .into_sub_query_statement();
    let refused_at = Query::select()
        .expr(Func::max(Expr::col((row::Entity, row::Column::EndedAt))))
        .from(row::Entity)
        .and_where(of_the_machine)
        .and_where(row::Column::Kind.eq(OperationKind::Stop.as_str()))
        .and_where(row::Column::State.eq(FAILED))
        .to_owned()
        .into_sub_query_statement();
    let in_service = Expr::cust(account_in_service(ACCOUNT));
    let is_banned = machine::Column::Hold.eq(true).or(in_service.not());
    machine::Entity::find()
        .select_only()
        .columns([
            machine::Column::Id,
            machine::Column::Epoch,
            machine::Column::State,
            machine::Column::SeenBoot,
            machine::Column::OffSeenAt,
        ])
        .expr_as(SimpleExpr::SubQuery(None, Box::new(operations)), OPERATIONS)
        .expr_as(SimpleExpr::SubQuery(None, Box::new(refused_at)), REFUSED_AT)
        .expr_as(is_banned, IS_BANNED)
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
    let Polled { node, boot_id, at } = polled;
    let boot = boot_id.as_deref();
    let known = observed(node).into_model::<Known>().all(&links.db).await?;
    let ids: Vec<Id> = known.iter().map(Known::machine).collect::<Result<_>>()?;
    let Some(last) = ids.iter().copied().max() else {
        return Ok(());
    };
    let Some(told) = inventory.machines(last, boot).await? else {
        return Ok(());
    };
    for (machine, known) in ids.into_iter().zip(known) {
        let Some(seen) = told.machines.get(&machine) else {
            continue;
        };
        let seen = Seen::of(seen, known.epoch, boot);
        let seen = seen.map(|seen| seen.on_a_node(told.is_node_stopping));
        let Some(seen) = seen.filter(|seen| known.is_news(seen, *at)) else {
            continue;
        };
        let params = serde_json::to_value(Sight {
            machine,
            node: *node,
            at: *at,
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

async fn is_asked_to_restart(tx: &Db, machine: &machine::Model) -> Result<bool> {
    let last = operation::last_ended(tx, &machine.id).await?;
    Ok(last.is_some_and(|last| last.is_restart_its_guest_missed()))
}

async fn kept(call: &Call<Sight>) -> Result<()> {
    let Sight {
        machine,
        node,
        at,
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
    if seen.is_running && seen.boot.is_some() {
        change.seen_boot = Set(seen.boot.clone());
    }
    let is_changed = known.differs_from(seen);
    if is_changed {
        change.state = Set(seen.state().as_str().to_owned());
        let is_in_doubt = known.was_switched_off(seen)
            && row.is_meant_to_run()
            && !is_asked_to_restart(tx, &row).await?;
        change.off_seen_at = Set(is_in_doubt.then_some(now));
    }
    if is_changed && seen.is_running {
        change.started_at = Set(Some(now));
    }
    if !seen.is_running {
        change.restart_needed = Set(false);
    }
    if known.is_past_doubt(seen) {
        change.off_seen_at = Set(None);
    }
    if known.stays_off(seen, *at) {
        change.want = Set(State::Stopped.as_str().to_owned());
        change.off_seen_at = Set(None);
    }
    if known.was_switched_on(seen) && !known.is_banned && !seen.is_node_stopping {
        change.want = Set(State::Running.as_str().to_owned());
    }
    let row = change.update(tx).await?;
    if is_changed {
        written_down(call, &row, seen, now).await?;
    }
    if !known.is_to_go_off(seen, *at) {
        return Ok(());
    }
    let numbers = serde_json::to_value(PowerNumbers::fresh())?;
    let (kind, want) = (OperationKind::Stop, State::Stopped.as_str());
    begun(call, &row, kind, None, numbers, want).await
}

async fn written_down(
    call: &Call<Sight>,
    row: &machine::Model,
    seen: &Seen,
    at: DateTime<Utc>,
) -> Result<()> {
    let Sight { machine, node, .. } = call.params();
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
        at,
    };
    history::record(call.tx()?, entry).await?;
    announce(call, row)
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
            off_seen_at: None,
            operations: 1,
            is_banned: false,
            refused_at: None,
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
    fn a_machine_that_went_off_is_in_doubt_only_when_the_node_ran_on_and_somebody_did_it() {
        for (state, seen_boot, reason, boot, is_in_doubt) in [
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
            assert_eq!(known.was_switched_off(&seen), is_in_doubt, "{case}");
        }
    }

    #[test]
    fn a_node_that_goes_down_puts_no_machine_in_doubt_and_ends_the_doubt_there_was() {
        let off = DateTime::UNIX_EPOCH;
        let late = off + SURE_AFTER;
        let machine = told(DomainState::Stopped);
        let seen = Seen::of(&machine, 7, Some(BOOT)).expect("a machine that is off");
        let ran = known(State::Running, Some(BOOT));
        let doubted = Known {
            off_seen_at: Some(off),
            ..known(State::Stopped, Some(BOOT))
        };
        for is_node_stopping in [false, true] {
            let seen = seen.clone().on_a_node(is_node_stopping);
            assert_eq!(ran.was_switched_off(&seen), !is_node_stopping);
            assert_eq!(doubted.stays_off(&seen, late), !is_node_stopping);
            assert_eq!(doubted.is_past_doubt(&seen), is_node_stopping);
            assert_eq!(doubted.is_news(&seen, off), is_node_stopping);
            let settled = known(State::Stopped, Some(BOOT));
            assert!(!settled.is_news(&seen, late));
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
            let told = known.is_news(&seen, DateTime::UNIX_EPOCH);
            assert_eq!(told, is_news, "{known:?} {seen:?}");
        }
    }

    #[test]
    fn a_banned_machine_that_runs_is_to_go_off_again_a_quarter_of_an_hour_after_a_refusal() {
        let refused = DateTime::UNIX_EPOCH;
        for (is_banned, state, is_node_stopping, passed, is_to_go_off) in [
            (true, DomainState::Running, false, None, true),
            (true, DomainState::Running, false, Some(899), false),
            (true, DomainState::Running, false, Some(900), true),
            (true, DomainState::Running, true, None, false),
            (true, DomainState::Stopped, false, None, false),
            (false, DomainState::Running, false, None, false),
        ] {
            let seen = Seen::of(&told(state), 7, Some(BOOT)).expect("a machine that is on or off");
            let seen = seen.on_a_node(is_node_stopping);
            let known = Known {
                is_banned,
                refused_at: passed.map(|_| refused),
                ..known(seen.state(), Some(BOOT))
            };
            let at = refused + TimeDelta::seconds(passed.unwrap_or_default());
            let case = format!("{passed:?} {known:?} {seen:?}");
            assert_eq!(known.is_to_go_off(&seen, at), is_to_go_off, "{case}");
            assert_eq!(known.is_news(&seen, at), is_to_go_off, "{case}");
        }
    }

    #[test]
    fn a_machine_is_off_for_good_once_the_same_boot_shows_it_off_two_minutes_later() {
        let off = DateTime::UNIX_EPOCH;
        let (early, late) = (TimeDelta::seconds(119), TimeDelta::seconds(120));
        for (is_doubted, passed, state, boot, is_for_good) in [
            (true, late, DomainState::Stopped, Some(BOOT), true),
            (true, early, DomainState::Stopped, Some(BOOT), false),
            (false, late, DomainState::Stopped, Some(BOOT), false),
            (true, late, DomainState::Stopped, Some("after"), false),
            (true, late, DomainState::Stopped, None, false),
            (true, late, DomainState::Running, Some(BOOT), false),
        ] {
            let machine = MachineSeen {
                reason: DomainReason::Unknown,
                ..told(state)
            };
            let seen = Seen::of(&machine, 7, boot).expect("a machine that is on or off");
            let known = Known {
                off_seen_at: is_doubted.then_some(off),
                ..known(State::Stopped, Some(BOOT))
            };
            let case = format!("{passed:?} {known:?} {seen:?}");
            assert_eq!(known.stays_off(&seen, off + passed), is_for_good, "{case}");
            let is_news = is_for_good || seen.is_running;
            assert_eq!(known.is_news(&seen, off + passed), is_news, "{case}");
        }
    }
}
