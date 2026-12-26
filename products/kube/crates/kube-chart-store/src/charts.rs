use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::system::PermissionCatalogue;
use keel_kube_clusters::api::{
    CLUSTER_PARAM, NAMESPACES_PARAM, Newest, Releases, Showing, scoped_cluster, snapshot,
};

use crate::change::CREATE;
use crate::entity::listed;
use crate::page::GET;
use crate::repositories::{CLUSTER_CONTEXT, OPTIONS, READ, Standing, unread};
use crate::verdict::{judged, offers};
use crate::words::Words;

pub(crate) const LIST: &str = "kube.chart.list";
const RELEASES: &str = "kube.release.list";
const READ_RELEASES: &str = "kube.release.read";
const DEPRECATED: &str = "deprecated";
const NEWEST: &str = "newest";
const OUTDATED: &str = "outdated";
const UNKNOWN: &str = "unknown";
const DAY: &str = "%Y-%m-%d %H:%M";
const OPENED: [(&str, &str); 3] = [
    ("id", "$id"),
    (CLUSTER_PARAM, "$screen.params.cluster?"),
    (NAMESPACES_PARAM, "$screen.params.namespaces?"),
];

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeChart",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    name: String,
    state: Option<String>,
    description: Option<String>,
    version: String,
    app_version: Option<String>,
    repository_id: String,
    installed: Option<String>,
    installed_text: Option<String>,
    changed_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Used {
    version: String,
    state: &'static str,
}

#[derive(Default)]
struct Uses {
    of_charts: BTreeMap<String, Vec<Used>>,
    count: usize,
    notes: Vec<String>,
}

pub(crate) fn state_of(newest: &Newest) -> &'static str {
    match newest {
        Newest::Installed => NEWEST,
        Newest::Newer(_) => OUTDATED,
        Newest::Unknown => UNKNOWN,
    }
}

pub(crate) fn readable<P>(call: &Call<P>) -> Result<Option<Arc<dyn Releases>>> {
    let Ok(releases) = call.require::<dyn Releases>() else {
        return Ok(None);
    };
    let principal = call.principal();
    let is_open = call.require::<dyn Components>()?.shown(RELEASES)
        && principal.scope.admits(RELEASES)
        && call
            .require::<dyn PermissionCatalogue>()?
            .holds(principal, READ_RELEASES);
    Ok(is_open.then_some(releases))
}

async fn uses(call: &Call<ListQuery>, showing: &Showing, words: &Words) -> Result<Uses> {
    let Some(releases) = readable(call)? else {
        return Ok(Uses::default());
    };
    let cluster = scoped_cluster(&call.params().scope);
    let cluster = cluster.as_deref();
    let installed = releases.installed(call.db(), cluster, showing).await?;
    let names: BTreeSet<&str> = installed
        .known
        .iter()
        .map(|one| one.chart.as_str())
        .collect();
    let offers = offers(call.db(), names).await?;
    let mut of_charts: BTreeMap<String, Vec<Used>> = BTreeMap::new();
    let mut found = BTreeSet::new();
    for release in &installed.known {
        let judged = judged(&offers, &release.chart, &release.version);
        for offer in judged.offers {
            found.insert(offer.chart.as_str());
            of_charts
                .entry(offer.chart_id.clone())
                .or_default()
                .push(Used {
                    version: release.version.clone(),
                    state: state_of(&judged.newest),
                });
        }
    }
    let chosen = match cluster.filter(|_| showing.names().is_some()) {
        Some(cluster) => snapshot(call.db(), cluster).await?,
        None => None,
    };
    let shown = chosen.and_then(|chosen| words.shown(&chosen, showing));
    let unseen = words
        .unseen(releases.as_ref(), call.db(), cluster, showing, &installed)
        .await?;
    let mut notes: Vec<String> = shown
        .into_iter()
        .chain(unseen)
        .map(|note| format!("{note}."))
        .collect();
    match installed.unread {
        0 => {}
        1 => notes.push(words.say("kube.chart.footer.releases_one", json!({}))),
        count => notes.push(words.say("kube.chart.footer.releases", json!({ "count": count }))),
    }
    Ok(Uses {
        count: found.len(),
        of_charts,
        notes,
    })
}

fn summary(used: &[Used], words: &Words) -> Option<(&'static str, String)> {
    let (first, others) = used.split_first()?;
    let outdated = used.iter().filter(|one| one.state == OUTDATED).count();
    let state = if outdated > 0 {
        OUTDATED
    } else if used.iter().any(|one| one.state == UNKNOWN) {
        UNKNOWN
    } else {
        NEWEST
    };
    let text = match (others.is_empty(), outdated) {
        (true, 0) => first.version.clone(),
        (true, _) => words.say(
            "kube.chart.uses.outdated",
            json!({ "version": first.version }),
        ),
        (false, 0) => words.say("kube.chart.uses.several", json!({ "count": used.len() })),
        (false, _) => words.say(
            "kube.chart.uses.several_outdated",
            json!({ "count": used.len(), "outdated": outdated }),
        ),
    };
    Some((state, text))
}

fn said<'a>(
    call: &Call<ListQuery>,
    standing: impl IntoIterator<Item = &'a Standing>,
    words: &Words,
) -> Vec<String> {
    let mut said = Vec::new();
    for one in standing {
        match (&one.reason, one.read_at) {
            (Some(reason), Some(at)) => said.push(words.say(
                "kube.chart.footer.former",
                json!({
                    "name": one.name,
                    "at": at.with_timezone(&call.tz()).format(DAY).to_string(),
                    "reason": reason,
                }),
            )),
            (Some(reason), None) => said.push(words.say(
                "kube.chart.footer.unread",
                json!({ "name": one.name, "reason": reason }),
            )),
            (None, None) => {
                said.push(words.say("kube.chart.footer.waiting", json!({ "name": one.name })))
            }
            (None, Some(_)) => {}
        }
        if one.is_cut {
            said.push(words.say(
                "kube.chart.repository.footer.cut",
                json!({ "name": one.name }),
            ));
        }
    }
    said
}

fn nothing(
    call: &Call<ListQuery>,
    standing: &[Standing],
    words: &Words,
) -> Result<Option<(Notice, Vec<String>)>> {
    if standing.is_empty() || standing.iter().any(|one| one.charts > 0) {
        return Ok(None);
    }
    if let Some((failed, notice)) = unread(call, standing, words)? {
        let others = standing.iter().filter(|one| one.id != failed.id);
        return Ok(Some((notice, said(call, others, words))));
    }
    let waiting = said(call, standing, words);
    let notice = if waiting.is_empty() {
        Notice::new(words.say("kube.chart.notice.none", json!({})))
    } else {
        Notice::new(words.say("kube.chart.notice.waiting", json!({}))).text(waiting.join(" "))
    };
    Ok(Some((notice.tone(NoticeTone::Info), Vec::new())))
}

struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let showing = Showing::of_scope(&call.params().scope)?;
        let page = fetch_page(listed::Entity::find(), call, spec).await?;
        let words = Words::of(call)?;
        let uses = uses(call, &showing, &words).await?;
        let standing = Standing::all(call.db(), &words).await?;
        let data = page
            .data
            .into_iter()
            .map(|row| {
                let summed = uses
                    .of_charts
                    .get(&row.id)
                    .and_then(|used| summary(used, &words))
                    .map(|(state, text)| (state.to_owned(), text));
                let (installed, installed_text) = summed.unzip();
                Listed {
                    id: row.id,
                    name: row.name,
                    state: row.deprecated.then(|| DEPRECATED.to_owned()),
                    description: row.description,
                    version: row.version,
                    app_version: row.app_version,
                    repository_id: row.repository_id,
                    installed,
                    installed_text,
                    changed_at: row.changed_at,
                }
            })
            .collect();
        let shown = Page::new(data, page.total);
        if page.total == 0 {
            return Ok(match nothing(call, &standing, &words)? {
                Some((notice, notes)) => shown.notice(notice).notes(notes),
                None => shown.notes(said(call, &standing, &words)),
            });
        }
        let mut lines = vec![words.say(
            "kube.chart.footer.installed",
            json!({ "count": uses.count }),
        )];
        lines.extend(uses.notes);
        lines.extend(said(call, &standing, &words));
        lines.push(words.say("kube.chart.footer.safety", json!({})));
        Ok(shown.footer(lines.join(" ")))
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(List::new("kube.chart.list.title")
            .continuous()
            .scope([CLUSTER_PARAM, NAMESPACES_PARAM])
            .search(["name", "description"])
            .column(
                Column::new("name", ColumnType::Link)
                    .to(GET, OPENED)
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new("state", ColumnType::Status)
                    .map([(DEPRECATED, Tone::Warning)])
                    .beside(),
            )
            .column(Column::new("description", ColumnType::Text))
            .column(Column::new("version", ColumnType::Text))
            .column(Column::new("appVersion", ColumnType::Text))
            .column(Column::new("repositoryId", ColumnType::Text).filter_remote(OPTIONS))
            .column(
                Column::new("installed", ColumnType::Status)
                    .map([
                        (NEWEST, Tone::Success),
                        (OUTDATED, Tone::Warning),
                        (UNKNOWN, Tone::Neutral),
                    ])
                    .text_from("installedText"),
            )
            .column(Column::new("changedAt", ColumnType::Datetime).sortable())
            .action(
                Action::new("repository", ActionRole::New)
                    .screen(CREATE)
                    .params([(CLUSTER_PARAM, CLUSTER_CONTEXT)])
                    .icon("plus"),
            )
            .aside(GET, OPENED)
            .empty("kube.chart.empty", Some("repository"))
            .invalidate_on(["kube.chart.*", "kube.release.*", "kube.cluster.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Listing)
}
