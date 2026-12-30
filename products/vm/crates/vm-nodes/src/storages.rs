use std::collections::{BTreeMap, HashMap, HashSet};

use keel::prelude::*;
use keel::sdk::referenced;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, DbErr, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    SqlErr,
};

use crate::answer::Measure;
use crate::api::{CLOSED_PERCENT, Clusters, Nodes, WARNING_PERCENT, used_percent};
use crate::cluster::StoredClusters;
use crate::deletion::DELETE;
use crate::poll::Station;
use crate::preparation::PREPARE;
use crate::screen::Words;
use crate::{cluster, node, preparation, storage, storage_prepared, storage_state};

const LIST: &str = "vm.node.storage.list";
const CREATE: &str = "vm.node.storage.create";
const OFFERED: &str = "vm.node.storage.offered";
const SUBJECT: &str = "vm.node.storage";
const CLUSTERS: &str = "vm.node.cluster.options";
const UNKNOWN_CLUSTER: &str = "vm.node.error.cluster";
pub(crate) const NOT_OFFERED: &str = "vm.node.error.storage_unknown";
const TAKEN: &str = "vm.node.error.storage_taken";
const MAX_NAME: usize = 32;
const MAX_OPTIONS: u32 = 100;
const DELETING: &str = "deleting";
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
pub(crate) struct Batch {
    #[schemars(length(min = 1))]
    pub(crate) ids: Vec<Id>,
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
    reason: Option<String>,
    can_prepare: bool,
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
            .column(node::Column::Name)
            .filter(node::Column::ClusterId.is_in(page.data.iter().map(|row| &row.cluster_id)))
            .filter(node::Column::Probe.is_not_null())
            .into_tuple::<(String, String, String)>()
            .all(call.db())
            .await?;
        let remembered: HashSet<(String, String)> = storage_prepared::Entity::find()
            .filter(storage_prepared::Column::Name.is_in(page.data.iter().map(|row| &row.name)))
            .all(call.db())
            .await?
            .into_iter()
            .map(|known| (known.node_id, known.name))
            .collect();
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
                let nodes: Vec<(&str, &str)> = answered
                    .iter()
                    .filter(|(cluster, ..)| *cluster == storage.cluster_id)
                    .map(|(_, node, name)| (node.as_str(), name.as_str()))
                    .collect();
                let state = if storage.deleting {
                    Some(DELETING)
                } else {
                    standing(nodes.iter().map(|(node, _)| *node), &states)
                };
                let was_prepared =
                    |node: &str| remembered.contains(&(node.to_owned(), storage.name.clone()));
                let reason = reason(&nodes, &states, was_prepared, &words);
                let row = row(storage, state, cluster_name, &states, &words);
                Ok(StorageRow { reason, ..row })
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

fn reason(
    nodes: &[(&str, &str)],
    states: &[storage_state::Model],
    was_prepared: impl Fn(&str) -> bool,
    words: &Words<'_>,
) -> Option<String> {
    let mut reasons = Vec::new();
    for state in states.iter().filter(|state| !state.prepared) {
        let Some((node, name)) = nodes.iter().find(|(node, _)| *node == state.node_id) else {
            continue;
        };
        if let Some(error) = &state.error {
            let detail = state.error_detail.as_deref().unwrap_or(error);
            reasons.push(words.refusal(name, error, detail));
        } else if was_prepared(node) {
            reasons.push(words.lost(name));
        }
    }
    (!reasons.is_empty()).then(|| reasons.join("; "))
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
    let can_prepare = !storage.deleting && states.iter().any(|state| !state.prepared);
    StorageRow {
        storage,
        state,
        cluster_name,
        nodes: states.len() as u64,
        total_mib,
        free_mib,
        room: seen.then(|| words.room(total_mib, free_mib)),
        clones: seen.then(|| states.iter().all(|state| state.clones)),
        reason: None,
        can_prepare,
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
                (DELETING, Tone::Warning),
            ]))
            .column(Column::new("clusterName", ColumnType::Text))
            .column(Column::new("room", ColumnType::Text))
            .column(Column::new("clones", ColumnType::Boolean))
            .column(Column::new("nodes", ColumnType::Number))
            .column(Column::new("createdAt", ColumnType::Datetime).sortable())
            .column(Column::new("reason", ColumnType::Text).message())
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(
                Action::new("prepare", ActionRole::Button)
                    .function(PREPARE)
                    .params([("id", "$id")])
                    .icon("wrench")
                    .hidden_if("!canPrepare")
                    .confirm(),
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
            .row_actions(["prepare", "delete"])
            .empty("vm.node.storage.empty", Some("create"))
            .invalidate_on(["vm.node.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Storages)
}

pub(crate) fn create(station: &Arc<Station>) -> FunctionDef {
    let station = Arc::clone(station);
    function::<StorageCreate, storage::Model>(CREATE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new("vm.node.storage.create.title").page("main", ["cluster", "name"]))
        .handler(move |call: Call<StorageCreate>| {
            let station = Arc::clone(&station);
            async move {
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
                    ..Default::default()
                }
                .insert(tx)
                .await
                .map_err(|error| refused(error, name))?;
                let nodes = rooms
                    .keys()
                    .map(|node| node::parsed(node, "id", node))
                    .collect::<Result<Vec<Id>>>()?;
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
                        ..Default::default()
                    }
                }))
                .exec_without_returning(tx)
                .await?;
                announce(&call, "vm.node.storage.created", &row)?;
                call.after_commit(move |_| async move {
                    settled(&station, &nodes).await;
                    Ok(())
                });
                Ok(row)
            }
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

async fn settled(station: &Station, nodes: &[Id]) {
    for node in nodes {
        if let Err(error) = preparation::prepare(station, node).await {
            tracing::error!(%node, error = %error, "a new storage is not prepared yet, the next look at the node goes on with it");
        }
        station.poke(node);
    }
}

pub(crate) fn announce<P>(call: &Call<P>, kind: &str, row: &storage::Model) -> Result<()> {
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
