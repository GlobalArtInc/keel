use keel::prelude::*;
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::system::Texts;

use crate::api::{CLUSTER_PARAM, scoped_cluster};
use crate::object_place::chosen_cluster;
use crate::workload;
use crate::workload_actions::{RESTART, SCALE};

pub(crate) const LIST: &str = "kube.workload.list";
pub(crate) const DEPLOYMENTS: &str = "kube.deployment.list";
const DEPLOYMENT: &str = "Deployment";
const READ: &str = "kube.workload.read";
const READINESS: &str = "kube.workload.readiness";
const NAMESPACE: &str = "namespace";
const MAX_OPTIONS: u32 = 100;
const STATUSES: [&str; 5] = ["ready", "progress", "failed", "stopped", "unknown"];
const KINDS: [&str; 5] = [DEPLOYMENT, "StatefulSet", "DaemonSet", "Job", "CronJob"];
const MANAGERS: [(&str, &str); 2] = [("flux", "Flux"), ("argo", "Argo CD")];
const MANAGER_HUE: u8 = 1;

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "Workload",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    name: String,
    status: String,
    readiness: Option<String>,
    cluster_id: String,
    namespace: String,
    kind: String,
    image: String,
    manager: Option<String>,
    changed_at: Option<chrono::DateTime<chrono::Utc>>,
}

struct Workloads {
    kind: Option<&'static str>,
}

#[async_trait]
impl ListSource for Workloads {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let mut select = workload::Entity::find();
        if !call
            .params()
            .filters
            .iter()
            .any(|filter| filter.key == NAMESPACE)
        {
            select = select.filter(workload::Column::System.eq(false));
        }
        let scope = &call.params().scope;
        let cluster = match self.kind {
            Some(kind) => {
                select = select.filter(workload::Column::Kind.eq(kind));
                Some(chosen_cluster(scope)?)
            }
            None => scoped_cluster(scope),
        };
        if let Some(cluster) = cluster {
            select = select.filter(workload::Column::ClusterId.eq(cluster));
        }
        let page = fetch_page(select, call, spec).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let data = page
            .data
            .into_iter()
            .map(|row| Listed {
                readiness: matches!(row.status.as_str(), "ready" | "progress" | "failed").then(
                    || {
                        texts
                            .text(
                                lang,
                                READINESS,
                                &json!({ "ready": row.ready, "wanted": row.wanted }),
                            )
                            .unwrap_or_else(|| READINESS.to_owned())
                    },
                ),
                image: shortened(&row.image),
                manager: row.manager.map(|manager| {
                    MANAGERS
                        .iter()
                        .find(|(value, _)| *value == manager)
                        .map_or(manager, |(_, name)| (*name).to_owned())
                }),
                id: row.id,
                name: row.name,
                status: row.status,
                cluster_id: row.cluster_id,
                namespace: row.namespace,
                kind: row.kind,
                changed_at: row.changed_at,
            })
            .collect();
        Ok(Page {
            data,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
            notice: page.notice,
        })
    }
}

fn shortened(image: &str) -> String {
    match image.split_once('/') {
        Some((host, rest)) if host == "localhost" || host.contains(['.', ':']) => {
            format!("…/{rest}")
        }
        _ => image.to_owned(),
    }
}

pub(crate) fn list() -> FunctionDef {
    listed(
        LIST,
        "kube.workload.list.title",
        "kube.workload.empty",
        None,
    )
}

pub(crate) fn deployments() -> FunctionDef {
    listed(
        DEPLOYMENTS,
        "kube.deployment.list.title",
        "kube.deployment.empty",
        Some(DEPLOYMENT),
    )
}

fn listed(name: &'static str, title: &str, empty: &str, kind: Option<&'static str>) -> FunctionDef {
    let mut screen = List::new(title)
        .scope([CLUSTER_PARAM])
        .search(["name", "namespace", "image"])
        .column(
            Column::new("name", ColumnType::Link)
                .to("kube.workload.get", [("id", "$id")])
                .sortable()
                .primary(),
        )
        .column(
            Column::new("status", ColumnType::Status)
                .sortable()
                .filter_options(STATUSES)
                .map([
                    ("ready", Tone::Success),
                    ("progress", Tone::Warning),
                    ("failed", Tone::Danger),
                    ("stopped", Tone::Neutral),
                    ("unknown", Tone::Neutral),
                ])
                .text_from("readiness")
                .beside(),
        );
    if kind.is_none() {
        screen = screen.column(
            Column::new("clusterId", ColumnType::Text).filter_remote("kube.cluster.options"),
        );
    }
    screen = screen.column(
        Column::new(NAMESPACE, ColumnType::Text)
            .sortable()
            .filter_remote("kube.workload.namespaces"),
    );
    if kind.is_none() {
        screen = screen.column(
            Column::new("kind", ColumnType::Text)
                .sortable()
                .filter_options(KINDS),
        );
    }
    function::<ListQuery, Page<Listed>>(name)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(screen
            .column(Column::new("image", ColumnType::Text))
            .column(
                Column::new("manager", ColumnType::Tag)
                    .hues(MANAGERS.map(|(_, name)| (name, MANAGER_HUE)))
                    .filter_options(MANAGERS.map(|(value, _)| value)),
            )
            .column(Column::new("changedAt", ColumnType::Datetime).sortable())
            .action(
                Action::new("restart", ActionRole::Button)
                    .function(RESTART)
                    .params([("id", "$id")])
                    .icon("rotate-cw")
                    .confirm_with(ConfirmDetails {
                        items: Some("name".to_owned()),
                        ..ConfirmDetails::default()
                    })
                    .hidden_if("kind in ['Job', 'CronJob']")
                    .row_only(),
            )
            .action(
                Action::new("scale", ActionRole::Button)
                    .screen(SCALE)
                    .params([("id", "$id")])
                    .icon("sliders-horizontal")
                    .hidden_if("kind in ['DaemonSet', 'Job', 'CronJob']")
                    .row_only(),
            )
            .row_actions(["restart", "scale"])
            .empty(empty, None)
            .invalidate_on(["kube.workload.*", "kube.cluster.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Workloads { kind })
}

pub(crate) fn namespaces() -> FunctionDef {
    function::<OptionsQuery, Choices>("kube.workload.namespaces")
        .kind(Kind::Options)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let mut select = workload::Entity::find()
                .select_only()
                .column(workload::Column::Namespace)
                .distinct();
            if let Some(cluster) = scoped_cluster(&query.scope) {
                select = select.filter(workload::Column::ClusterId.eq(cluster));
            }
            let limit = if query.values.is_empty() {
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select = select
                        .filter(Expr::col(workload::Column::Namespace).ilike(pattern.as_str()));
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(workload::Column::Namespace.gt(cursor.as_str()));
                }
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                select = select.filter(
                    workload::Column::Namespace.is_in(query.values.iter().map(String::as_str)),
                );
                MAX_OPTIONS
            };
            let mut names: Vec<String> = select
                .order_by_asc(workload::Column::Namespace)
                .limit(u64::from(limit) + 1)
                .into_tuple()
                .all(call.db())
                .await?;
            let more = names.len() > limit as usize;
            names.truncate(limit as usize);
            Ok(Choices {
                data: names
                    .into_iter()
                    .map(|name| Choice::new(name.clone(), name))
                    .collect(),
                more,
                total: None,
            })
        })
}
