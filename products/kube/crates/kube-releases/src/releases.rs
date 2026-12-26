use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Select,
};
use keel::sdk::system::{PermissionCatalogue, Texts};
use keel_kube_clusters::api::{
    CLUSTER_PARAM, ChartUse, ChartVerdict, Charts, Clusters, NAMESPACES_PARAM, Newest, Showing,
    Snapshot, inside, scoped_cluster, searched, snapshot, snapshots,
};

use crate::{poll, release};

const READ: &str = "kube.release.read";
const ENTITY: &str = "kube.release";
const CHARTS: &str = "kube.chart.list";
const CHART: &str = "kube.chart.get";
const READ_CHARTS: &str = "kube.chart.read";
const NEWEST: &str = "newest";
const OUTDATED: &str = "outdated";
const NEWEST_TEXT: &str = "kube.release.newVersion.newest";
const IN_GIT: &str = "kube.release.in_git";
const NEW_VERSIONS: &str = "kube.release.footer.new_versions";
const DASH: &str = "kube.release.footer.dash";
const BATCH: usize = 500;
const MANAGERS: [&str; 1] = [poll::FLUX];
const NAMESPACE: &str = "namespace";
const MAX_OPTIONS: u32 = 100;
const OF_SYSTEM: &str = "kube-%";
const SYSTEM: &str = "kube.object.system";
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
    new_version: Option<&'static str>,
    new_version_text: Option<String>,
    managed_by: Option<String>,
    revision: i32,
    changed_at: Option<DateTime<Utc>>,
}

struct Listing;

type Verdicts = BTreeMap<ChartUse, ChartVerdict>;

async fn verdicts(
    call: &Call<ListQuery>,
    visible: &Select<release::Entity>,
) -> Result<Option<Verdicts>> {
    let Ok(charts) = call.require::<dyn Charts>() else {
        return Ok(None);
    };
    let principal = call.principal();
    let is_open = call.require::<dyn Components>()?.shown(CHARTS)
        && principal.scope.admits(CHARTS)
        && call
            .require::<dyn PermissionCatalogue>()?
            .holds(principal, READ_CHARTS);
    if !is_open {
        return Ok(None);
    }
    let used: Vec<ChartUse> = visible
        .clone()
        .select_only()
        .column(release::Column::Chart)
        .column(release::Column::ChartVersion)
        .filter(release::Column::Chart.ne(""))
        .distinct()
        .into_tuple::<(String, String)>()
        .all(call.db())
        .await?
        .into_iter()
        .map(|(chart, version)| ChartUse { chart, version })
        .collect();
    let verdicts = charts.verdicts(call.db(), &used).await?;
    Ok(Some(used.into_iter().zip(verdicts).collect()))
}

async fn new_versions(
    call: &Call<ListQuery>,
    spec: &ListSpec,
    visible: &Select<release::Entity>,
    verdicts: &Verdicts,
) -> Result<u64> {
    let outdated: Vec<&ChartUse> = verdicts
        .iter()
        .filter(|(_, verdict)| matches!(verdict.newest, Newest::Newer(_)))
        .map(|(used, _)| used)
        .collect();
    let mut count = 0;
    for batch in outdated.chunks(BATCH) {
        let any = batch.iter().fold(Condition::any(), |any, used| {
            any.add(
                Condition::all()
                    .add(release::Column::Chart.eq(used.chart.as_str()))
                    .add(release::Column::ChartVersion.eq(used.version.as_str())),
            )
        });
        count += fetch_page(visible.clone().filter(any), call, spec)
            .await?
            .total;
    }
    Ok(count)
}

fn new_version(
    newest: &Newest,
    row: &release::Model,
    words: impl Fn(&str, Value) -> String,
) -> Option<(&'static str, String)> {
    match newest {
        Newest::Unknown => None,
        Newest::Installed => Some((NEWEST, words(NEWEST_TEXT, json!({})))),
        Newest::Newer(version) if row.managed_by.as_deref() == Some(poll::FLUX) => {
            Some((OUTDATED, words(IN_GIT, json!({ "version": version }))))
        }
        Newest::Newer(version) => Some((OUTDATED, version.clone())),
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
        let query = call.params();
        let showing = Showing::of_scope(&query.scope)?;
        let cluster = scoped_cluster(&query.scope);
        let mut select = release::Entity::find().filter(readable(call.db()).await?);
        if let Some(cluster) = &cluster {
            select = select.filter(release::Column::ClusterId.eq(cluster.as_str()));
        }
        if let Some(named) = inside(&showing.scope(), release::Column::Namespace) {
            select = select.filter(named);
        }
        let states = STATUSES.map(|(status, _)| status);
        let (select, spec) = searched(select, call, spec, ENTITY, &states, None)?;
        let is_asked = query.filters.iter().any(|filter| filter.key == NAMESPACE);
        let (visible, hidden) = if cluster.is_none() || is_asked || !showing.hides_system() {
            (select, 0)
        } else {
            let ordinary = release::Column::Namespace.not_like(OF_SYSTEM);
            let of_system = release::Column::Namespace.like(OF_SYSTEM);
            let hidden = fetch_page(select.clone().filter(of_system), call, &spec).await?;
            (select.filter(ordinary), hidden.total)
        };
        let page = fetch_page(visible.clone(), call, &spec).await?;
        let verdicts = verdicts(call, &visible).await?;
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
            .map(|row| {
                let used = ChartUse {
                    chart: row.chart.clone(),
                    version: row.chart_version.clone(),
                };
                let verdict = verdicts
                    .as_ref()
                    .and_then(|verdicts| verdicts.get(&used))
                    .cloned()
                    .unwrap_or_default();
                let (new_version, new_version_text) =
                    new_version(&verdict.newest, &row, words).unzip();
                Listed {
                    new_version,
                    new_version_text,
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
                }
            })
            .collect();
        let page = Page::new(data, page.total);
        let mut under = Vec::new();
        if let Some(verdicts) = verdicts.as_ref().filter(|_| page.total > 0) {
            let count = new_versions(call, &spec, &visible, verdicts).await?;
            under.push(words(NEW_VERSIONS, json!({ "count": count })));
            under.push(words(DASH, json!({})));
        }
        let is_narrowed = !query.search.trim().is_empty() || !query.filters.is_empty();
        let is_bare = page.total == 0 && !is_narrowed;
        let row = match &cluster {
            Some(cluster) if is_bare || showing.names().is_some() => {
                snapshot(call.db(), cluster).await?
            }
            _ => None,
        };
        let reading = row.as_ref().and_then(Snapshot::reading);
        let wanted = reading
            .map(|reading| reading.common(showing.scope()))
            .filter(|_| is_bare && hidden == 0);
        let poller = call.require::<poll::Poller>()?;
        let mut notes = poller
            .notes(
                call.db(),
                cluster.as_deref(),
                |_| wanted.clone(),
                texts.as_ref(),
                lang,
            )
            .await?;
        let keeps_table = page.total > 0
            || hidden > 0
            || is_narrowed
            || showing.names().is_some()
            || notes.is_empty();
        let Some(chosen) = cluster else {
            return Ok(footed(page.notes(notes), under));
        };
        if !keeps_table {
            return Ok(page.notice(closed(call, chosen, &notes).await?));
        }
        let trouble = poller.trouble(&chosen);
        let has_read = wanted.is_none_or(|wanted| trouble.has_read(&wanted));
        let is_empty = is_bare && notes.is_empty() && has_read;
        let told = left_out(call, row.as_ref(), &showing, hidden, is_empty)?;
        Ok(if page.total == 0 {
            notes.extend(told);
            page.notes(notes)
        } else {
            under.extend(told);
            footed(page.notes(notes), under)
        })
    }
}

fn footed(page: Page<Listed>, under: Vec<String>) -> Page<Listed> {
    if under.is_empty() {
        page
    } else {
        page.footer(under.join(" "))
    }
}

fn left_out(
    call: &Call<ListQuery>,
    row: Option<&Snapshot>,
    showing: &Showing,
    hidden: u64,
    is_empty: bool,
) -> Result<Option<String>> {
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    if hidden > 0 {
        let told = texts.text(lang, SYSTEM, &json!({ "count": hidden }));
        return Ok(told.or_else(|| Some(SYSTEM.to_owned())));
    }
    Ok(row.and_then(|row| row.told(showing, is_empty, texts.as_ref(), lang)))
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
            .continuous()
            .scope([CLUSTER_PARAM, NAMESPACES_PARAM])
            .search(["name", "chart", "namespace", "status"])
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
                    .filter_remote("kube.release.namespaces")
                    .filter_unless(CLUSTER_PARAM),
            )
            .column(
                Column::new("chart", ColumnType::Text)
                    .to_if(
                        "chartId != null",
                        CHART,
                        [
                            ("id", "$chartId"),
                            (CLUSTER_PARAM, "$clusterId"),
                            (NAMESPACES_PARAM, "$screen.params.namespaces?"),
                        ],
                    )
                    .sortable(),
            )
            .column(Column::new("version", ColumnType::Text))
            .column(
                Column::new("newVersion", ColumnType::Status)
                    .map([(NEWEST, Tone::Success), (OUTDATED, Tone::Warning)])
                    .text_from("newVersionText"),
            )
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
