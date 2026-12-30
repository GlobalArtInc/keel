use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};

use crate::machine;
use crate::view::{not_found, within_transaction};

const BUSY: &str = "vm.machine.error.busy";
const KIND: &str = "vm.machine.error.operation";
const RUNNING: &str = "running";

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

impl row::Model {
    pub(crate) fn kind(&self) -> Result<OperationKind> {
        OperationKind::from_name(&self.kind)
            .ok_or_else(|| KeelError::internal(KIND).param("id", self.id.as_str()))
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
    within_transaction(tx)?;
    let machine = machine::Entity::find_by_id(begin.machine.to_string())
        .lock_exclusive()
        .one(tx)
        .await?
        .filter(|machine| machine.deleted_at.is_none())
        .ok_or_else(not_found)?;
    if let Some(open) = open(tx, &machine.id).await? {
        let kind = open.kind()?.as_str();
        return Err(KeelError::conflict(format!("{BUSY}.{kind}")).param("operation", kind));
    }
    let id = Id::generate();
    row::ActiveModel {
        id: Set(id.to_string()),
        machine_id: Set(machine.id),
        account_id: Set(machine.account_id),
        node_id: Set(Some(machine.node_id)),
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

pub(crate) async fn last_ended(db: &Db, machine: &str) -> Result<Option<row::Model>> {
    Ok(row::Entity::find()
        .filter(row::Column::MachineId.eq(machine))
        .filter(row::Column::EndedAt.is_not_null())
        .order_by_desc(row::Column::EndedAt)
        .order_by_desc(row::Column::Id)
        .limit(1)
        .one(db)
        .await?)
}
