use std::collections::HashMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::{Query, SelectStatement};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    Set,
};
use keel::sdk::serde_json;

use crate::falls::Falls;
use crate::machine;
use crate::numbers::{BackNumbers, Numbers, PowerNumbers, SizeNumbers};
use crate::view::{not_found, within_transaction};

const BUSY: &str = "vm.machine.error.busy";
pub(crate) const KIND: &str = "vm.machine.error.operation";
pub(crate) const ROW: &str = "vm.machine.error.operation_row";
pub(crate) const GUEST_SILENT: &str = "vm.machine.error.guest_silent";
const RUNNING: &str = "running";
pub(crate) const DONE: &str = "done";
pub(crate) const FAILED: &str = "failed";
pub(crate) const CANCELLED: &str = "cancelled";
const FALLS: &str = "falls";
const SEEDED: &str = "seeded";
pub(crate) const STOPPER: &str = "stopper";
const BOOT: &str = "boot";
const ASKED_AT: &str = "askedAt";
const KEPT: &str = "kept";

pub(crate) mod row {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "vm_operation")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub machine_id: String,
        pub account_id: String,
        pub node_id: Option<String>,
        pub kind: String,
        pub step: Option<String>,
        #[sea_orm(column_type = "JsonBinary")]
        pub numbers: Json,
        pub state: String,
        pub cancel_requested: bool,
        pub power_off: bool,
        pub task_id: Option<String>,
        pub principal: Option<String>,
        pub created_at: DateTimeUtc,
        pub ended_at: Option<DateTimeUtc>,
        pub error: Option<String>,
        pub detail: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmOperationKind",
    rename_all = "snake_case"
)]
pub enum OperationKind {
    Create,
    Start,
    Shutdown,
    Restart,
    Stop,
    Resume,
    Edit,
    Grow,
    Reinstall,
    Delete,
    Move,
    Snapshot,
    Revert,
    SnapshotDelete,
    Restore,
    Recover,
}

impl OperationKind {
    pub const ALL: [OperationKind; 16] = [
        OperationKind::Create,
        OperationKind::Start,
        OperationKind::Shutdown,
        OperationKind::Restart,
        OperationKind::Stop,
        OperationKind::Resume,
        OperationKind::Edit,
        OperationKind::Grow,
        OperationKind::Reinstall,
        OperationKind::Delete,
        OperationKind::Move,
        OperationKind::Snapshot,
        OperationKind::Revert,
        OperationKind::SnapshotDelete,
        OperationKind::Restore,
        OperationKind::Recover,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            OperationKind::Create => "create",
            OperationKind::Start => "start",
            OperationKind::Shutdown => "shutdown",
            OperationKind::Restart => "restart",
            OperationKind::Stop => "stop",
            OperationKind::Resume => "resume",
            OperationKind::Edit => "edit",
            OperationKind::Grow => "grow",
            OperationKind::Reinstall => "reinstall",
            OperationKind::Delete => "delete",
            OperationKind::Move => "move",
            OperationKind::Snapshot => "snapshot",
            OperationKind::Revert => "revert",
            OperationKind::SnapshotDelete => "snapshot_delete",
            OperationKind::Restore => "restore",
            OperationKind::Recover => "recover",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmOperationStage",
    rename_all = "lowercase"
)]
pub(crate) enum Stage {
    Image,
    Put,
    Disk,
    Seed,
    Net,
    Start,
    Shutdown,
    Reboot,
    Reset,
    Size,
    Grow,
    Restore,
    Off,
    Stop,
    Trash,
    Forget,
    Drop,
}

impl Stage {
    const ALL: [Stage; 17] = [
        Stage::Image,
        Stage::Put,
        Stage::Disk,
        Stage::Seed,
        Stage::Net,
        Stage::Start,
        Stage::Shutdown,
        Stage::Reboot,
        Stage::Reset,
        Stage::Size,
        Stage::Grow,
        Stage::Restore,
        Stage::Off,
        Stage::Stop,
        Stage::Trash,
        Stage::Forget,
        Stage::Drop,
    ];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Stage::Image => "image",
            Stage::Put => "put",
            Stage::Disk => "disk",
            Stage::Seed => "seed",
            Stage::Net => "net",
            Stage::Start => "start",
            Stage::Shutdown => "shutdown",
            Stage::Reboot => "reboot",
            Stage::Reset => "reset",
            Stage::Size => "size",
            Stage::Grow => "grow",
            Stage::Restore => "restore",
            Stage::Off => "off",
            Stage::Stop => "stop",
            Stage::Trash => "trash",
            Stage::Forget => "forget",
            Stage::Drop => "drop",
        }
    }

    pub(crate) const fn is_for_a_running_machine(self) -> bool {
        matches!(self, Stage::Shutdown | Stage::Reboot | Stage::Reset)
    }

    pub(crate) const fn is_way_back(self) -> bool {
        matches!(
            self,
            Stage::Stop | Stage::Trash | Stage::Forget | Stage::Drop
        )
    }

    pub(crate) const fn next_back(self) -> Option<Self> {
        match self {
            Stage::Stop => Some(Stage::Trash),
            Stage::Trash => Some(Stage::Forget),
            Stage::Forget => Some(Stage::Drop),
            _ => None,
        }
    }
}

impl row::Model {
    pub(crate) fn kind(&self) -> Result<OperationKind> {
        OperationKind::from_name(&self.kind)
            .ok_or_else(|| KeelError::internal(KIND).param("id", self.id.as_str()))
    }

    pub(crate) fn stage(&self) -> Result<Option<Stage>> {
        let Some(step) = self.step.as_deref() else {
            return Ok(None);
        };
        let known = Stage::ALL.into_iter().find(|stage| stage.as_str() == step);
        known.map(Some).ok_or_else(|| self.unreadable("step"))
    }

    pub(crate) fn is_at(&self, stage: Stage) -> bool {
        self.step.as_deref() == Some(stage.as_str())
    }

    pub(crate) fn is_at_a_running_machine(&self) -> bool {
        let mut stages = Stage::ALL.into_iter();
        stages.any(|stage| stage.is_for_a_running_machine() && self.is_at(stage))
    }

    pub(crate) fn is_creation(&self) -> bool {
        self.kind == OperationKind::Create.as_str()
    }

    pub(crate) fn is_deletion(&self) -> bool {
        self.kind == OperationKind::Delete.as_str()
    }

    pub(crate) fn is_shutdown(&self) -> bool {
        self.kind == OperationKind::Shutdown.as_str()
    }

    pub(crate) fn is_restart(&self) -> bool {
        self.kind == OperationKind::Restart.as_str()
    }

    pub(crate) fn is_growth(&self) -> bool {
        self.kind == OperationKind::Grow.as_str()
    }

    pub(crate) fn is_resize(&self) -> bool {
        self.is_growth() || self.kind == OperationKind::Edit.as_str()
    }

    pub(crate) fn is_restart_its_guest_missed(&self) -> bool {
        self.is_restart() && self.state == FAILED && self.error.as_deref() == Some(GUEST_SILENT)
    }

    pub(crate) fn leaves_the_want(&self) -> bool {
        self.is_shutdown() || self.is_restart()
    }

    pub(crate) fn is_to_be_off(&self, machine: &machine::Model) -> bool {
        if self.leaves_the_want() {
            self.power_off
        } else {
            !machine.is_meant_to_run()
        }
    }

    pub(crate) fn gives_way(&self) -> bool {
        self.power_off && self.leaves_the_want() && !self.has_come_to_the_power()
    }

    pub(crate) fn has_come_to_the_power(&self) -> bool {
        self.is_at(Stage::Start) || self.is_at(Stage::Off)
    }

    pub(crate) fn is_powering_off(&self) -> bool {
        self.is_at(Stage::Off)
    }

    pub(crate) fn is_committed(&self) -> bool {
        !self.is_creation() || self.has_come_to_the_power()
    }

    pub(crate) fn is_undone(&self) -> bool {
        self.is_deletion()
            || (self.is_creation() && (self.cancel_requested || self.error.is_some()))
    }

    pub(crate) fn will_stop(&self) -> bool {
        self.power_off || self.is_undone() || self.kind == OperationKind::Stop.as_str()
    }

    pub(crate) fn can_be_cancelled(&self) -> bool {
        !self.is_undone() && !self.is_committed()
    }

    pub(crate) fn way_back(&self) -> Result<Option<Stage>> {
        if self.is_deletion() {
            return Ok(Some(self.stage()?.unwrap_or(Stage::Stop)));
        }
        if !self.is_creation() {
            return Ok(None);
        }
        Ok(match self.stage()? {
            None => None,
            Some(Stage::Image) if self.numbers()?.rounds == 0 => None,
            Some(Stage::Start | Stage::Off) => Some(Stage::Stop),
            Some(stage) if stage.is_way_back() => Some(stage),
            Some(_) => Some(Stage::Trash),
        })
    }

    pub(crate) fn may_be_on_the_node(&self) -> bool {
        !matches!(self.way_back(), Ok(None))
    }

    pub(crate) fn numbers(&self) -> Result<Numbers> {
        serde_json::from_value(self.numbers.clone())
            .map_err(|error| self.unreadable("numbers").source(error))
    }

    pub(crate) fn power_numbers(&self) -> Result<PowerNumbers> {
        serde_json::from_value(self.numbers.clone())
            .map_err(|error| self.unreadable("numbers").source(error))
    }

    pub(crate) fn back_numbers(&self) -> Result<BackNumbers> {
        serde_json::from_value(self.numbers.clone())
            .map_err(|error| self.unreadable("numbers").source(error))
    }

    pub(crate) fn size_numbers(&self) -> Result<SizeNumbers> {
        serde_json::from_value(self.numbers.clone())
            .map_err(|error| self.unreadable("numbers").source(error))
    }

    pub(crate) fn with_its_size_kept(self) -> Result<Self> {
        self.with(KEPT, Value::Bool(true))
    }

    pub(crate) fn has_kept_its_size(&self) -> bool {
        self.numbers.get(KEPT).and_then(Value::as_bool) == Some(true)
    }

    pub(crate) fn is_autostart(&self) -> Result<bool> {
        Ok(self.power_numbers()?.is_autostart)
    }

    pub(crate) fn started_in(self, boot: Option<String>) -> Result<Self> {
        self.with(BOOT, serde_json::to_value(boot)?)
    }

    pub(crate) fn asked_at(self, at: DateTime<Utc>) -> Result<Self> {
        if self.power_numbers()?.asked_at.is_some() {
            return Ok(self);
        }
        self.with(ASKED_AT, serde_json::to_value(at)?)
    }

    pub(crate) fn boot(&self) -> Option<&str> {
        self.numbers.get(BOOT).and_then(Value::as_str)
    }

    pub(crate) fn falls(&self) -> Falls {
        let kept = self.numbers.get(FALLS).cloned().map(serde_json::from_value);
        kept.transpose()
            .unwrap_or_else(|error| {
                tracing::error!(operation = %self.id, %error, "how often the tasks of an operation failed cannot be read, and is counted anew");
                None
            })
            .unwrap_or_default()
    }

    pub(crate) fn with_falls(self, falls: Falls) -> Result<Self> {
        self.with(FALLS, serde_json::to_value(falls)?)
    }

    pub(crate) fn seeded(self) -> Result<Self> {
        self.with(SEEDED, Value::Bool(true))
    }

    pub(crate) fn without_pause(self) -> Result<Self> {
        let falls = Falls {
            until: None,
            ..self.falls()
        };
        self.with_falls(falls)
    }

    pub(crate) fn stopped_by(self, principal: &Id) -> Result<Self> {
        let open = self
            .without_pause()?
            .with(STOPPER, Value::String(principal.to_string()))?;
        Ok(Self {
            power_off: true,
            ..open
        })
    }

    pub(crate) fn stopper(&self) -> Option<&str> {
        self.numbers.get(STOPPER).and_then(Value::as_str)
    }

    pub(crate) fn asked_by(&self) -> Option<&str> {
        self.stopper()
            .filter(|_| self.is_powering_off())
            .or(self.principal.as_deref())
    }

    fn with(mut self, member: &str, value: Value) -> Result<Self> {
        match self.numbers.as_object_mut() {
            Some(numbers) => {
                numbers.insert(member.to_owned(), value);
                Ok(self)
            }
            None => Err(self.unreadable("numbers")),
        }
    }

    pub(crate) fn may_have_left_a_seed(&self) -> bool {
        let is_seeded = self.numbers.get(SEEDED).and_then(Value::as_bool);
        let is_erased = self.is_at(Stage::Forget) || self.is_at(Stage::Drop);
        self.state == DONE || (is_seeded == Some(true) && !is_erased)
    }

    pub(crate) fn first_told(&self) -> Option<&str> {
        self.detail.as_deref()?.lines().next()
    }

    pub(crate) fn also_told(&self, told: Option<String>) -> Option<String> {
        let first = self.first_told().filter(|_| self.error.is_some());
        match (first, told) {
            (Some(first), Some(told)) if first != told => Some(format!("{first}\n{told}")),
            (first, told) => told.or_else(|| first.map(str::to_owned)),
        }
    }

    pub(crate) fn refused(self, error: &str, detail: Option<String>) -> Self {
        Self {
            error: Some(error.to_owned()),
            detail,
            ..self
        }
    }

    pub(crate) fn number(&self, member: &str, id: &str) -> Result<Id> {
        id.parse().map_err(|_| self.unreadable(member))
    }

    pub(crate) fn unreadable(&self, member: &str) -> KeelError {
        KeelError::internal(ROW)
            .param("id", self.id.as_str())
            .param("member", member)
    }

    pub(crate) fn ended(self, state: &str, at: DateTime<Utc>) -> Self {
        Self {
            state: state.to_owned(),
            ended_at: Some(at),
            ..self
        }
    }
}

#[derive(Clone, Debug)]
pub struct Begin<'a> {
    pub machine: &'a Id,
    pub kind: OperationKind,
    pub principal: Option<&'a Id>,
    pub numbers: Value,
    pub at: DateTime<Utc>,
}

pub async fn begin(tx: &Db, begin: Begin<'_>) -> Result<Id> {
    let machine = locked(tx, &begin.machine.to_string()).await?;
    refuse_busy(tx, &machine.id).await?;
    write(tx, begin, &machine).await
}

pub(crate) async fn locked(tx: &Db, machine: &str) -> Result<machine::Model> {
    living(tx, machine).await?.ok_or_else(not_found)
}

pub(crate) async fn living(tx: &Db, machine: &str) -> Result<Option<machine::Model>> {
    within_transaction(tx)?;
    let found = machine::Entity::find_by_id(machine)
        .lock_exclusive()
        .one(tx)
        .await?;
    Ok(found.filter(|machine| machine.deleted_at.is_none()))
}

pub(crate) async fn refuse_busy(tx: &Db, machine: &str) -> Result<()> {
    let Some(open) = open(tx, machine).await? else {
        return Ok(());
    };
    let kind = open.kind()?.as_str();
    Err(KeelError::conflict(format!("{BUSY}.{kind}")).param("operation", kind))
}

pub(crate) async fn write(tx: &Db, begin: Begin<'_>, machine: &machine::Model) -> Result<Id> {
    let id = Id::generate();
    row::ActiveModel {
        id: Set(id.to_string()),
        machine_id: Set(machine.id.clone()),
        account_id: Set(machine.account_id.clone()),
        node_id: Set(Some(machine.node_id.clone())),
        kind: Set(begin.kind.as_str().to_owned()),
        step: Set(None),
        numbers: Set(begin.numbers),
        state: Set(RUNNING.to_owned()),
        cancel_requested: Set(false),
        power_off: Set(false),
        task_id: Set(None),
        principal: Set(begin.principal.map(ToString::to_string)),
        created_at: Set(begin.at),
        ended_at: Set(None),
        error: Set(None),
        detail: Set(None),
    }
    .insert(tx)
    .await?;
    Ok(id)
}

pub(crate) async fn open(db: &Db, machine: &str) -> Result<Option<row::Model>> {
    Ok(row::Entity::find()
        .filter(row::Column::MachineId.eq(machine))
        .filter(row::Column::EndedAt.is_null())
        .one(db)
        .await?)
}

pub(crate) async fn going(db: &Db, id: &Id) -> Result<Option<row::Model>> {
    Ok(row::Entity::find_by_id(id.to_string())
        .filter(row::Column::EndedAt.is_null())
        .one(db)
        .await?)
}

pub(crate) async fn hold(tx: &Db, id: &str) -> Result<Option<row::Model>> {
    within_transaction(tx)?;
    Ok(row::Entity::find_by_id(id)
        .filter(row::Column::EndedAt.is_null())
        .lock_exclusive()
        .one(tx)
        .await?)
}

pub(crate) async fn keep(tx: &Db, row: row::Model) -> Result<()> {
    row::Entity::update(row::ActiveModel::from(row).reset_all())
        .exec(tx)
        .await?;
    Ok(())
}

pub(crate) async fn give(tx: &Db, id: &str, task: &Id) -> Result<()> {
    row::ActiveModel {
        id: Set(id.to_owned()),
        task_id: Set(Some(task.to_string())),
        ..Default::default()
    }
    .update(tx)
    .await?;
    Ok(())
}

pub(crate) async fn begun_on(
    db: &Db,
    node: &Id,
    kinds: &[OperationKind],
) -> Result<Vec<row::Model>> {
    Ok(row::Entity::find()
        .filter(row::Column::NodeId.eq(node.to_string()))
        .filter(row::Column::Kind.is_in(kinds.iter().map(|kind| kind.as_str())))
        .filter(row::Column::EndedAt.is_null())
        .order_by_asc(row::Column::Id)
        .all(db)
        .await?)
}

pub(crate) async fn by_id(db: &Db, id: &Id) -> Result<Option<row::Model>> {
    Ok(row::Entity::find_by_id(id.to_string()).one(db).await?)
}

pub(crate) async fn creation_of(db: &Db, machine: &str) -> Result<Option<row::Model>> {
    Ok(row::Entity::find()
        .filter(row::Column::MachineId.eq(machine))
        .filter(row::Column::Kind.eq(OperationKind::Create.as_str()))
        .one(db)
        .await?)
}

pub(crate) async fn is_never_made(db: &Db, machine: &str) -> Result<bool> {
    let ended = row::Entity::find()
        .filter(row::Column::MachineId.eq(machine))
        .filter(ended_before_it_was_made())
        .one(db)
        .await?;
    Ok(ended.is_some())
}

fn ended_before_it_was_made() -> Condition {
    let before_it_was_made = Condition::any()
        .add(row::Column::Step.is_null())
        .add(row::Column::Step.ne(Stage::Off.as_str()));
    Condition::all()
        .add(row::Column::Kind.eq(OperationKind::Create.as_str()))
        .add(row::Column::State.is_in([FAILED, CANCELLED]))
        .add(before_it_was_made)
}

fn machines_with(operation: Condition) -> SelectStatement {
    Query::select()
        .column(row::Column::MachineId)
        .from(row::Entity)
        .cond_where(operation)
        .to_owned()
}

pub(crate) fn idle() -> Condition {
    let open = Condition::all().add(row::Column::EndedAt.is_null());
    Condition::all()
        .add(machine::Column::DeletedAt.is_null())
        .add(machine::Column::Id.not_in_subquery(machines_with(open)))
}

pub(crate) fn idle_and_made() -> Condition {
    let never_made = machines_with(ended_before_it_was_made());
    idle().add(machine::Column::Id.not_in_subquery(never_made))
}

pub(crate) async fn open_of(db: &Db, machines: &[&str]) -> Result<HashMap<String, row::Model>> {
    let open = row::Entity::find()
        .filter(row::Column::MachineId.is_in(machines.iter().copied()))
        .filter(row::Column::EndedAt.is_null())
        .all(db)
        .await?;
    let by_machine = open.into_iter().map(|open| (open.machine_id.clone(), open));
    Ok(by_machine.collect())
}

pub(crate) async fn last_ended(db: &Db, machine: &str) -> Result<Option<row::Model>> {
    last_of(db, machine, &OperationKind::ALL).await
}

pub(crate) async fn last_of(
    db: &Db,
    machine: &str,
    kinds: &[OperationKind],
) -> Result<Option<row::Model>> {
    Ok(row::Entity::find()
        .filter(row::Column::MachineId.eq(machine))
        .filter(row::Column::Kind.is_in(kinds.iter().map(|kind| kind.as_str())))
        .filter(row::Column::EndedAt.is_not_null())
        .order_by_desc(row::Column::EndedAt)
        .order_by_desc(row::Column::Id)
        .limit(1)
        .one(db)
        .await?)
}
