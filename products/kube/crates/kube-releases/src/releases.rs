use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};
use keel::sdk::system::{PermissionCatalogue, Texts};
use keel_kube_clusters::api::{
    CLUSTER_PARAM, ChartUse, ChartVerdict, Charts, Clusters, Newest, inside, scoped_cluster,
    snapshots,
};

use crate::{poll, release};

const READ: &str = "kube.release.read";
const CHARTS: &str = "kube.chart.list";
const CHART: &str = "kube.chart.get";
const READ_CHARTS: &str = "kube.chart.read";
const NEWEST: &str = "kube.release.newest";
const IN_GIT: &str = "kube.release.in_git";
const NAMESPACE: &str = "namespace";
const MAX_OPTIONS: u32 = 100;
const MANAGERS: [&str; 1] = [poll::FLUX];
const CLUSTER_EDIT: &str = "kube.cluster.edit";
const CLUSTER_OVERVIEW: &str = "kube.cluster.overview";
const CLOSED: &str = "kube.release.notice.title";
const EDIT: &str = "kube.release.notice.edit";
const OPEN: &str = "kube.release.notice.open";
pub(crate) const STATUSES: [(&str, Tone); 9] = [
    ("deployed", Tone::Success),
    ("failed", Tone::Danger),
    ("pending-install", Tone::Warning),
    ("pending-upgrade", Tone::Warning),
    ("pending-rollback", Tone::Warning),
    ("uninstalling", Tone::Warning),
    ("uninstalled", Tone::Neutral),
    ("superseded", Tone::Neutral),
    ("unknown", Tone::Neutral),
];

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "Release",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    cluster_id: String,
    namespace: String,
    name: String,
    status: String,
    chart: String,
    chart_id: Option<String>,
    version: String,
    app_version: Option<String>,
    new_version: Option<String>,
    managed_by: Option<String>,
    revision: i32,
    changed_at: Option<DateTime<Utc>>,
}

struct Listing;

async fn verdicts(call: &Call<ListQuery>, rows: &[release::Model]) -> Result<Vec<ChartVerdict>> {
    let unknown = || rows.iter().map(|_| ChartVerdict::default()).collect();
    let Ok(charts) = call.require::<dyn Charts>() else {
        return Ok(unknown());
    };
    let is_open = call.require::<dyn Components>()?.shown(CHARTS)
        && call
            .require::<dyn PermissionCatalogue>()?
            .holds(call.principal(), READ_CHARTS);
    if !is_open {
        return Ok(unknown());
    }
    let used: Vec<ChartUse> = rows
        .iter()
        .map(|row| ChartUse {
            chart: row.chart.clone(),
            version: row.chart_version.clone(),
        })
        .collect();
    charts.verdicts(call.db(), &used).await
}

fn new_version(
    newest: Newest,
    row: &release::Model,
    words: impl Fn(&str, Value) -> String,
) -> Option<String> {
    match newest {
        Newest::Unknown => None,
        Newest::Installed => Some(words(NEWEST, json!({}))),
        Newest::Newer(version) if row.managed_by.as_deref() == Some(poll::FLUX) => {
            Some(words(IN_GIT, json!({ "version": version })))
        }
        Newest::Newer(version) => Some(version),
    }
}

pub(crate) async fn readable(db: &Db) -> Result<Condition> {
    let mut readable = Condition::all();
    for (cluster, snapshot) in snapshots(db).await? {
        let elsewhere = release::Column::ClusterId.ne(cluster);
        readable = match snapshot.reading() {
            None => readable.add(elsewhere),
            Some(scope) => match inside(&scope, release::Column::Namespace) {
                None => readable,
                Some(inside) => readable.add(Condition::any().add(elsewhere).add(inside)),
            },
        };
    }
    Ok(readable)
}

#[async_trait]
impl ListSource for Listing {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let mut select = release::Entity::find().filter(readable(call.db()).await?);
        if let Some(cluster) = scoped_cluster(&call.params().scope) {
            select = select.filter(release::Column::ClusterId.eq(cluster));
        }
        let page = fetch_page(select, call, spec).await?;
        let verdicts = verdicts(call, &page.data).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let words = |key: &str, params: Value| {
            texts
                .text(lang, key, &params)
                .unwrap_or_else(|| key.to_owned())
        };
        let data = page
            .data
            .into_iter()
            .zip(verdicts)
            .map(|(row, verdict)| Listed {
                new_version: new_version(verdict.newest, &row, words),
                chart_id: verdict.chart_id,
                id: row.id,
                cluster_id: row.cluster_id,
                namespace: row.namespace,
                name: row.name,
                status: row.status,
                chart: row.chart,
                version: row.chart_version,
                app_version: row.app_version,
                managed_by: row.managed_by,
                revision: row.revision,
                changed_at: row.changed_at,
            })
            .collect();
        let page = Page::new(data, page.total);
        let notes = poll::notes(call).await?;
        let query = call.params();
        let is_narrowed = !query.search.trim().is_empty() || !query.filters.is_empty();
        let keeps_table = page.total > 0 || is_narrowed || notes.is_empty();
        match scoped_cluster(&query.scope).filter(|_| !keeps_table) {
            Some(chosen) => Ok(page.notice(closed(call, chosen, &notes).await?)),
            None => Ok(page.notes(notes)),
        }
    }
}

async fn closed(call: &Call<ListQuery>, chosen: String, notes: &[String]) -> Result<Notice> {
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    let said = |key: &str| {
        texts
            .text(lang, key, &json!({}))
            .unwrap_or_else(|| key.to_owned())
    };
    let notice = Notice::new(said(CLOSED)).text(notes.join(". "));
    let clusters = call.require::<dyn Clusters>()?;
    let connected = clusters.connected(call.db()).await?;
    let is_off = connected
        .iter()
        .any(|cluster| cluster.id == chosen && cluster.secrets.is_none());
    let (label, screen, param) = if is_off {
        (EDIT, CLUSTER_EDIT, "id")
    } else {
        (OPEN, CLUSTER_OVERVIEW, CLUSTER_PARAM)
    };
    Ok(notice.open(said(label), screen, [(param.to_owned(), json!(chosen))]))
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>("kube.release.list")
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(List::new("kube.release.list.title")
            .scope([CLUSTER_PARAM])
            .search(["name", "chart", "namespace"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(
                Column::new("status", ColumnType::Status)
                    .sortable()
                    .filter_options(STATUSES.map(|(status, _)| status))
                    .map(STATUSES)
                    .beside(),
            )
            .column(
                Column::new("clusterId", ColumnType::Text).filter_remote("kube.cluster.options"),
            )
            .column(
                Column::new(NAMESPACE, ColumnType::Text)
                    .sortable()
                    .filter_remote("kube.release.namespaces"),
            )
            .column(
                Column::new("chart", ColumnType::Text)
                    .to_if(
                        "chartId != null",
                        CHART,
                        [("id", "$chartId"), (CLUSTER_PARAM, "$clusterId")],
                    )
                    .sortable(),
            )
            .column(Column::new("version", ColumnType::Text))
            .column(Column::new("newVersion", ColumnType::Text))
            .column(
                Column::new("managedBy", ColumnType::Status)
                    .map(MANAGERS.map(|manager| (manager, Tone::Neutral)))
                    .filter_options(MANAGERS),
            )
            .column(Column::new("revision", ColumnType::Number).sortable())
            .column(Column::new("changedAt", ColumnType::Datetime).sortable())
            .empty("kube.release.empty", None)
            .invalidate_on(["kube.release.*", "kube.cluster.*", "kube.chart.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Listing)
}

pub(crate) fn namespaces() -> FunctionDef {
    function::<OptionsQuery, Choices>("kube.release.namespaces")
        .kind(Kind::Options)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let mut select = release::Entity::find()
                .select_only()
                .column(release::Column::Namespace)
                .filter(readable(call.db()).await?)
                .distinct();
            if let Some(cluster) = scoped_cluster(&query.scope) {
                select = select.filter(release::Column::ClusterId.eq(cluster));
            }
            let limit = if query.values.is_empty() {
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select = select
                        .filter(Expr::col(release::Column::Namespace).ilike(pattern.as_str()));
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(release::Column::Namespace.gt(cursor.as_str()));
                }
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                select = select.filter(
                    release::Column::Namespace.is_in(query.values.iter().map(String::as_str)),
                );
                MAX_OPTIONS
            };
            let mut names: Vec<String> = select
                .order_by_asc(release::Column::Namespace)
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
