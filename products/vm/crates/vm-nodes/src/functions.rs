use std::collections::HashMap;

use keel::prelude::*;
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter,
    QueryOrder, QuerySelect, Set, SqlErr,
};

use crate::directory::card;
use crate::screen::{GET as NODE_GET, Words};
use crate::{cluster, node};

const NODE_LIST: &str = "vm.node.list";
const CLUSTER_GET: &str = "vm.node.cluster.get";
const CLUSTER_EDIT: &str = "vm.node.cluster.edit";
const CLUSTER_SUBJECT: &str = "vm.node.cluster";
const NAME_TAKEN: &str = "vm.node.error.cluster_name";
const MAX_NAME: usize = 64;
const MAX_RESERVE_MIB: i64 = 1_048_576;
const MAX_OPTIONS: u32 = 100;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
enum CpuLevel {
    #[serde(rename = "x86-64-v2")]
    V2,
    #[serde(rename = "x86-64-v3")]
    V3,
    #[serde(rename = "x86-64-v4")]
    V4,
}

impl CpuLevel {
    const fn as_str(self) -> &'static str {
        match self {
            CpuLevel::V2 => "x86-64-v2",
            CpuLevel::V3 => "x86-64-v3",
            CpuLevel::V4 => "x86-64-v4",
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ClusterEdit {
    id: Id,
    #[schemars(length(min = 1, max = MAX_NAME))]
    name: String,
    cpu_level: CpuLevel,
    #[schemars(range(min = 0, max = MAX_RESERVE_MIB))]
    reserve_memory_mib: i64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct NodeRow {
    #[serde(flatten)]
    node: node::Model,
    cluster_name: String,
    takes_machines: bool,
    memory: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ClusterRow {
    #[serde(flatten)]
    cluster: cluster::Model,
    nodes: i64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ClusterListRow {
    #[serde(flatten)]
    row: ClusterRow,
    reserve_memory: String,
}

struct Nodes;

#[async_trait]
impl ListSource for Nodes {
    type Row = NodeRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<NodeRow>> {
        let page = fetch_page(node::Entity::find(), call, spec).await?;
        let total = page.total;
        let rows = node_rows(call.db(), page.data, &Words::of(call)?).await?;
        Ok(Page::new(rows, total))
    }
}

struct Clusters;

#[async_trait]
impl ListSource for Clusters {
    type Row = ClusterListRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<ClusterListRow>> {
        let page = fetch_page(cluster::Entity::find(), call, spec).await?;
        let total = page.total;
        let words = Words::of(call)?;
        let rows = cluster_rows(call.db(), page.data)
            .await?
            .into_iter()
            .map(|row| ClusterListRow {
                reserve_memory: words.size(row.cluster.reserve_memory_mib),
                row,
            })
            .collect();
        Ok(Page::new(rows, total))
    }
}

async fn node_rows<C: ConnectionTrait>(
    db: &C,
    nodes: Vec<node::Model>,
    words: &Words<'_>,
) -> Result<Vec<NodeRow>> {
    let ids: Vec<String> = nodes.iter().map(|node| node.cluster_id.clone()).collect();
    let clusters: HashMap<String, cluster::Model> = cluster::Entity::find()
        .filter(cluster::Column::Id.is_in(ids))
        .all(db)
        .await?
        .into_iter()
        .map(|cluster| (cluster.id.clone(), cluster))
        .collect();
    nodes
        .into_iter()
        .map(|node| {
            let cluster = clusters.get(&node.cluster_id).ok_or_else(|| {
                KeelError::internal("vm.node.error.cluster_missing")
                    .param("id", node.cluster_id.as_str())
            })?;
            let card = card(&node, cluster)?;
            let memory = card.memory;
            Ok(NodeRow {
                takes_machines: card.takes_machines(),
                memory: node
                    .probe
                    .is_some()
                    .then(|| words.used(memory.total_mib, memory.free_mib)),
                cluster_name: cluster.name.clone(),
                node,
            })
        })
        .collect()
}

async fn cluster_rows<C: ConnectionTrait>(
    db: &C,
    clusters: Vec<cluster::Model>,
) -> Result<Vec<ClusterRow>> {
    let ids: Vec<String> = clusters.iter().map(|cluster| cluster.id.clone()).collect();
    let counts: HashMap<String, i64> = node::Entity::find()
        .select_only()
        .column(node::Column::ClusterId)
        .column_as(node::Column::Id.count(), "nodes")
        .filter(node::Column::ClusterId.is_in(ids))
        .group_by(node::Column::ClusterId)
        .into_tuple::<(String, i64)>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    Ok(clusters
        .into_iter()
        .map(|cluster| {
            let nodes = counts.get(&cluster.id).copied().unwrap_or(0);
            ClusterRow { cluster, nodes }
        })
        .collect())
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<NodeRow>>(NODE_LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("vm.node.list.title")
            .search(["name"])
            .column(
                Column::new("name", ColumnType::Link)
                    .to(NODE_GET, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new("state", ColumnType::Status)
                    .beside()
                    .map([
                        (node::STATE_UNKNOWN, Tone::Neutral),
                        (node::STATE_ONLINE, Tone::Success),
                        (node::STATE_UNREACHABLE, Tone::Danger),
                    ])
                    .filter_options([
                        node::STATE_UNKNOWN,
                        node::STATE_ONLINE,
                        node::STATE_UNREACHABLE,
                    ]),
            )
            .column(Column::new("takesMachines", ColumnType::Boolean))
            .column(Column::new("memory", ColumnType::Text))
            .column(Column::new("clusterName", ColumnType::Text))
            .column(Column::new("maintenance", ColumnType::Boolean))
            .column(Column::new("seenAt", ColumnType::Datetime).relative())
            .empty("vm.node.empty", None)
            .invalidate_on(["vm.node.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Nodes)
}

pub(crate) fn cluster_list() -> FunctionDef {
    function::<ListQuery, Page<ClusterListRow>>("vm.node.cluster.list")
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("vm.node.cluster.list.title")
            .column(
                Column::new("name", ColumnType::Link)
                    .to(CLUSTER_EDIT, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(Column::new("cpuLevel", ColumnType::Text))
            .column(Column::new("reserveMemory", ColumnType::Text))
            .column(Column::new("nodes", ColumnType::Number))
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen(CLUSTER_EDIT)
                    .default(),
            )
            .row_actions(["edit"])
            .invalidate_on(["vm.node.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Clusters)
}

pub(crate) fn cluster_get() -> FunctionDef {
    function::<Pick, ClusterRow>(CLUSTER_GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let found = cluster::Entity::find_by_id(call.params().id.to_string())
                .one(call.db())
                .await?
                .ok_or_else(not_found)?;
            cluster_row(call.db(), found).await
        })
}

pub(crate) fn cluster_edit() -> FunctionDef {
    function::<ClusterEdit, ClusterRow>(CLUSTER_EDIT)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .ui(Form::new("vm.node.cluster.edit.title")
            .read(CLUSTER_GET)
            .page("main", ["name", "cpuLevel", "reserveMemoryMib"]))
        .handler(|call: Call<ClusterEdit>| async move {
            let params = call.params();
            let name = params.name.trim().to_owned();
            if name.is_empty() {
                return Err(KeelError::validation("keel.schema.required").field("name"));
            }
            let tx = call.tx()?;
            let id = params.id.to_string();
            cluster::Entity::find_by_id(id.clone())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(not_found)?;
            let now = call.require::<dyn Clock>()?.now();
            let row = cluster::ActiveModel {
                id: Set(id),
                name: Set(name.clone()),
                cpu_level: Set(params.cpu_level.as_str().to_owned()),
                reserve_memory_mib: Set(params.reserve_memory_mib),
                updated_at: Set(now),
                ..Default::default()
            }
            .update(tx)
            .await
            .map_err(|error| match error.sql_err() {
                Some(SqlErr::UniqueConstraintViolation(_)) => KeelError::conflict(NAME_TAKEN)
                    .field("name")
                    .param("name", name.as_str()),
                _ => error.into(),
            })?;
            call.emit_about(
                "vm.node.cluster.updated",
                EventSubject {
                    kind: CLUSTER_SUBJECT.to_owned(),
                    id: params.id,
                    account_id: None,
                },
                &json!({ "id": row.id, "name": row.name }),
            )?;
            cluster_row(tx, row).await
        })
}

pub(crate) fn cluster_options() -> FunctionDef {
    function::<OptionsQuery, Choices>("vm.node.cluster.options")
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let limit = query.limit.clamp(1, MAX_OPTIONS);
            let mut select = cluster::Entity::find();
            if !query.search.is_empty() {
                let pattern = format!("%{}%", escape_like(&query.search));
                select = select.filter(
                    Condition::any()
                        .add(Expr::col(cluster::Column::Name).ilike(pattern.as_str()))
                        .add(cluster::Column::Id.eq(query.search.as_str())),
                );
            }
            if let Some(cursor) = &query.cursor {
                select = select.filter(cluster::Column::Id.gt(cursor.as_str()));
            }
            let mut rows = select
                .order_by_asc(cluster::Column::Id)
                .limit(u64::from(limit) + 1)
                .all(call.db())
                .await?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            Ok(Choices {
                data: rows
                    .into_iter()
                    .map(|row| Choice::new(row.id, row.name))
                    .collect(),
                more,
                total: None,
            })
        })
}

async fn cluster_row<C: ConnectionTrait>(db: &C, found: cluster::Model) -> Result<ClusterRow> {
    cluster_rows(db, vec![found])
        .await?
        .pop()
        .ok_or_else(not_found)
}

fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}
