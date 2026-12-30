use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, EntityTrait, QuerySelect, Set};
use keel::sdk::serde_json;
use keel_vm_addresses::api::Addresses;

use crate::create::SUBJECT;
use crate::history::{self, Entry, EventKind};
use crate::operation::{self, Stage, row};
use crate::state::State;
use crate::view::not_found;
use crate::{machine, secret};

pub(crate) const CHANGE: &str = "vm.machine.operation.change";
pub(crate) const IO: &str = "host.error.io";
const CHANGED: &str = "vm.machine.changed";
const ORDER: &str = "vm.machine.error.order";
const ROUNDS: u8 = 3;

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
    if open.is_undone() {
        return Ok(Verdict::Undo);
    }
    let next = match change {
        Change::Silent { is_silent } => {
            if open.is_committed() {
                silent(call, &open, *is_silent).await?;
            }
            return Ok(Verdict::Forward);
        }
        Change::Done { machine_type } => return done(call, open, machine_type.as_deref()).await,
        Change::Refuse { error, detail } => refused(open, error, detail.clone()),
        Change::Cancel if open.is_committed() => return Ok(Verdict::Forward),
        Change::Cancel => row::Model {
            cancel_requested: true,
            ..open
        },
        Change::Step { step: Stage::Start } if open.is_committed() => return Ok(Verdict::Forward),
        Change::Step { .. } | Change::Digest { .. } | Change::Back { .. }
            if open.is_committed() =>
        {
            return Err(disordered(&open));
        }
        Change::Step { step } => at(open, *step),
        Change::Digest { digest } => summed(open, digest)?,
        Change::Back { detail } => back(open, detail.clone())?,
    };
    let verdict = if next.is_undone() {
        Verdict::Undo
    } else {
        Verdict::Forward
    };
    operation::keep(tx, next).await?;
    Ok(verdict)
}

fn at(open: row::Model, step: Stage) -> row::Model {
    row::Model {
        step: Some(step.as_str().to_owned()),
        ..open
    }
}

fn refused(open: row::Model, error: &str, detail: Option<String>) -> row::Model {
    row::Model {
        error: Some(error.to_owned()),
        detail,
        ..open
    }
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
        return Ok(refused(open, IO, detail));
    }
    numbers.rounds += 1;
    let open = row::Model {
        numbers: serde_json::to_value(numbers)?,
        ..open
    };
    Ok(at(open, Stage::Image))
}

fn disordered(open: &row::Model) -> KeelError {
    KeelError::internal(ORDER).param("id", open.id.as_str())
}

async fn held(tx: &Db, open: &row::Model) -> Result<machine::Model> {
    machine::Entity::find_by_id(open.machine_id.as_str())
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(not_found)
}

async fn silent(call: &Call<OperationChange>, open: &row::Model, is_silent: bool) -> Result<()> {
    let tx = call.tx()?;
    let machine = held(tx, open).await?;
    let (from, to) = if is_silent {
        (State::Creating, State::Unknown)
    } else {
        (State::Unknown, State::Creating)
    };
    if machine.state != from.as_str() {
        return Ok(());
    }
    let machine = machine::ActiveModel {
        id: Set(machine.id),
        state: Set(to.as_str().to_owned()),
        ..Default::default()
    }
    .update(tx)
    .await?;
    announce(call, open, &machine)
}

async fn done(
    call: &Call<OperationChange>,
    open: row::Model,
    machine_type: Option<&str>,
) -> Result<Verdict> {
    let tx = call.tx()?;
    let stage = open.stage()?;
    let carried = match stage {
        Some(Stage::Start) => State::Running,
        Some(Stage::Net) => State::Stopped,
        _ => return Err(disordered(&open)),
    };
    let machine = held(tx, &open).await?;
    if machine.want != carried.as_str() {
        return Ok(Verdict::Forward);
    }
    let now = call.require::<dyn Clock>()?.now();
    let is_started = carried == State::Running;
    let mut kept = machine::ActiveModel {
        id: Set(machine.id),
        state: Set(carried.as_str().to_owned()),
        ..Default::default()
    };
    if is_started {
        kept.started_at = Set(Some(now));
    }
    if let Some(machine_type) = machine_type {
        kept.machine_type = Set(Some(machine_type.to_owned()));
    }
    let machine = kept.update(tx).await?;
    let id = open.number("machine_id", &machine.id)?;
    let addresses = call.require::<dyn Addresses>()?;
    for address in addresses.by_holder(tx, &id).await? {
        addresses.bind(tx, &address).await?;
    }
    secret::forget(tx, &id).await?;
    if is_started {
        let principal = open.principal.as_deref();
        let principal = principal.map(|principal| open.number("principal", principal));
        let principal = principal.transpose()?;
        let node = open.number("node_id", &machine.node_id)?;
        let entry = Entry {
            machine: &id,
            kind: EventKind::Started,
            reason: None,
            operation: Some(&call.params().operation),
            principal: principal.as_ref(),
            node: Some(&node),
            at: now,
        };
        history::record(tx, entry).await?;
    }
    announce(call, &open, &machine)?;
    operation::keep(tx, open.done(now)).await?;
    Ok(Verdict::Ended)
}

fn announce(
    call: &Call<OperationChange>,
    open: &row::Model,
    machine: &machine::Model,
) -> Result<()> {
    let id = open.number("machine_id", &machine.id)?;
    let subject = EventSubject {
        kind: SUBJECT.to_owned(),
        id,
        account_id: Some(open.number("account_id", &machine.account_id)?),
    };
    let told = json!({ "id": id, "name": machine.name, "state": machine.state });
    call.emit_about(CHANGED, subject, &told)
}

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::DateTime;

    use super::*;
    use crate::numbers::Numbers;

    fn open(digest: Option<&str>) -> row::Model {
        let numbers = Numbers {
            digest: digest.map(str::to_owned),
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
        }
    }

    #[test]
    fn a_disk_goes_back_for_its_image_three_times_and_the_fourth_is_a_refusal() {
        let mut row = open(Some("a"));
        for round in 1..=ROUNDS {
            row = back(at(row, Stage::Disk), None).unwrap();
            assert_eq!(row.stage().unwrap(), Some(Stage::Image));
            assert_eq!(row.numbers().unwrap().rounds, round);
            assert!(!row.is_undone());
        }
        let row = back(at(row, Stage::Disk), Some("gone".to_owned())).unwrap();
        assert!(row.is_undone());
        assert_eq!(row.stage().unwrap(), Some(Stage::Disk));
        assert_eq!(
            (row.error.as_deref(), row.detail.as_deref()),
            (Some(IO), Some("gone"))
        );
    }
}
