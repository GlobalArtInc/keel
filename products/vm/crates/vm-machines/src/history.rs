use std::collections::HashMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use keel::sdk::system::PrincipalSource;

use crate::listing::NODE_OPTIONS;
use crate::machine;
use crate::view::{About, Words, is_admin, not_found, remembered, within_transaction};

pub(crate) const EVENTS: &str = "vm.machine.events";
pub(crate) const MACHINE_SCOPE: &str = "machine_id";
const KIND: &str = "vm.machine.error.event";

pub(crate) mod row {
    use keel::sdk::Owned;
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "vm_machine_event")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub machine_id: String,
        pub account_id: String,
        pub kind: String,
        pub reason: Option<String>,
        pub operation_id: Option<String>,
        pub principal: Option<String>,
        pub node_id: Option<String>,
        pub created_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}

    impl Owned for Entity {
        fn account_column() -> Self::Column {
            Column::AccountId
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachineEventKind",
    rename_all = "lowercase"
)]
pub enum EventKind {
    Created,
    Started,
    Stopped,
    Restarted,
    Paused,
    Resumed,
    Changed,
    Reinstalled,
    Moved,
    Restored,
    Suspended,
    Released,
    Deleted,
    Failed,
}

impl EventKind {
    pub const ALL: [EventKind; 14] = [
        EventKind::Created,
        EventKind::Started,
        EventKind::Stopped,
        EventKind::Restarted,
        EventKind::Paused,
        EventKind::Resumed,
        EventKind::Changed,
        EventKind::Reinstalled,
        EventKind::Moved,
        EventKind::Restored,
        EventKind::Suspended,
        EventKind::Released,
        EventKind::Deleted,
        EventKind::Failed,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            EventKind::Created => "created",
            EventKind::Started => "started",
            EventKind::Stopped => "stopped",
            EventKind::Restarted => "restarted",
            EventKind::Paused => "paused",
            EventKind::Resumed => "resumed",
            EventKind::Changed => "changed",
            EventKind::Reinstalled => "reinstalled",
            EventKind::Moved => "moved",
            EventKind::Restored => "restored",
            EventKind::Suspended => "suspended",
            EventKind::Released => "released",
            EventKind::Deleted => "deleted",
            EventKind::Failed => "failed",
        }
    }

    const fn tone(self) -> Tone {
        match self {
            EventKind::Started | EventKind::Resumed | EventKind::Created => Tone::Success,
            EventKind::Paused | EventKind::Suspended | EventKind::Deleted => Tone::Warning,
            EventKind::Failed => Tone::Danger,
            EventKind::Stopped => Tone::Neutral,
            EventKind::Restarted
            | EventKind::Changed
            | EventKind::Reinstalled
            | EventKind::Moved
            | EventKind::Restored
            | EventKind::Released => Tone::Info,
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Entry<'a> {
    pub machine: &'a Id,
    pub kind: EventKind,
    pub reason: Option<&'a str>,
    pub operation: Option<&'a Id>,
    pub principal: Option<&'a Id>,
    pub node: Option<&'a Id>,
    pub at: DateTime<Utc>,
}

pub async fn record(tx: &Db, entry: Entry<'_>) -> Result<Id> {
    within_transaction(tx)?;
    let machine = machine::Entity::find_by_id(entry.machine.to_string())
        .one(tx)
        .await?
        .ok_or_else(not_found)?;
    let id = Id::generate();
    row::ActiveModel {
        id: Set(id.to_string()),
        machine_id: Set(machine.id),
        account_id: Set(machine.account_id),
        kind: Set(entry.kind.as_str().to_owned()),
        reason: Set(entry.reason.map(str::to_owned)),
        operation_id: Set(entry.operation.map(ToString::to_string)),
        principal: Set(entry.principal.map(ToString::to_string)),
        node_id: Set(entry.node.map(ToString::to_string)),
        created_at: Set(entry.at),
    }
    .insert(tx)
    .await?;
    Ok(id)
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachineEvent",
    rename_all = "camelCase"
)]
struct EventRow {
    id: String,
    created_at: DateTime<Utc>,
    kind: EventKind,
    reason: Option<String>,
    node_id: Option<String>,
    principal: Option<String>,
}

struct Events;

#[async_trait]
impl ListSource for Events {
    type Row = EventRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<EventRow>> {
        let asked = call.params().scope.get(MACHINE_SCOPE);
        let machine = asked.and_then(Value::as_str).ok_or_else(not_found)?;
        let machine = remembered(call, machine).await?;
        let select = call
            .account_scope()
            .apply(row::Entity::find())
            .filter(row::Column::MachineId.eq(machine.id.as_str()));
        let page = fetch_page(select, call, spec).await?;
        let admin = is_admin(call);
        let logins = if admin {
            logins(call, &page.data).await?
        } else {
            HashMap::new()
        };
        let words = Words::of(call)?;
        let rows = page
            .data
            .into_iter()
            .map(|row| {
                let about = About {
                    machine: &row.machine_id,
                    operation: row.operation_id.as_deref(),
                };
                Ok(EventRow {
                    kind: EventKind::from_name(&row.kind)
                        .ok_or_else(|| KeelError::internal(KIND).param("id", row.id.as_str()))?,
                    reason: row.reason.map(|key| words.reason(&key, None, &about)),
                    node_id: row.node_id.filter(|_| admin),
                    principal: row
                        .principal
                        .filter(|_| admin)
                        .map(|id| logins.get(&id).cloned().unwrap_or(id)),
                    created_at: row.created_at,
                    id: row.id,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Page::new(rows, page.total).heading(machine.name))
    }
}

async fn logins(call: &Call<ListQuery>, rows: &[row::Model]) -> Result<HashMap<String, String>> {
    let principals = call.require::<dyn PrincipalSource>()?;
    let mut logins = HashMap::new();
    for id in rows.iter().filter_map(|row| row.principal.as_deref()) {
        if logins.contains_key(id) {
            continue;
        }
        let known = match id.parse() {
            Ok(parsed) => principals.by_id(parsed, call.db()).await?,
            Err(_) => None,
        };
        let login = known.map_or_else(|| id.to_owned(), |principal| principal.login);
        logins.insert(id.to_owned(), login);
    }
    Ok(logins)
}

pub(crate) fn events() -> FunctionDef {
    function::<ListQuery, Page<EventRow>>(EVENTS)
        .kind(Kind::List)
        .access(Level::User, crate::READ)
        .owned::<row::Entity>()
        .ui(List::new("vm.machine.events.title")
            .scope([MACHINE_SCOPE])
            .column(
                Column::new("createdAt", ColumnType::Datetime)
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new("kind", ColumnType::Status)
                    .map(EventKind::ALL.map(|kind| (kind.as_str(), kind.tone())))
                    .filter_options(EventKind::ALL.map(EventKind::as_str)),
            )
            .column(Column::new("reason", ColumnType::Text))
            .column(
                Column::new("nodeId", ColumnType::Text)
                    .level(Level::Admin)
                    .filter_remote(NODE_OPTIONS),
            )
            .column(Column::new("principal", ColumnType::Text).level(Level::Admin))
            .empty("vm.machine.events.empty", None)
            .invalidate_on(["vm.machine.*"]))
        .default_sort("createdAt", SortDir::Desc)
        .source(Events)
}
