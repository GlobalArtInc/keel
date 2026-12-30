use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, Set};
use keel::sdk::serde_json;
use keel_vm_addresses::api::Addresses;

use crate::close::{announce, cancelled, disordered, held, noted, stuck, undone, unsure};
use crate::falls::{Falls, fell};
use crate::history::EventKind;
use crate::operation::{self, DONE, Stage, row};
use crate::state::State;
use crate::{machine, secret};

pub(crate) const CHANGE: &str = "vm.machine.operation.change";
pub(crate) const IO: &str = "host.error.io";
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
    let is_committed = open.is_committed();
    let next = match change {
        Change::Silent { is_silent } => {
            if is_committed {
                silent(call, &open, *is_silent).await?;
            }
            return Ok(Verdict::Forward);
        }
        Change::Done { machine_type } => return done(call, open, machine_type.as_deref()).await,
        Change::Refuse { error, detail } => open.refused(error, detail.clone()),
        Change::Cancel if is_committed => return Ok(Verdict::Forward),
        Change::Cancel => {
            let left = cancelled(call, open).await?;
            return Ok(left.map_or(Verdict::Ended, |_| Verdict::Undo));
        }
        Change::Step { step: Stage::Start } if is_committed => return Ok(Verdict::Forward),
        Change::Step { step } if !is_committed && !step.is_way_back() => at(open, *step)?,
        Change::Digest { digest } if !is_committed => summed(open, digest)?,
        Change::Back { detail } if !is_committed => back(open, detail.clone())?,
        _ => return Err(disordered(&open)),
    };
    kept(tx, next).await
}

async fn changed_back(
    call: &Call<OperationChange>,
    open: row::Model,
    change: &Change,
) -> Result<Verdict> {
    match change {
        Change::Step { step } if step.is_way_back() => {
            let next = open.stage()?.and_then(Stage::next_back);
            if ![open.way_back()?, next].contains(&Some(*step)) {
                return Err(disordered(&open));
            }
            return kept(call.tx()?, at(open, *step)?).await;
        }
        Change::Undone => undone(call, open).await?,
        Change::Unsure { detail } => unsure(call, open, detail.clone()).await?,
        Change::Stuck { error, detail } => stuck(call, open, error, detail.clone()).await?,
        _ => return Ok(Verdict::Undo),
    }
    Ok(Verdict::Ended)
}

async fn kept(tx: &Db, next: row::Model) -> Result<Verdict> {
    let verdict = if next.is_undone() {
        Verdict::Undo
    } else {
        Verdict::Forward
    };
    operation::keep(tx, next).await?;
    Ok(verdict)
}

fn at(open: row::Model, step: Stage) -> Result<row::Model> {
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
        noted(tx, &open, &machine, (EventKind::Started, None), now).await?;
    }
    announce(call, &open, &machine)?;
    let open = row::Model {
        detail: None,
        ..open
    };
    operation::keep(tx, open.ended(DONE, now)).await?;
    Ok(Verdict::Ended)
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
        for round in 1..=ROUNDS {
            row = back(at(row, Stage::Disk).unwrap(), None).unwrap();
            assert_eq!(row.stage().unwrap(), Some(Stage::Image));
            assert_eq!(row.numbers().unwrap().rounds, round);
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
