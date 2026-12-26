use keel::prelude::*;
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::system::Texts;

use crate::cluster;
use crate::connect::{ACCESS, CREATE, DELETE};
use crate::edit::EDIT;
use crate::recheck::RECHECK;

const READ: &str = "kube.cluster.read";
const NODES: &str = "kube.cluster.nodes";
const MAX_OPTIONS: u32 = 100;
const STATES: [&str; 5] = ["new", "connected", "silent", "refused", "error"];

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "Cluster",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    name: String,
    state: String,
    server: String,
    version: Option<String>,
    nodes: Option<String>,
    cpu: Option<String>,
    memory: Option<String>,
}

struct Clusters;

#[async_trait]
impl ListSource for Clusters {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(cluster::Entity::find(), call, spec).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let data = page
            .data
            .into_iter()
            .map(|row| Listed {
                nodes: row.nodes.map(|total| match row.nodes_ready {
                    Some(ready) => texts
                        .text(lang, NODES, &json!({ "ready": ready, "total": total }))
                        .unwrap_or_else(|| NODES.to_owned()),
                    None => total.to_string(),
                }),
                cpu: share(row.cpu_used.map(f64::from), row.cpu_total.map(f64::from)),
                memory: share(
                    row.memory_used.map(|bytes| bytes as f64),
                    row.memory_total.map(|bytes| bytes as f64),
                ),
                id: row.id,
                name: row.name,
                state: row.state,
                server: row.server,
                version: row.version,
            })
            .collect();
        Ok(Page {
            data,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
        })
    }
}

fn share(used: Option<f64>, total: Option<f64>) -> Option<String> {
    let (used, total) = (used?, total?);
    (total > 0.0).then(|| format!("{:.0} %", used / total * 100.0))
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>("kube.cluster.list")
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(List::new("kube.cluster.list.title")
            .search(["name", "server"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(
                Column::new("state", ColumnType::Status)
                    .sortable()
                    .filter_options(STATES)
                    .map([
                        ("new", Tone::Neutral),
                        ("connected", Tone::Success),
                        ("silent", Tone::Warning),
                        ("refused", Tone::Danger),
                        ("error", Tone::Danger),
                    ])
                    .beside(),
            )
            .column(Column::new("server", ColumnType::Text).sortable())
            .column(Column::new("version", ColumnType::Text).sortable())
            .column(Column::new("nodes", ColumnType::Text).sortable())
            .column(Column::new("cpu", ColumnType::Text))
            .column(Column::new("memory", ColumnType::Text))
            .action(
                Action::new("connect", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(
                Action::new("open", ActionRole::Child)
                    .screen(EDIT)
                    .params([("id", "$id")])
                    .icon("folder-open")
                    .default()
                    .row_only(),
            )
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen(EDIT)
                    .params([("id", "$id")])
                    .icon("pencil")
                    .row_only(),
            )
            .action(
                Action::new("access", ActionRole::Child)
                    .screen(ACCESS)
                    .params([("id", "$id")])
                    .icon("shield")
                    .row_only(),
            )
            .action(
                Action::new("recheck", ActionRole::Button)
                    .function(RECHECK)
                    .params([("id", "$id")])
                    .icon("refresh-cw")
                    .row_only(),
            )
            .action(
                Action::new("disconnect", ActionRole::Button)
                    .function(DELETE)
                    .params([("id", "$id")])
                    .icon("unlink")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        input: Some(ConfirmInput::Name),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["open", "edit", "access", "recheck", "disconnect"])
            .empty("kube.cluster.empty", Some("connect"))
            .invalidate_on(["kube.cluster.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Clusters)
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>("kube.cluster.options")
        .kind(Kind::Options)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let mut select = cluster::Entity::find();
            let limit = if query.values.is_empty() {
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select =
                        select.filter(Expr::col(cluster::Column::Name).ilike(pattern.as_str()));
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(cluster::Column::Id.gt(cursor.as_str()));
                }
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                select = select
                    .filter(cluster::Column::Id.is_in(query.values.iter().map(String::as_str)));
                MAX_OPTIONS
            };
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
            })
        })
}
