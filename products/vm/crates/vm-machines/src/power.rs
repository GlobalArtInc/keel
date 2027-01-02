use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ConnectionTrait, EntityTrait, QuerySelect};
use keel::sdk::serde_json;
use keel::sdk::system::account_in_service;

use crate::autostart::ACCOUNT;
use crate::close::{DELETED, held, poke, wants};
use crate::machine;
use crate::numbers::PowerNumbers;
use crate::operation::{self, Begin, OperationKind, Stage, row};
use crate::run::{self, Job};
use crate::state::State;
use crate::view::{Words, not_found, reached};

pub(crate) const START: &str = "vm.machine.start";
pub(crate) const STOP: &str = "vm.machine.stop";
const SHUTDOWN: &str = "vm.machine.shutdown";
const RESTART: &str = "vm.machine.restart";
const PREVIEW: &str = "vm.machine.restart.preview";
const FORCE: &str = "force";
pub(crate) const CANNOT_START: &str = "operation || !(state in ['stopped', 'unknown'])";
pub(crate) const CANNOT_STOP: &str = "operation.willStop || \
    (!operation && (state == 'error' || (state == 'stopped' && !leftOff)))";
pub(crate) const IS_NOT_UP: &str = "operation || !(state in ['running', 'unknown'])";
pub(crate) const OFF: &str = "vm.machine.error.off";
const HELD: &str = "vm.machine.error.held";
const OUT_OF_SERVICE: &str = "vm.machine.error.out_of_service";
const IN_SERVICE: &str = "in_service";
pub(crate) const UNMADE: &str = "vm.machine.error.unmade";
pub(crate) const HALF_DELETED: &str = "vm.machine.error.half_deleted";
const SAVEPOINT: &str = "SAVEPOINT vm_machine_stop";
const RELEASE: &str = "RELEASE SAVEPOINT vm_machine_stop";
const ROLLBACK: &str = "ROLLBACK TO SAVEPOINT vm_machine_stop";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Pick {
    pub(crate) id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Restart {
    id: Id,
    #[serde(default)]
    force: bool,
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

pub(crate) fn shutdown_action() -> Action {
    Action::new("shutdown", ActionRole::Button)
        .function(SHUTDOWN)
        .icon("power")
        .confirm()
}

pub(crate) fn restart_action() -> Action {
    Action::new("restart", ActionRole::Button)
        .function(RESTART)
        .icon("rotate-cw")
        .confirm_with(ConfirmDetails {
            from: Some(PREVIEW.to_owned()),
            ..ConfirmDetails::default()
        })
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

pub(crate) fn shutdown() -> FunctionDef {
    function::<Pick, ()>(SHUTDOWN)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .key("id")
        .handler(|call: Call<Pick>| async move { shut_down(&call).await })
}

pub(crate) fn restart() -> FunctionDef {
    function::<Restart, ()>(RESTART)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .key("id")
        .handler(|call: Call<Restart>| async move { restarted(&call).await })
}

pub(crate) fn preview() -> FunctionDef {
    function::<Pick, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .key("id")
        .handler(|call: Call<Pick>| async move { previewed(&call).await })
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
        (_, false) => Some(OUT_OF_SERVICE),
        (true, true) => Some(HELD),
        (false, true) => None,
    })
}

async fn free<P: Send + Sync>(
    call: &Call<P>,
    id: &Id,
) -> Result<(machine::Model, Option<&'static str>)> {
    let tx = call.tx()?;
    let seen = reached(call, &id.to_string()).await?;
    let machine = operation::locked(tx, &seen.id).await?;
    let ban = ban(tx, &machine.id).await?;
    if ban == Some(OUT_OF_SERVICE) {
        return Err(KeelError::conflict(OUT_OF_SERVICE));
    }
    operation::refuse_busy(tx, &machine.id).await?;
    Ok((machine, ban))
}

async fn refuse_to_raise(
    tx: &Db,
    machine: &machine::Model,
    ban: Option<&'static str>,
) -> Result<()> {
    if let Some(ban) = ban {
        return Err(KeelError::conflict(ban));
    }
    if machine.want == DELETED {
        return Err(KeelError::conflict(HALF_DELETED));
    }
    if operation::is_never_made(tx, &machine.id).await? {
        return Err(KeelError::conflict(UNMADE));
    }
    Ok(())
}

async fn started(call: &Call<Pick>) -> Result<()> {
    let (machine, ban) = free(call, &call.params().id).await?;
    if machine.state == State::Running.as_str() {
        return Ok(());
    }
    refuse_to_raise(call.tx()?, &machine, ban).await?;
    let (kind, want) = (OperationKind::Start, State::Running.as_str());
    powered(call, &machine, kind, PowerNumbers::fresh(), want).await
}

async fn restarted(call: &Call<Restart>) -> Result<()> {
    let Restart { id, force } = call.params();
    let (machine, ban) = free(call, id).await?;
    refuse_to_raise(call.tx()?, &machine, ban).await?;
    let is_up = [State::Running, State::Unknown].map(State::as_str);
    if !is_up.contains(&machine.state.as_str()) {
        return Err(KeelError::conflict(OFF));
    }
    let first = if *force {
        Stage::Reset
    } else if machine.restart_needed {
        Stage::Shutdown
    } else {
        Stage::Reboot
    };
    let numbers = PowerNumbers {
        first: Some(first),
        ..PowerNumbers::fresh()
    };
    let kind = OperationKind::Restart;
    powered(call, &machine, kind, numbers, &machine.want).await
}

async fn shut_down(call: &Call<Pick>) -> Result<()> {
    let tx = call.tx()?;
    let seen = reached(call, &call.params().id.to_string()).await?;
    let machine = operation::locked(tx, &seen.id).await?;
    operation::refuse_busy(tx, &machine.id).await?;
    if machine.want == DELETED {
        return Err(KeelError::conflict(HALF_DELETED));
    }
    if machine.state == State::Error.as_str() {
        return Ok(());
    }
    let kind = OperationKind::Shutdown;
    powered(call, &machine, kind, PowerNumbers::fresh(), &machine.want).await
}

async fn previewed(call: &Call<Pick>) -> Result<ConfirmPreview> {
    let machine = reached(call, &call.params().id.to_string()).await?;
    let words = Words::of(call)?;
    let told = |word: &str| words.say(&format!("{RESTART}.{word}"), &json!({}));
    let (text, at_once) = if machine.restart_needed {
        ("text_changes", "at_once_changes")
    } else {
        ("text", "at_once")
    };
    Ok(ConfirmPreview {
        title: Some(words.say(
            &format!("{RESTART}.title"),
            &json!({ "name": machine.name }),
        )),
        text: Some(told(text)),
        option: Some(ConfirmOption {
            param: FORCE.to_owned(),
            label: told("force"),
            hint: Some(told("force_hint")),
            always: false,
            content: ConfirmContent {
                banner: Some(told("force_banner")),
                banner_status: Some(NoteTone::Warning),
                text: Some(told(at_once)),
                ..ConfirmContent::default()
            },
        }),
        ..ConfirmPreview::default()
    })
}

async fn stopped(call: &Call<Pick>) -> Result<()> {
    let seen = reached(call, &call.params().id.to_string()).await?;
    let taken = taken(call.tx()?, &seen.id).await?;
    let (machine, open) = taken.ok_or_else(not_found)?;
    if let Some(open) = open {
        return sent_off(call, &machine, open).await;
    }
    if machine.want == DELETED {
        return Err(KeelError::conflict(HALF_DELETED));
    }
    if machine.state == State::Error.as_str() {
        return Ok(());
    }
    let (kind, want) = (OperationKind::Stop, State::Stopped.as_str());
    powered(call, &machine, kind, PowerNumbers::fresh(), want).await
}

pub(crate) async fn taken(
    tx: &Db,
    machine: &str,
) -> Result<Option<(machine::Model, Option<row::Model>)>> {
    loop {
        if let Some(open) = operation::open(tx, machine).await? {
            if let Some(open) = operation::hold(tx, &open.id).await? {
                return Ok(Some((held(tx, &open).await?, Some(open))));
            }
            continue;
        }
        tx.execute_unprepared(SAVEPOINT).await?;
        let found = operation::living(tx, machine).await?;
        if operation::open(tx, machine).await?.is_some() {
            tx.execute_unprepared(ROLLBACK).await?;
            continue;
        }
        tx.execute_unprepared(RELEASE).await?;
        return Ok(found.map(|machine| (machine, None)));
    }
}

pub(crate) async fn sent_off<P: Send + Sync>(
    call: &Call<P>,
    machine: &machine::Model,
    open: row::Model,
) -> Result<()> {
    let tx = call.tx()?;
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
    poke(call, machine)
}

async fn powered<P: Send + Sync + 'static>(
    call: &Call<P>,
    machine: &machine::Model,
    kind: OperationKind,
    numbers: PowerNumbers,
    want: &str,
) -> Result<()> {
    let numbers = serde_json::to_value(numbers)?;
    let asked_by = Some(&call.principal().id);
    begun(call, machine, kind, asked_by, numbers, want).await
}

pub(crate) async fn begun<P: Send + Sync + 'static>(
    call: &Call<P>,
    machine: &machine::Model,
    kind: OperationKind,
    principal: Option<&Id>,
    numbers: Value,
    want: &str,
) -> Result<()> {
    wants(call.tx()?, &machine.id, want).await?;
    launched(call, machine, kind, principal, numbers).await
}

pub(crate) async fn launched<P: Send + Sync + 'static>(
    call: &Call<P>,
    machine: &machine::Model,
    kind: OperationKind,
    principal: Option<&Id>,
    numbers: Value,
) -> Result<()> {
    let tx = call.tx()?;
    let begin = Begin {
        machine: &machine.number()?,
        kind,
        principal,
        numbers,
        at: call.require::<dyn Clock>()?.now(),
    };
    let operation = operation::write(tx, begin, machine).await?;
    let job = Job {
        operation: &operation.to_string(),
        kind,
        machine: &machine.id,
        name: &machine.name,
        node: &machine.node()?,
    };
    run::enqueue(call, job).await
}
