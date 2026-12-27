use keel::prelude::*;
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::sea_query::{Alias, Expr, Func, SimpleExpr};
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};
use keel::sdk::system::Texts;
use keel_kube_client::catalog;

use crate::api::{CLUSTER_PARAM, NAMESPACES_PARAM, scoped_cluster};
use crate::object_create::button;
use crate::object_list::{ANYWHERE, SYSTEM};
use crate::object_place::{Refusal, chosen_cluster};
use crate::search::{folded, searched};
use crate::showing::Showing;
use crate::snapshot::Snapshot;
use crate::workload_actions::{RESTART, SCALE};
use crate::workload_page::GET;
use crate::{cluster, snapshot, workload};

pub(crate) const LIST: &str = "kube.workload.list";
const READ: &str = "kube.workload.read";
const OPENED: [(&str, &str); 1] = [("id", "$id")];
const READINESS: &str = "kube.workload.readiness";
const STALE: &str = "kube.workload.stale";
const ERROR_INTERNAL: &str = "keel.error.internal";
const NAMESPACE: &str = "namespace";
const MAX_OPTIONS: u32 = 100;
const DEPLOYMENT: &str = "Deployment";
const STATEFUL_SET: &str = "StatefulSet";
const DAEMON_SET: &str = "DaemonSet";
const JOB: &str = "Job";
const CRON_JOB: &str = "CronJob";
const COUNTED: [&str; 3] = ["ready", "progress", "failed"];
const READY_MARK: &str = "\u{1}";
const WANTED_MARK: &str = "\u{2}";
const STATUSES: [&str; 5] = ["ready", "progress", "failed", "stopped", "unknown"];
const KINDS: [&str; 5] = [DEPLOYMENT, STATEFUL_SET, DAEMON_SET, JOB, CRON_JOB];
const MANAGERS: [(&str, &str); 2] = [("flux", "Flux"), ("argo", "Argo CD")];
const MANAGER_HUE: u8 = 1;

pub(crate) struct StoredSection {
    pub function: &'static str,
    pub path: &'static str,
    pub order: i32,
    pub kind: &'static str,
}

pub(crate) static STORED: &[StoredSection] = &[
    StoredSection {
        function: "kube.deployment.list",
        path: "kube/resources/workloads/deployments",
        order: 30,
        kind: DEPLOYMENT,
    },
    StoredSection {
        function: "kube.daemon_set.list",
        path: "kube/resources/workloads/daemon-sets",
        order: 40,
        kind: DAEMON_SET,
    },
    StoredSection {
        function: "kube.stateful_set.list",
        path: "kube/resources/workloads/stateful-sets",
        order: 50,
        kind: STATEFUL_SET,
    },
    StoredSection {
        function: "kube.job.list",
        path: "kube/resources/workloads/jobs",
        order: 80,
        kind: JOB,
    },
    StoredSection {
        function: "kube.cron_job.list",
        path: "kube/resources/workloads/cron-jobs",
        order: 90,
        kind: CRON_JOB,
    },
];

impl StoredSection {
    pub(crate) fn entity(&self) -> &'static str {
        self.function.strip_suffix(".list").unwrap_or(self.function)
    }
}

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
    entity: &'static str,
    kind: Option<&'static str>,
}

async fn clusters(db: &Db, chosen: Option<&str>) -> Result<Vec<cluster::Model>> {
    let mut clusters = cluster::Entity::find();
    if let Some(chosen) = chosen {
        clusters = clusters.filter(cluster::Column::Id.eq(chosen));
    }
    Ok(clusters.all(db).await?)
}

fn readable(clusters: &[cluster::Model]) -> Condition {
    let mut readable = Condition::all();
    for row in clusters {
        if let Some(inside) = snapshot::read_in(row, workload::Column::Namespace) {
            let elsewhere = workload::Column::ClusterId.ne(row.id.as_str());
            readable = readable.add(Condition::any().add(elsewhere).add(inside));
        }
    }
    readable
}

#[async_trait]
impl ListSource for Workloads {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let mut select = workload::Entity::find();
        let scope = &call.params().scope;
        let showing = Showing::of_scope(scope)?;
        let cluster = match self.kind {
            Some(kind) => {
                select = select.filter(workload::Column::Kind.eq(kind));
                Some(chosen_cluster(scope)?)
            }
            None => scoped_cluster(scope),
        };
        let rows = clusters(call.db(), cluster.as_deref()).await?;
        select = select.filter(readable(&rows));
        let chosen = cluster
            .as_ref()
            .and_then(|_| rows.into_iter().next())
            .map(Snapshot::of);
        if let Some(cluster) = &cluster {
            select = select.filter(workload::Column::ClusterId.eq(cluster.as_str()));
        }
        if let Some(named) = snapshot::inside(&showing.scope(), workload::Column::Namespace) {
            select = select.filter(named);
        }
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let shown = shown(texts.as_ref(), lang);
        let (select, spec) = searched(select, call, spec, self.entity, &STATUSES, Some(shown))?;
        let spec = &spec;
        let filters = &call.params().filters;
        let is_asked = filters.iter().any(|filter| filter.key == NAMESPACE);
        let (page, hidden) = if is_asked || !showing.hides_system() {
            (fetch_page(select, call, spec).await?, 0)
        } else {
            let of_system = |is_system: bool| {
                let select = select.clone();
                select.filter(workload::Column::System.eq(is_system))
            };
            let page = fetch_page(of_system(false), call, spec).await?;
            let hidden = count_rows(of_system(true), call, spec).await?;
            (page, hidden)
        };
        let data = page
            .data
            .into_iter()
            .map(|row| Listed {
                readiness: COUNTED.contains(&row.status.as_str()).then(|| {
                    let counts = json!({ "ready": row.ready, "wanted": row.wanted });
                    readiness(texts.as_ref(), lang, &counts)
                }),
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
        let shown = Page {
            data,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        };
        let is_plain = call.params().search.trim().is_empty() && filters.is_empty();
        let is_empty = shown.total == 0 && is_plain;
        let silence = chosen.as_ref().and_then(Snapshot::silence);
        if let (Some(refusal), Some(cluster)) = (&silence, &cluster)
            && is_empty
            && hidden == 0
        {
            let cluster = cluster
                .parse::<Id>()
                .map_err(|_| KeelError::internal(ERROR_INTERNAL))?;
            return Ok(shown.notice(refusal.notice(cluster, texts.as_ref(), lang)));
        }
        let told = if hidden > 0 {
            texts
                .text(lang, SYSTEM, &json!({ "count": hidden }))
                .or_else(|| Some(SYSTEM.to_owned()))
        } else {
            chosen
                .as_ref()
                .filter(|_| showing.names().is_some())
                .and_then(|row| row.told_of_workloads(&showing, is_empty, texts.as_ref(), lang))
        };
        let said: Vec<String> = silence
            .and_then(|refusal| stale(&refusal, texts.as_ref(), lang))
            .into_iter()
            .chain(told)
            .collect();
        Ok(if said.is_empty() {
            shown
        } else if shown.total == 0 {
            shown.notes(said)
        } else {
            shown.footer(said.join(". "))
        })
    }
}

fn stale(refusal: &Refusal, texts: &dyn Texts, lang: &str) -> Option<String> {
    let Refusal::Silent(reason) = refusal else {
        return None;
    };
    let said = |key: &str, params: &Value| {
        texts
            .text(lang, key, params)
            .unwrap_or_else(|| key.to_owned())
    };
    let reason = said(reason, &json!({}));
    Some(said(STALE, &json!({ "reason": reason })))
}

fn readiness(texts: &dyn Texts, lang: &str, counts: &Value) -> String {
    texts
        .text(lang, READINESS, counts)
        .unwrap_or_else(|| READINESS.to_owned())
}

fn shown(texts: &dyn Texts, lang: &str) -> SimpleExpr {
    let marks = json!({ "ready": READY_MARK, "wanted": WANTED_MARK });
    let told = folded(&readiness(texts, lang, &marks));
    let filled = |text: SimpleExpr, mark: &str, column: workload::Column| {
        let count = Expr::col(column.as_column_ref()).cast_as(Alias::new("text"));
        let call = Func::cust(Alias::new("replace"));
        SimpleExpr::from(call.arg(text).arg(Expr::val(mark)).arg(count))
    };
    let text = filled(Expr::val(told).into(), READY_MARK, workload::Column::Ready);
    let text = filled(text, WANTED_MARK, workload::Column::Wanted);
    Expr::case(workload::Column::Status.is_in(COUNTED), text).into()
}

fn shortened(image: &str) -> String {
    let (name, digest) = image
        .split_once('@')
        .map_or((image, None), |(name, digest)| (name, Some(digest)));
    let name = match name.split_once('/') {
        Some((host, rest)) if host == "localhost" || host.contains(['.', ':']) => {
            format!("…/{rest}")
        }
        _ => name.to_owned(),
    };
    match digest {
        Some(digest) => format!("{name}@{}", short_digest(digest)),
        None => name,
    }
}

fn short_digest(digest: &str) -> String {
    match digest.split_once(':') {
        Some((algorithm, hex))
            if hex.len() > 12 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
        {
            format!("{algorithm}:{}", hex.get(..12).unwrap_or(hex))
        }
        _ => digest.to_owned(),
    }
}

pub(crate) fn list() -> FunctionDef {
    listed(LIST, "kube.workload", None)
}

pub(crate) fn of_kind(stored: &StoredSection) -> FunctionDef {
    listed(stored.function, stored.entity(), Some(stored.kind))
}

fn listed(name: &'static str, entity: &'static str, kind: Option<&'static str>) -> FunctionDef {
    let restarts = !matches!(kind, Some(JOB | CRON_JOB));
    let scales = restarts && kind != Some(DAEMON_SET);
    let mixed = kind.is_none().then_some("kind");
    let mut screen = List::new(&format!("{name}.title"))
        .continuous()
        .scope([CLUSTER_PARAM, NAMESPACES_PARAM])
        .search(
            ["name", "namespace", "image", "status"]
                .into_iter()
                .chain(mixed),
        )
        .column(
            Column::new("name", ColumnType::Link)
                .to(GET, OPENED)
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
            .filter_remote("kube.workload.namespaces")
            .filter_unless(CLUSTER_PARAM)
            .pinned(ANYWHERE),
    );
    if kind.is_none() {
        screen = screen.column(
            Column::new("kind", ColumnType::Text)
                .sortable()
                .filter_options(KINDS),
        );
    }
    screen = screen
        .column(Column::new("image", ColumnType::Text))
        .column(
            Column::new("manager", ColumnType::Tag)
                .hues(MANAGERS.map(|(_, name)| (name, MANAGER_HUE)))
                .filter_options(MANAGERS.map(|(value, _)| value)),
        )
        .column(Column::new("changedAt", ColumnType::Datetime).sortable());
    let mut offered = Vec::new();
    if restarts {
        offered.push("restart");
        screen = screen.action(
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
        );
    }
    if scales {
        offered.push("scale");
        screen = screen.action(
            Action::new("scale", ActionRole::Button)
                .screen(SCALE)
                .params([("id", "$id")])
                .icon("sliders-horizontal")
                .hidden_if("kind in ['DaemonSet', 'Job', 'CronJob']")
                .row_only(),
        );
    }
    let own = catalog::KINDS.iter().find(|entry| Some(entry.kind) == kind);
    screen = screen.action(button(own.map(|entry| entry.id)));
    function::<ListQuery, Page<Listed>>(name)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(screen
            .row_actions(offered)
            .aside(GET, OPENED)
            .empty(&format!("{entity}.empty"), None)
            .invalidate_on(["kube.workload.*", "kube.cluster.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Workloads { entity, kind })
}

pub(crate) fn namespaces() -> FunctionDef {
    function::<OptionsQuery, Choices>("kube.workload.namespaces")
        .kind(Kind::Options)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let cluster = scoped_cluster(&query.scope);
            let rows = clusters(call.db(), cluster.as_deref()).await?;
            let mut select = workload::Entity::find()
                .select_only()
                .column(workload::Column::Namespace)
                .filter(readable(&rows))
                .distinct();
            if let Some(cluster) = cluster {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_keeps_its_registry_rule_and_its_digest_is_cut_to_twelve_hex_digits() {
        const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        for (image, expected) in [
            (
                format!("registry.example.com/shop/checkout:1.4.2@sha256:{HEX}"),
                "…/shop/checkout:1.4.2@sha256:0123456789ab",
            ),
            (format!("app@sha256:{HEX}"), "app@sha256:0123456789ab"),
            (
                format!("registry.example.com/shop/checkout@sha256:{HEX}"),
                "…/shop/checkout@sha256:0123456789ab",
            ),
            (
                "registry.example.com/shop/checkout:1.4.2".to_owned(),
                "…/shop/checkout:1.4.2",
            ),
            (
                format!("localhost/app@sha256:{HEX}"),
                "…/app@sha256:0123456789ab",
            ),
            ("app@sha256:abc".to_owned(), "app@sha256:abc"),
            ("app@broken".to_owned(), "app@broken"),
            (
                "app@sha256:0123456789ab€".to_owned(),
                "app@sha256:0123456789ab€",
            ),
        ] {
            assert_eq!(shortened(&image), expected, "{image}");
        }
    }
}
