use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ConnectionTrait, EntityTrait, QuerySelect};
use keel::sdk::serde_json;
use keel::sdk::system::account_in_service;

use crate::autostart::ACCOUNT;
use crate::close::{DELETED, held, poke, wants};
use crate::machine;
use crate::numbers::PowerNumbers;
use crate::operation::{self, Begin, OperationKind, row};
use crate::run::{self, Job};
use crate::state::State;
use crate::view::{not_found, reached};

pub(crate) const START: &str = "vm.machine.start";
pub(crate) const STOP: &str = "vm.machine.stop";
pub(crate) const CANNOT_START: &str = "operation || !(state in ['stopped', 'unknown'])";
pub(crate) const CANNOT_STOP: &str = "operation.willStop || \
    (!operation && (state == 'error' || (state == 'stopped' && !leftOff)))";
const HELD: &str = "vm.machine.error.held";
const OUT_OF_SERVICE: &str = "vm.machine.error.out_of_service";
const IN_SERVICE: &str = "in_service";
const UNMADE: &str = "vm.machine.error.unmade";
const HALF_DELETED: &str = "vm.machine.error.half_deleted";
const SAVEPOINT: &str = "SAVEPOINT vm_machine_stop";
const RELEASE: &str = "RELEASE SAVEPOINT vm_machine_stop";
const ROLLBACK: &str = "ROLLBACK TO SAVEPOINT vm_machine_stop";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Pick {
    pub(crate) id: Id,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachineLeftOff",
    rename_all = "camelCase"
)]
pub(crate) struct LeftOff {
    meant_to_run: bool,
}

impl LeftOff {
    pub(crate) fn of(machine: &machine::Model, open: Option<&row::Model>) -> Option<Self> {
        let is_left_off = open.is_none() && machine.is_left_off();
        is_left_off.then_some(Self { meant_to_run: true })
    }
}

pub(crate) fn start_action() -> Action {
    Action::new("start", ActionRole::Button)
        .function(START)
        .icon("play")
}

pub(crate) fn stop_action() -> Action {
    Action::new("stop", ActionRole::Button)
        .function(STOP)
        .icon("power-off")
        .confirm()
}

pub(crate) fn start() -> FunctionDef {
    function::<Pick, ()>(START)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .key("id")
        .handler(|call: Call<Pick>| async move { started(&call).await })
}

pub(crate) fn stop() -> FunctionDef {
    function::<Pick, ()>(STOP)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .key("id")
        .handler(|call: Call<Pick>| async move { stopped(&call).await })
}

pub(crate) async fn ban(db: &Db, machine: &str) -> Result<Option<&'static str>> {
    let found = machine::Entity::find_by_id(machine)
        .select_only()
        .column(machine::Column::Hold)
        .expr_as(Expr::cust(account_in_service(ACCOUNT)), IN_SERVICE)
        .into_tuple::<(bool, bool)>()
        .one(db)
        .await?;
    Ok(match found.ok_or_else(not_found)? {
        (true, _) => Some(HELD),
        (false, false) => Some(OUT_OF_SERVICE),
        (false, true) => None,
    })
}

async fn started(call: &Call<Pick>) -> Result<()> {
    let tx = call.tx()?;
    let seen = reached(call, &call.params().id.to_string()).await?;
    let machine = operation::locked(tx, &seen.id).await?;
    operation::refuse_busy(tx, &machine.id).await?;
    if machine.state == State::Running.as_str() {
        return Ok(());
    }
    if machine.hold {
        return Err(KeelError::conflict(HELD));
    }
    if machine.want == DELETED {
        return Err(KeelError::conflict(HALF_DELETED));
    }
    if operation::is_never_made(tx, &machine.id).await? {
        return Err(KeelError::conflict(UNMADE));
    }
    powered(call, &machine, OperationKind::Start, State::Running).await
}

async fn stopped(call: &Call<Pick>) -> Result<()> {
    let tx = call.tx()?;
    let seen = reached(call, &call.params().id.to_string()).await?;
    loop {
        if let Some(open) = operation::open(tx, &seen.id).await? {
            if let Some(open) = operation::hold(tx, &open.id).await? {
                return stopped_within(call, open).await;
            }
            continue;
        }
        tx.execute_unprepared(SAVEPOINT).await?;
        let machine = operation::locked(tx, &seen.id).await?;
        if operation::open(tx, &machine.id).await?.is_some() {
            tx.execute_unprepared(ROLLBACK).await?;
            continue;
        }
        tx.execute_unprepared(RELEASE).await?;
        if machine.want == DELETED {
            return Err(KeelError::conflict(HALF_DELETED));
        }
        if machine.state == State::Error.as_str() {
            return Ok(());
        }
        return powered(call, &machine, OperationKind::Stop, State::Stopped).await;
    }
}

async fn stopped_within(call: &Call<Pick>, open: row::Model) -> Result<()> {
    let tx = call.tx()?;
    let machine = held(tx, &open).await?;
    if machine.is_meant_to_run() {
        wants(tx, &machine.id, State::Stopped.as_str()).await?;
    }
    let is_on_its_way = open.will_stop();
    if is_on_its_way && open.falls().until.is_none() {
        return Ok(());
    }
    let next = if is_on_its_way {
        open.without_pause()?
    } else {
        open.stopped_by(&call.principal().id)?
    };
    operation::keep(tx, next).await?;
    poke(call, &machine)
}

async fn powered(
    call: &Call<Pick>,
    machine: &machine::Model,
    kind: OperationKind,
    want: State,
) -> Result<()> {
    let numbers = serde_json::to_value(PowerNumbers::fresh())?;
    begun(call, machine, kind, numbers, want.as_str()).await
}

pub(crate) async fn begun(
    call: &Call<Pick>,
    machine: &machine::Model,
    kind: OperationKind,
    numbers: Value,
    want: &str,
) -> Result<()> {
    let tx = call.tx()?;
    let begin = Begin {
        machine: &call.params().id,
        kind,
        principal: Some(&call.principal().id),
        numbers,
        at: call.require::<dyn Clock>()?.now(),
    };
    let operation = operation::write(tx, begin, machine).await?;
    wants(tx, &machine.id, want).await?;
    let job = Job {
        operation: &operation.to_string(),
        kind,
        machine: &machine.id,
        name: &machine.name,
        node: &machine.node()?,
    };
    run::enqueue(call, job).await
}
