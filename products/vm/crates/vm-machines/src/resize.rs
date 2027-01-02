use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, Set};
use keel::sdk::serde_json;
use keel::sdk::system::LimitSource;
use keel::types::ErrorCode;
use keel_vm_nodes::api::NodeDirectory;

use crate::close::{DELETED, announce, disordered, ended, held, noted};
use crate::create::{MEMORY_LEAST_MIB, UNFIT};
use crate::history::EventKind;
use crate::limits::{self, Amounts, Quota};
use crate::numbers::{Size, SizeNumbers};
use crate::operation::{self, DONE, FAILED, OperationKind, Stage, row};
use crate::placement::{self, Choice, Demand, Guest, Place, Reason};
use crate::power::{HALF_DELETED, Pick, UNMADE, ban, launched};
use crate::record::{Change, OperationChange, Verdict, at, direction, kept};
use crate::state::State;
use crate::view::{Words, is_admin, not_found, reached};
use crate::{disk, machine};

const SIZE: &str = "vm.machine.size";
const EDIT: &str = "vm.machine.edit";
const GROW: &str = "vm.disk.grow";
pub(crate) const CANNOT_RESIZE: &str = "operation || state in ['error', 'suspended']";
pub(crate) const CUT_SHORT: &str = "vm.machine.error.cut_short";
const HELD: &str = "vm.machine.error.size_held";
const NO_ROOM: &str = "vm.machine.error.size_no_room";
const NOT_BIGGER: &str = "vm.disk.error.not_bigger";
const SIZE_MIB: &str = "sizeMib";

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachineSize",
    rename_all = "camelCase"
)]
struct Sizes {
    id: Id,
    vcpu: i32,
    memory_mib: i64,
    size_mib: i64,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct MachineEdit {
    id: Id,
    #[schemars(range(min = 1))]
    vcpu: u16,
    #[schemars(range(min = MEMORY_LEAST_MIB))]
    memory_mib: u32,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct DiskGrow {
    id: Id,
    #[schemars(range(min = 1), extend("x-ui" = json!({ "help": "vm.disk.hint.sizeMib" })))]
    size_mib: u32,
}

pub(crate) fn edit_action() -> Action {
    Action::new("edit", ActionRole::Button)
        .screen(EDIT)
        .icon("sliders-horizontal")
}

pub(crate) fn grow_action() -> Action {
    Action::new("grow", ActionRole::Button)
        .screen(GROW)
        .icon("hard-drive")
}

pub(crate) fn size() -> FunctionDef {
    function::<Pick, Sizes>(SIZE)
        .kind(Kind::Get)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .key("id")
        .handler(|call: Call<Pick>| async move {
            let id = call.params().id;
            let machine = reached(&call, &id.to_string()).await?;
            let disk = disk::first_of(call.db(), &machine.id).await?;
            Ok(Sizes {
                id,
                vcpu: machine.vcpu,
                memory_mib: machine.memory_mib,
                size_mib: disk.ok_or_else(not_found)?.size_mib,
            })
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<MachineEdit, ()>(EDIT)
        .kind(Kind::Form)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .key("id")
        .ui(Form::new("vm.machine.edit.title")
            .read(SIZE)
            .page("main", ["vcpu", "memoryMib"])
            .note("vm.machine.edit.note"))
        .handler(|call: Call<MachineEdit>| async move {
            let MachineEdit {
                id,
                vcpu,
                memory_mib,
            } = *call.params();
            let to = |size| Size {
                vcpu: vcpu.into(),
                memory_mib: memory_mib.into(),
                ..size
            };
            resized(&call, &id, OperationKind::Edit, to).await
        })
}

pub(crate) fn grow() -> FunctionDef {
    function::<DiskGrow, ()>(GROW)
        .kind(Kind::Form)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .key("id")
        .ui(Form::new("vm.disk.grow.title")
            .read(SIZE)
            .page("main", [SIZE_MIB]))
        .handler(|call: Call<DiskGrow>| async move {
            let DiskGrow { id, size_mib } = *call.params();
            let to = |size| Size {
                disk_mib: size_mib.into(),
                ..size
            };
            resized(&call, &id, OperationKind::Grow, to).await
        })
}

async fn resized<P: Send + Sync + 'static>(
    call: &Call<P>,
    id: &Id,
    kind: OperationKind,
    to: impl FnOnce(Size) -> Size + Send,
) -> Result<()> {
    let tx = call.tx()?;
    let seen = reached(call, &id.to_string()).await?;
    let own = |member: &str, id: &str| id.parse::<Id>().map_err(|_| seen.unreadable(member));
    let account = own("account", &seen.account_id)?;
    let cluster = own("cluster", &seen.cluster_id)?;
    limits::hold(tx, &account).await?;
    placement::hold(tx, &cluster).await?;
    let machine = operation::locked(tx, &seen.id).await?;
    operation::refuse_busy(tx, &machine.id).await?;
    if machine.want == DELETED {
        return Err(KeelError::conflict(HALF_DELETED));
    }
    if ban(tx, &machine.id).await?.is_some() {
        return Err(KeelError::conflict(HELD));
    }
    if operation::is_never_made(tx, &machine.id).await? {
        return Err(KeelError::conflict(UNMADE));
    }
    let disk = disk::first_of(tx, &machine.id).await?;
    let disk = disk.ok_or_else(|| machine.unreadable("disk"))?;
    let before = Size {
        vcpu: machine.vcpu,
        memory_mib: machine.memory_mib,
        disk_mib: disk.size_mib,
    };
    let target = to(before);
    let last = operation::last_of(tx, &machine.id, &[kind]).await?;
    let is_said_again = target == before && last.is_some_and(|last| last.has_kept_its_size());
    if kind == OperationKind::Grow && target.disk_mib <= before.disk_mib && !is_said_again {
        return Err(KeelError::validation(NOT_BIGGER)
            .field(SIZE_MIB)
            .param("size", before.disk_mib));
    }
    if target == before && !is_said_again {
        return Ok(());
    }
    let quota = Quota::new(
        call.require::<dyn LimitSource>()?,
        call.require::<dyn Clock>()?,
    );
    quota.reserve(tx, &account, &growth(before, target)).await?;
    let demand = Demand {
        cluster,
        vcpus: u32::try_from(target.vcpu).map_err(|_| machine.unreadable("vcpu"))?,
        memory_mib: target.memory_mib,
        disk_mib: target.disk_mib,
        guest: Guest::Here {
            memory_mib: before.memory_mib,
            disk_mib: before.disk_mib,
        },
        node: Some(machine.node()?),
        storage: Some(own("storage", &disk.storage_id)?),
    };
    let Place { storage_name, .. } = place(call, tx, kind, &demand).await?;
    let spec_rev = machine.spec_rev + 1;
    machine::ActiveModel {
        spec_rev: Set(spec_rev),
        ..sized(&machine, before.larger(target))
    }
    .update(tx)
    .await?;
    grown(tx, disk, before.larger(target)).await?;
    let numbers = SizeNumbers::fresh(spec_rev, storage_name, before, target);
    let numbers = serde_json::to_value(numbers)?;
    launched(call, &machine, kind, Some(&call.principal().id), numbers).await
}

fn growth(before: Size, target: Size) -> Amounts {
    let more = |was: i64, is: i64| is.saturating_sub(was).max(0).unsigned_abs();
    Amounts {
        vcpu: more(before.vcpu.into(), target.vcpu.into()),
        memory_mib: more(before.memory_mib, target.memory_mib),
        disk_mib: more(before.disk_mib, target.disk_mib),
        ..Amounts::default()
    }
}

async fn place<P: Send + Sync>(
    call: &Call<P>,
    tx: &Db,
    kind: OperationKind,
    demand: &Demand<'_>,
) -> Result<Place> {
    let directory = call.require::<dyn NodeDirectory>()?;
    let reason = match placement::choose(tx, directory.as_ref(), demand).await {
        Ok(Choice::Found(place)) => return Ok(place),
        Ok(Choice::Refused { reason, .. }) => Some(reason),
        Ok(Choice::Nowhere(unfit)) => unfit.first().map(|one| one.reason),
        Err(error) if error.code() == ErrorCode::NotFound => None,
        Err(error) => return Err(error),
    };
    if !is_admin(call) {
        return Err(KeelError::conflict(NO_ROOM));
    }
    let reason = reason.unwrap_or(Reason::Storage);
    let word = if reason == Reason::Storage {
        "storage"
    } else {
        "node"
    };
    let told = Words::of(call)?.say(&reason.key(), &json!({}));
    let error = KeelError::conflict(format!("{UNFIT}.{word}")).param("reason", told);
    Err(match (kind, reason) {
        (OperationKind::Edit, Reason::Vcpu) => error.field("vcpu"),
        (OperationKind::Edit, Reason::Memory) => error.field("memoryMib"),
        (OperationKind::Grow, Reason::Disk | Reason::Storage) => error.field(SIZE_MIB),
        _ => error,
    })
}

fn sized(machine: &machine::Model, size: Size) -> machine::ActiveModel {
    machine::ActiveModel {
        id: Set(machine.id.clone()),
        vcpu: Set(size.vcpu),
        memory_mib: Set(size.memory_mib),
        ..Default::default()
    }
}

async fn grown(tx: &Db, disk: disk::Model, size: Size) -> Result<()> {
    disk::ActiveModel {
        id: Set(disk.id),
        size_mib: Set(size.disk_mib),
        ..Default::default()
    }
    .update(tx)
    .await?;
    Ok(())
}

pub(crate) async fn changed(
    call: &Call<OperationChange>,
    open: row::Model,
    change: &Change,
) -> Result<Verdict> {
    let is_growth = open.is_growth();
    match (open.stage()?, change) {
        (
            None | Some(Stage::Size),
            Change::Step {
                step: step @ Stage::Size,
            },
        )
        | (
            Some(Stage::Restore),
            Change::Step {
                step: step @ Stage::Restore,
            },
        ) => kept(call.tx()?, at(open, *step)?).await,
        (Some(Stage::Size | Stage::Grow), Change::Step { step: Stage::Grow }) if is_growth => {
            kept(call.tx()?, at(open, Stage::Grow)?).await
        }
        (Some(Stage::Size), Change::Done { .. }) if !is_growth => taken_over(call, open).await,
        (Some(Stage::Grow), Change::Done { .. }) => taken_over(call, open).await,
        (Some(Stage::Restore), Change::Done { .. }) => given_up(call, open, false).await,
        (Some(Stage::Size | Stage::Grow), Change::Refuse { error, detail, .. }) => {
            let open = open.refused(error, detail.clone());
            if error == CUT_SHORT {
                return given_up(call, open, true).await;
            }
            restored(call, open).await
        }
        (Some(Stage::Restore), Change::Refuse { detail, .. }) => {
            let detail = open.also_told(detail.clone());
            given_up(call, row::Model { detail, ..open }, true).await
        }
        (_, Change::Cancel | Change::Silent { .. }) => Ok(direction(&open)),
        _ => Err(disordered(&open)),
    }
}

async fn restored(call: &Call<OperationChange>, open: row::Model) -> Result<Verdict> {
    let tx = call.tx()?;
    machine::ActiveModel {
        id: Set(held(tx, &open).await?.id),
        spec_rev: Set(open.size_numbers()?.rev_back()),
        ..Default::default()
    }
    .update(tx)
    .await?;
    kept(tx, at(open, Stage::Restore)?).await
}

async fn taken_over(call: &Call<OperationChange>, open: row::Model) -> Result<Verdict> {
    let SizeNumbers { target, .. } = open.size_numbers()?;
    let machine = written(call.tx()?, &open, Some(target), !open.is_growth()).await?;
    let open = row::Model {
        detail: None,
        ..open
    };
    settled(call, open, &machine, (EventKind::Changed, DONE)).await
}

async fn given_up(
    call: &Call<OperationChange>,
    open: row::Model,
    is_kept: bool,
) -> Result<Verdict> {
    let SizeNumbers { before, .. } = open.size_numbers()?;
    let (size, open) = if is_kept {
        (None, open.with_its_size_kept()?)
    } else {
        (Some(before), open)
    };
    let needs_restart = is_kept && !open.is_growth();
    let machine = written(call.tx()?, &open, size, needs_restart).await?;
    settled(call, open, &machine, (EventKind::Failed, FAILED)).await
}

async fn written(
    tx: &Db,
    open: &row::Model,
    size: Option<Size>,
    needs_restart: bool,
) -> Result<machine::Model> {
    let machine = held(tx, open).await?;
    let mut change = match size {
        Some(size) => sized(&machine, size),
        None => machine::ActiveModel {
            id: Set(machine.id.clone()),
            ..Default::default()
        },
    };
    if let Some(size) = size {
        let disk = disk::first_of(tx, &machine.id).await?;
        let disk = disk.ok_or_else(|| machine.unreadable("disk"))?;
        grown(tx, disk, size).await?;
    }
    if needs_restart && machine.state != State::Stopped.as_str() {
        change.restart_needed = Set(true);
    }
    Ok(change.update(tx).await?)
}

async fn settled(
    call: &Call<OperationChange>,
    open: row::Model,
    machine: &machine::Model,
    (event, end): (EventKind, &str),
) -> Result<Verdict> {
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    noted(tx, &open, machine, (event, open.error.as_deref()), now).await?;
    announce(call, machine)?;
    if open.power_off && machine.state != State::Stopped.as_str() {
        let open = row::Model {
            error: None,
            detail: None,
            ..open
        };
        return kept(tx, at(open, Stage::Off)?).await;
    }
    ended(call, open.ended(end, now), machine).await?;
    Ok(Verdict::Ended)
}
