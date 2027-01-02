use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, Set};
use keel::sdk::serde_json;
use keel_vm_addresses::api::Addresses;
use keel_vm_nodes::api::NodeDirectory;

use crate::close::{
    DELETED, announce, cancelled, disordered, ended, held, left, noted, stuck, undone, unsure,
    wants,
};
use crate::falls::{Falls, fell};
use crate::history::EventKind;
use crate::operation::{self, DONE, OperationKind, Stage, row};
use crate::power::ban;
use crate::state::State;
use crate::{machine, resize, secret, trash};

pub(crate) const CHANGE: &str = "vm.machine.operation.change";
pub(crate) const IO: &str = "host.error.io";
const AUTOSTARTED: &str = "vm.machine.autostarted";
const ROUNDS: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum Power {
    On,
    Off,
    Unsure,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum Change {
    Step {
        step: Stage,
    },
    Digest {
        digest: String,
    },
    Back {
        detail: Option<String>,
    },
    Refuse {
        error: String,
        detail: Option<String>,
        power: Power,
    },
    Asked,
    Banned {
        #[serde(rename = "isOff")]
        is_off: bool,
    },
    Cancel,
    Silent {
        #[serde(rename = "isSilent")]
        is_silent: bool,
    },
    Done {
        #[serde(rename = "machineType")]
        machine_type: Option<String>,
    },
    Fell {
        error: String,
        detail: Option<String>,
    },
    Undone,
    Unsure {
        detail: Option<String>,
    },
    Stuck {
        error: String,
        detail: Option<String>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct OperationChange {
    pub(crate) operation: Id,
    pub(crate) change: Change,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum Verdict {
    Forward,
    Off,
    Undo,
    Ended,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Answer {
    pub(crate) verdict: Verdict,
}

pub(crate) fn change() -> FunctionDef {
    function::<OperationChange, Answer>(CHANGE)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("operation")
        .handler(|call: Call<OperationChange>| async move {
            let verdict = changed(&call).await?;
            Ok(Answer { verdict })
        })
}

async fn changed(call: &Call<OperationChange>) -> Result<Verdict> {
    let OperationChange { operation, change } = call.params();
    let tx = call.tx()?;
    let Some(open) = operation::hold(tx, &operation.to_string()).await? else {
        return Ok(Verdict::Ended);
    };
    if let Change::Fell { error, detail } = change {
        let now = call.require::<dyn Clock>()?.now();
        return kept(tx, fell(open, error, detail.as_deref(), now)?).await;
    }
    if open.is_undone() {
        return changed_back(call, open, change).await;
    }
    if open.is_resize() && !open.is_powering_off() {
        return resize::changed(call, open, change).await;
    }
    if open.gives_way() && !matches!(change, Change::Done { .. }) {
        return kept(tx, at(open, Stage::Off)?).await;
    }
    let is_before_the_power = !open.has_come_to_the_power();
    let is_on_the_way = match change {
        Change::Step { step } => {
            step.is_for_a_running_machine() || matches!(step, Stage::Net | Stage::Start)
        }
        _ => false,
    };
    let is_raised = matches!(open.kind()?, OperationKind::Start | OperationKind::Restart);
    if is_before_the_power && is_on_the_way && is_raised {
        let machine = held(tx, &open).await?;
        if let Some(error) = ban(tx, &machine.id).await? {
            let state = match change {
                Change::Step { step: Stage::Net } if open.is_at(Stage::Shutdown) => State::Stopped,
                Change::Step {
                    step: Stage::Shutdown,
                } if open.power_numbers()?.asked_at.is_some() => State::Unknown,
                _ => State::from_name(&machine.state)
                    .filter(|state| matches!(state, State::Running | State::Stopped))
                    .unwrap_or(State::Unknown),
            };
            return banned(call, open, &machine, error, state).await;
        }
    }
    let next = match change {
        Change::Silent { is_silent } => {
            if !is_before_the_power || open.is_at_a_running_machine() {
                silent(call, &open, *is_silent).await?;
            }
            return Ok(direction(&open));
        }
        Change::Done { machine_type } => return done(call, open, machine_type.as_deref()).await,
        Change::Refuse {
            error,
            detail,
            power,
        } => return refused(call, open, error, detail.clone(), *power).await,
        Change::Asked if open.is_at(Stage::Shutdown) => {
            open.asked_at(call.require::<dyn Clock>()?.now())?
        }
        Change::Banned { is_off } if !is_before_the_power => {
            let machine = held(tx, &open).await?;
            return match ban(tx, &machine.id).await? {
                Some(error) if !open.is_powering_off() => {
                    let state = if *is_off {
                        State::Stopped
                    } else {
                        State::Unknown
                    };
                    banned(call, open, &machine, error, state).await
                }
                _ => Ok(direction(&open)),
            };
        }
        Change::Cancel if open.is_committed() => return Ok(direction(&open)),
        Change::Cancel => {
            let left = cancelled(call, open).await?;
            return Ok(left.map_or(Verdict::Ended, |_| Verdict::Undo));
        }
        Change::Step { step: Stage::Start } => return started(call, open).await,
        Change::Step { step: Stage::Net } if open.is_at(Stage::Shutdown) => {
            went_off(call, &open).await?;
            at(open, Stage::Net)?
        }
        Change::Step { step: Stage::Off } if !open.is_powering_off() => {
            if open.kind()? != OperationKind::Stop {
                return Err(disordered(&open));
            }
            at(open, Stage::Off)?
        }
        Change::Step { step: Stage::Off } => return Ok(Verdict::Off),
        Change::Step { step } if is_before_the_power && !step.is_way_back() => at(open, *step)?,
        Change::Digest { digest } if is_before_the_power => summed(open, digest)?,
        Change::Back { detail } if is_before_the_power => back(open, detail.clone())?,
        _ => return Err(disordered(&open)),
    };
    kept(tx, next).await
}

async fn started(call: &Call<OperationChange>, open: row::Model) -> Result<Verdict> {
    if open.has_come_to_the_power() {
        return Ok(direction(&open));
    }
    if open.stage()? != Some(Stage::Net) {
        return Err(disordered(&open));
    }
    let tx = call.tx()?;
    let machine = held(tx, &open).await?;
    if !open.is_to_be_off(&machine) {
        let directory = call.require::<dyn NodeDirectory>()?;
        let node = directory.node(tx, &machine.node()?).await?;
        let boot = node.and_then(|node| node.boot_id);
        return kept(tx, at(open, Stage::Start)?.started_in(boot)?).await;
    }
    if open.is_creation() {
        return done(call, open, None).await;
    }
    kept(tx, at(open, Stage::Off)?).await
}

async fn refused(
    call: &Call<OperationChange>,
    open: row::Model,
    error: &str,
    detail: Option<String>,
    power: Power,
) -> Result<Verdict> {
    let tx = call.tx()?;
    let machine = held(tx, &open).await?;
    if !open.is_powering_off() {
        if open.is_creation() {
            return kept(tx, open.refused(error, detail)).await;
        }
        if open.is_to_be_off(&machine) {
            return kept(tx, at(open, Stage::Off)?).await;
        }
    }
    let state = match power {
        Power::Off => State::Stopped,
        Power::On if open.is_at_a_running_machine() => State::Running,
        Power::On | Power::Unsure => State::Unknown,
    };
    if machine.want != DELETED && !open.leaves_the_want() && !open.is_autostart()? {
        wants(tx, &open.machine_id, State::Stopped.as_str()).await?;
    }
    left(call, open.refused(error, detail), state, error).await?;
    Ok(Verdict::Ended)
}

async fn banned(
    call: &Call<OperationChange>,
    open: row::Model,
    machine: &machine::Model,
    error: &str,
    state: State,
) -> Result<Verdict> {
    let tx = call.tx()?;
    let is_creation = open.is_creation();
    if is_creation {
        made(call, &open, machine).await?;
        if machine.is_meant_to_run() {
            wants(tx, &machine.id, State::Stopped.as_str()).await?;
        }
    }
    if is_creation || open.is_to_be_off(machine) {
        return kept(tx, at(open, Stage::Off)?).await;
    }
    left(call, open.refused(error, None), state, error).await?;
    Ok(Verdict::Ended)
}

async fn changed_back(
    call: &Call<OperationChange>,
    open: row::Model,
    change: &Change,
) -> Result<Verdict> {
    match change {
        Change::Step { step } if step.is_way_back() => {
            let stage = open.stage()?;
            let next = stage.and_then(Stage::next_back);
            if ![open.way_back()?, next].contains(&Some(*step)) {
                return Err(disordered(&open));
            }
            let tx = call.tx()?;
            let is_in_the_trash = stage == Some(Stage::Trash) && *step == Stage::Forget;
            if is_in_the_trash && open.is_deletion() {
                let now = call.require::<dyn Clock>()?.now();
                trash::put(tx, &open.machine_id, now).await?;
            }
            return kept(tx, at(open, *step)?).await;
        }
        Change::Undone => undone(call, open).await?,
        Change::Unsure { detail } => unsure(call, open, detail.clone()).await?,
        Change::Stuck { error, detail } => stuck(call, open, error, detail.clone()).await?,
        _ => return Ok(Verdict::Undo),
    }
    Ok(Verdict::Ended)
}

pub(crate) fn direction(open: &row::Model) -> Verdict {
    if open.is_undone() {
        Verdict::Undo
    } else if open.is_powering_off() {
        Verdict::Off
    } else {
        Verdict::Forward
    }
}

pub(crate) async fn kept(tx: &Db, next: row::Model) -> Result<Verdict> {
    let verdict = direction(&next);
    operation::keep(tx, next).await?;
    Ok(verdict)
}

pub(crate) fn at(open: row::Model, step: Stage) -> Result<row::Model> {
    let named = Some(step.as_str().to_owned());
    if open.step == named {
        return Ok(open);
    }
    let mut open = open.with_falls(Falls::default())?;
    if step == Stage::Seed {
        open = open.seeded()?;
    }
    open.step = named;
    Ok(open)
}

fn summed(open: row::Model, digest: &str) -> Result<row::Model> {
    let mut numbers = open.numbers()?;
    if numbers
        .digest
        .as_deref()
        .is_some_and(|known| known != digest)
    {
        numbers.disk = Id::generate();
    }
    numbers.digest = Some(digest.to_owned());
    Ok(row::Model {
        numbers: serde_json::to_value(numbers)?,
        ..open
    })
}

fn back(open: row::Model, detail: Option<String>) -> Result<row::Model> {
    let mut numbers = open.numbers()?;
    if numbers.rounds >= ROUNDS {
        return Ok(open.refused(IO, detail));
    }
    numbers.rounds += 1;
    let open = row::Model {
        numbers: serde_json::to_value(numbers)?,
        ..open
    };
    at(open, Stage::Image)
}

async fn silent(call: &Call<OperationChange>, open: &row::Model, is_silent: bool) -> Result<()> {
    let tx = call.tx()?;
    let machine = held(tx, open).await?;
    let is_unknown = machine.state == State::Unknown.as_str();
    let to = if is_silent {
        State::Unknown
    } else if open.is_creation() && !open.is_powering_off() {
        State::Creating
    } else if open.is_at_a_running_machine() {
        State::Running
    } else {
        return Ok(());
    };
    if is_unknown == is_silent {
        return Ok(());
    }
    let machine = machine::ActiveModel {
        id: Set(machine.id),
        state: Set(to.as_str().to_owned()),
        ..Default::default()
    }
    .update(tx)
    .await?;
    announce(call, &machine)
}

async fn went_off(call: &Call<OperationChange>, open: &row::Model) -> Result<()> {
    let tx = call.tx()?;
    let machine = machine::ActiveModel {
        id: Set(held(tx, open).await?.id),
        state: Set(State::Stopped.as_str().to_owned()),
        restart_needed: Set(false),
        ..Default::default()
    }
    .update(tx)
    .await?;
    announce(call, &machine)
}

async fn done(
    call: &Call<OperationChange>,
    open: row::Model,
    machine_type: Option<&str>,
) -> Result<Verdict> {
    let tx = call.tx()?;
    let (carried, event) = match open.stage()? {
        Some(Stage::Start) if open.is_restart() => (State::Running, Some(EventKind::Restarted)),
        Some(Stage::Start) => (State::Running, Some(EventKind::Started)),
        Some(Stage::Reboot | Stage::Reset) => (State::Running, Some(EventKind::Restarted)),
        Some(Stage::Shutdown) if open.is_shutdown() => (State::Stopped, Some(EventKind::Stopped)),
        Some(Stage::Net) if open.is_creation() => (State::Stopped, None),
        Some(Stage::Off) => (State::Stopped, Some(EventKind::Stopped)),
        _ => return Err(disordered(&open)),
    };
    let machine = held(tx, &open).await?;
    let is_running = carried == State::Running;
    let is_started = open.is_at(Stage::Start);
    let is_shut_down = open.is_at(Stage::Shutdown);
    let is_to_go = machine.want == DELETED && !is_running;
    let is_wanted = if is_running && open.leaves_the_want() {
        !open.power_off
    } else {
        machine.want == carried.as_str() || is_to_go || is_shut_down
    };
    if !is_running && !is_wanted {
        return Ok(Verdict::Forward);
    }
    let now = call.require::<dyn Clock>()?.now();
    let mut change = machine::ActiveModel {
        id: Set(machine.id),
        state: Set(carried.as_str().to_owned()),
        ..Default::default()
    };
    if is_shut_down && !is_to_go {
        change.want = Set(State::Stopped.as_str().to_owned());
        change.off_seen_at = Set(None);
    }
    if !is_running {
        change.restart_needed = Set(false);
    }
    if is_started {
        change.started_at = Set(Some(now));
        if let Some(boot) = open.boot() {
            change.seen_boot = Set(Some(boot.to_owned()));
        }
    }
    if let Some(machine_type) = machine_type {
        change.machine_type = Set(Some(machine_type.to_owned()));
    }
    let machine = change.update(tx).await?;
    if open.is_creation() && !open.is_powering_off() {
        made(call, &open, &machine).await?;
    }
    if let Some(event) = event {
        let is_autostart = is_started && open.is_autostart()?;
        let reason = is_autostart.then_some(AUTOSTARTED);
        noted(tx, &open, &machine, (event, reason), now).await?;
    }
    announce(call, &machine)?;
    let open = row::Model {
        detail: None,
        ..open
    };
    if !is_wanted {
        return kept(tx, at(open, Stage::Off)?).await;
    }
    ended(call, open.ended(DONE, now), &machine).await?;
    Ok(Verdict::Ended)
}

async fn made(
    call: &Call<OperationChange>,
    open: &row::Model,
    machine: &machine::Model,
) -> Result<()> {
    let tx = call.tx()?;
    let id = open.number("machine_id", &machine.id)?;
    let addresses = call.require::<dyn Addresses>()?;
    for address in addresses.by_holder(tx, &id).await? {
        addresses.bind(tx, &address).await?;
    }
    secret::forget(tx, &id).await
}

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::DateTime;

    use super::*;
    use crate::numbers::Numbers;

    fn open(digest: Option<&str>) -> row::Model {
        let numbers = Numbers {
            digest: digest.map(str::to_owned),
            stopper: Some("somebody".to_owned()),
            ..Numbers::fresh("local", Vec::new())
        };
        row::Model {
            id: Id::generate().to_string(),
            machine_id: Id::generate().to_string(),
            account_id: Id::generate().to_string(),
            node_id: None,
            kind: "create".to_owned(),
            step: Some(Stage::Disk.as_str().to_owned()),
            numbers: serde_json::to_value(numbers).unwrap(),
            state: "running".to_owned(),
            cancel_requested: false,
            power_off: false,
            task_id: None,
            principal: None,
            created_at: DateTime::UNIX_EPOCH,
            ended_at: None,
            error: None,
            detail: None,
        }
    }

    #[test]
    fn another_sum_of_the_image_gets_another_number_for_the_disk_and_the_same_one_does_not() {
        for (known, is_renewed) in [(None, false), (Some("a"), false), (Some("b"), true)] {
            let before = open(known);
            let after = summed(before.clone(), "a").unwrap().numbers().unwrap();
            let before = before.numbers().unwrap();
            assert_eq!(after.disk != before.disk, is_renewed, "{known:?}");
            assert_eq!(after.digest.as_deref(), Some("a"));
            assert_eq!(after.put, before.put);
            assert_eq!(after.stopper, before.stopper);
        }
    }

    #[test]
    fn a_settings_disk_is_there_from_its_step_until_the_node_has_erased_it() {
        let before = open(None);
        assert!(!before.may_have_left_a_seed());
        let trash = at(before.clone(), Stage::Trash).unwrap();
        assert!(!trash.may_have_left_a_seed());
        let mut row = before;
        for (step, is_there) in [
            (Stage::Seed, true),
            (Stage::Net, true),
            (Stage::Trash, true),
            (Stage::Forget, false),
            (Stage::Drop, false),
        ] {
            row = at(row, step).unwrap();
            assert_eq!(row.may_have_left_a_seed(), is_there, "{step:?}");
        }
        assert!(row.ended(DONE, DateTime::UNIX_EPOCH).may_have_left_a_seed());
    }

    #[test]
    fn a_disk_goes_back_for_its_image_three_times_and_the_fourth_is_a_refusal() {
        let mut row = open(Some("a"));
        let stopper = row.numbers().unwrap().stopper;
        for round in 1..=ROUNDS {
            row = back(at(row, Stage::Disk).unwrap(), None).unwrap();
            assert_eq!(row.stage().unwrap(), Some(Stage::Image));
            let numbers = row.numbers().unwrap();
            assert_eq!((numbers.rounds, &numbers.stopper), (round, &stopper));
            assert!(!row.is_undone());
        }
        let row = back(at(row, Stage::Disk).unwrap(), Some("gone".to_owned())).unwrap();
        assert!(row.is_undone());
        assert_eq!(row.stage().unwrap(), Some(Stage::Disk));
        assert_eq!(
            (row.error.as_deref(), row.detail.as_deref()),
            (Some(IO), Some("gone"))
        );
    }
}
