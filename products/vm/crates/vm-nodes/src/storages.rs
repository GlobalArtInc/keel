use std::collections::{BTreeMap, HashMap, HashSet};

use keel::prelude::*;
use keel::sdk::referenced;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, DbErr, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    SqlErr,
};

use crate::answer::Measure;
use crate::api::{CLOSED_PERCENT, Clusters, WARNING_PERCENT, used_percent};
use crate::cluster::StoredClusters;
use crate::screen::Words;
use crate::{cluster, node, storage, storage_state};

const LIST: &str = "vm.node.storage.list";
const CREATE: &str = "vm.node.storage.create";
const DELETE: &str = "vm.node.storage.delete";
const OFFERED: &str = "vm.node.storage.offered";
const SUBJECT: &str = "vm.node.storage";
const CLUSTERS: &str = "vm.node.cluster.options";
const UNKNOWN_CLUSTER: &str = "vm.node.error.cluster";
const NOT_OFFERED: &str = "vm.node.error.storage_unknown";
const TAKEN: &str = "vm.node.error.storage_taken";
const IN_USE: &str = "vm.node.error.storage_used";
const MAX_NAME: usize = 32;
const MAX_OPTIONS: u32 = 100;
const MISSING: &str = "missing";
const UNPREPARED: &str = "unprepared";
const FILLED: &str = "filled";
const LOW: &str = "low";
const WORKS: &str = "works";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct StorageCreate {
    #[schemars(extend("x-keel" = json!({ "options": CLUSTERS })))]
    cluster: Id,
    #[schemars(length(min = 1, max = MAX_NAME), extend("x-keel" = json!({ "options": OFFERED }), "x-ui" = json!({ "help": "vm.node.storage.hint.name" })))]
    name: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct StorageRow {
    #[serde(flatten)]
    storage: storage::Model,
    state: Option<&'static str>,
    cluster_name: String,
    nodes: u64,
    total_mib: i64,
    free_mib: i64,
    room: Option<String>,
    clones: Option<bool>,
}

struct Storages;

#[async_trait]
impl ListSource for Storages {
    type Row = StorageRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<StorageRow>> {
        let page = fetch_page(storage::Entity::find(), call, spec).await?;
        let total = page.total;
        let names: HashMap<String, String> = cluster::Entity::find()
            .filter(cluster::Column::Id.is_in(page.data.iter().map(|row| row.cluster_id.as_str())))
            .all(call.db())
            .await?
            .into_iter()
            .map(|cluster| (cluster.id, cluster.name))
            .collect();
        let mut states: HashMap<String, Vec<storage_state::Model>> = HashMap::new();
        let ids = page.data.iter().map(|row| row.id.as_str());
        for state in storage_state::Entity::find()
            .filter(storage_state::Column::StorageId.is_in(ids))
            .all(call.db())
            .await?
        {
            let of_storage = states.entry(state.storage_id.clone()).or_default();
            of_storage.push(state);
        }
        let answered = node::Entity::find()
            .select_only()
            .column(node::Column::ClusterId)
            .column(node::Column::Id)
            .filter(node::Column::ClusterId.is_in(page.data.iter().map(|row| &row.cluster_id)))
            .filter(node::Column::Probe.is_not_null())
            .into_tuple::<(String, String)>()
            .all(call.db())
            .await?;
        let words = Words::of(call)?;
        let rows = page
            .data
            .into_iter()
            .map(|storage| {
                let cluster_name = names.get(&storage.cluster_id).cloned().ok_or_else(|| {
                    KeelError::internal("vm.node.error.cluster_missing")
                        .param("id", storage.cluster_id.as_str())
                })?;
                let states = states.remove(&storage.id).unwrap_or_default();
                let nodes = answered
                    .iter()
                    .filter(|(cluster, _)| *cluster == storage.cluster_id)
                    .map(|(_, node)| node.as_str());
                let state = standing(nodes, &states);
                Ok(row(storage, state, cluster_name, &states, &words))
            })
            .collect::<Result<_>>()?;
        Ok(Page::new(rows, total))
    }
}

fn standing<'a>(
    mut answered: impl Iterator<Item = &'a str>,
    states: &[storage_state::Model],
) -> Option<&'static str> {
    let offering: HashSet<&str> = states.iter().map(|state| state.node_id.as_str()).collect();
    if answered.any(|node| !offering.contains(node)) {
        Some(MISSING)
    } else if states.iter().any(|state| !state.prepared) {
        Some(UNPREPARED)
    } else if states.iter().any(|state| state.filled) {
        Some(FILLED)
    } else if states.iter().any(|state| state.low) {
        Some(LOW)
    } else {
        (!states.is_empty()).then_some(WORKS)
    }
}

fn row(
    storage: storage::Model,
    state: Option<&'static str>,
    cluster_name: String,
    states: &[storage_state::Model],
    words: &Words<'_>,
) -> StorageRow {
    let sum = |amount: fn(&storage_state::Model) -> i64| {
        states.iter().map(amount).fold(0, i64::saturating_add)
    };
    let (total_mib, free_mib) = (sum(|state| state.total_mib), sum(|state| state.free_mib));
    let seen = !states.is_empty();
    StorageRow {
        storage,
        state,
        cluster_name,
        nodes: states.len() as u64,
        total_mib,
        free_mib,
        room: seen.then(|| words.room(total_mib, free_mib)),
        clones: seen.then(|| states.iter().all(|state| state.clones)),
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<StorageRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("vm.node.storage.list.title")
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(Column::new("state", ColumnType::Status).beside().map([
                (WORKS, Tone::Success),
                (LOW, Tone::Warning),
                (FILLED, Tone::Danger),
                (UNPREPARED, Tone::Neutral),
                (MISSING, Tone::Danger),
            ]))
            .column(Column::new("clusterName", ColumnType::Text))
            .column(Column::new("room", ColumnType::Text))
            .column(Column::new("clones", ColumnType::Boolean))
            .column(Column::new("nodes", ColumnType::Number))
            .column(Column::new("createdAt", ColumnType::Datetime).sortable())
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                        from: None,
                    }),
            )
            .row_actions(["delete"])
            .empty("vm.node.storage.empty", Some("create"))
            .invalidate_on(["vm.node.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Storages)
}

pub(crate) fn create() -> FunctionDef {
    function::<StorageCreate, storage::Model>(CREATE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new("vm.node.storage.create.title").page("main", ["cluster", "name"]))
        .handler(|call: Call<StorageCreate>| async move {
            let params = call.params();
            let name = params.name.as_str();
            let tx = call.tx()?;
            if !StoredClusters.exists(tx, &params.cluster).await? {
                return Err(unknown_cluster());
            }
            let cluster = params.cluster.to_string();
            let nodes = node::Entity::find()
                .filter(node::Column::ClusterId.eq(cluster.as_str()))
                .order_by_asc(node::Column::Id)
                .lock_shared()
                .all(tx)
                .await?;
            let mut rooms: BTreeMap<String, Measure> = BTreeMap::new();
            for node in nodes {
                if let Some(room) = node.measured()?.storages.remove(name) {
                    rooms.insert(node.id, room);
                }
            }
            if rooms.is_empty() {
                return Err(KeelError::validation(NOT_OFFERED)
                    .field("name")
                    .param("name", name));
            }
            let now = call.require::<dyn Clock>()?.now();
            let row = storage::ActiveModel {
                id: Set(Id::generate().to_string()),
                cluster_id: Set(cluster),
                name: Set(name.to_owned()),
                created_at: Set(now),
            }
            .insert(tx)
            .await
            .map_err(|error| refused(error, name))?;
            storage_state::Entity::insert_many(rooms.into_iter().map(|(node, room)| {
                let percent = used_percent(room.total_mib, room.free_mib);
                storage_state::ActiveModel {
                    storage_id: Set(row.id.clone()),
                    node_id: Set(node),
                    total_mib: Set(room.total_mib),
                    free_mib: Set(room.free_mib),
                    clones: Set(room.clones),
                    prepared: Set(room.prepared),
                    low: Set(percent >= WARNING_PERCENT),
                    filled: Set(percent >= CLOSED_PERCENT),
                    seen_at: Set(now),
                }
            }))
            .exec_without_returning(tx)
            .await?;
            announce(&call, "vm.node.storage.created", &row)?;
            Ok(row)
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("ids")
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            let rows = storage::Entity::find()
                .filter(storage::Column::Id.is_in(ids))
                .order_by_asc(storage::Column::Id)
                .lock_exclusive()
                .all(tx)
                .await?;
            let deleted = storage::Entity::delete_many()
                .filter(storage::Column::Id.is_in(rows.iter().map(|row| row.id.as_str())))
                .exec(tx)
                .await
                .map_err(|error| {
                    if referenced(&error).is_some() {
                        KeelError::conflict(IN_USE).source(error)
                    } else {
                        error.into()
                    }
                })?
                .rows_affected;
            for row in &rows {
                announce(&call, "vm.node.storage.deleted", row)?;
            }
            Ok(Deleted { deleted })
        })
}

pub(crate) fn offered() -> FunctionDef {
    function::<OptionsQuery, Choices>(OFFERED)
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let limit = query.limit.clamp(1, MAX_OPTIONS) as usize;
            let clusters: HashMap<String, String> = cluster::Entity::find()
                .all(call.db())
                .await?
                .into_iter()
                .map(|cluster| (cluster.id, cluster.name))
                .collect();
            let known: Vec<(String, String)> = storage::Entity::find()
                .all(call.db())
                .await?
                .into_iter()
                .map(|storage| (storage.cluster_id, storage.name))
                .collect();
            let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for node in node::Entity::find()
                .order_by_asc(node::Column::Id)
                .all(call.db())
                .await?
            {
                for name in node.measured()?.storages.into_keys() {
                    let pair = (node.cluster_id.clone(), name);
                    if known.contains(&pair) {
                        continue;
                    }
                    let clusters = clusters.get(&pair.0).into_iter().cloned();
                    let of_name = found.entry(pair.1).or_default();
                    for cluster in clusters {
                        if !of_name.contains(&cluster) {
                            of_name.push(cluster);
                        }
                    }
                }
            }
            let mut choices = found.into_iter().filter(|(name, _)| {
                if !query.values.is_empty() {
                    return query.values.contains(name);
                }
                name.contains(&query.search.to_lowercase())
                    && query.cursor.as_ref().is_none_or(|cursor| name > cursor)
            });
            let data = choices
                .by_ref()
                .take(limit)
                .map(|(name, clusters)| Choice::new(name.clone(), name).hint(clusters.join(", ")))
                .collect();
            Ok(Choices {
                data,
                more: choices.next().is_some(),
                total: None,
            })
        })
}

fn announce<P>(call: &Call<P>, kind: &str, row: &storage::Model) -> Result<()> {
    call.emit_about(
        kind,
        EventSubject {
            kind: SUBJECT.to_owned(),
            id: node::parsed(&row.id, "id", &row.id)?,
            account_id: None,
        },
        &json!({ "id": row.id, "name": row.name }),
    )
}

fn refused(error: DbErr, name: &str) -> KeelError {
    if referenced(&error).is_some() {
        return unknown_cluster().source(error);
    }
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(_)) => {
            KeelError::conflict(TAKEN).field("name").param("name", name)
        }
        _ => error.into(),
    }
}

fn unknown_cluster() -> KeelError {
    KeelError::validation(UNKNOWN_CLUSTER).field("cluster")
}
