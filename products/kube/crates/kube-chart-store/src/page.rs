use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::serde_json;
use keel_kube_clusters::api::{
    Gate, InstalledRelease, NAMESPACES_LONGEST, NamespacesView, Newest, Refusal, Scope, Showing,
};

use crate::change::{ID_MAX, missing};
use crate::charts::{readable, state_of};
use crate::command;
use crate::entity::{chart, repository};
use crate::repositories::READ;
use crate::verdict::{bare, judged, offers};
use crate::words::{RefusalView, Words};

pub(crate) const GET: &str = "kube.chart.get";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeChartPick")]
struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cluster: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = NAMESPACES_LONGEST))]
    namespaces: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeChartPage",
    rename_all = "camelCase"
)]
struct Shown {
    chart: ChartView,
    repository: RepositoryView,
    versions: Vec<VersionView>,
    versions_cut: bool,
    cluster: Option<ClusterView>,
    namespaces: Option<NamespacesView>,
    refusal: Option<RefusalView>,
    installed: Vec<InstalledView>,
    unread: usize,
    everywhere: bool,
    command: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeChartFacts",
    rename_all = "camelCase"
)]
struct ChartView {
    id: String,
    name: String,
    description: Option<String>,
    version: String,
    app_version: Option<String>,
    kube_version: Option<String>,
    home: Option<String>,
    deprecated: bool,
    changed_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeChartRepositoryName",
    rename_all = "camelCase"
)]
struct RepositoryView {
    id: String,
    name: String,
    kind: String,
    needs_login: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeChartVersion",
    rename_all = "camelCase"
)]
struct VersionView {
    version: String,
    app_version: Option<String>,
    created_at: Option<DateTime<Utc>>,
    releases: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeChartCluster")]
pub(crate) struct ClusterView {
    id: String,
    name: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeChartInstalled",
    rename_all = "camelCase"
)]
struct InstalledView {
    title: String,
    release: String,
    namespace: String,
    version: Option<String>,
    state: &'static str,
    newest: Option<String>,
    managed_by: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Kept {
    version: String,
    app_version: Option<String>,
    created_at: Option<DateTime<Utc>>,
}

#[derive(Default)]
struct Place {
    cluster: Option<ClusterView>,
    namespaces: Option<NamespacesView>,
    refusal: Option<Refusal>,
    installed: Vec<InstalledView>,
    unread: usize,
    everywhere: bool,
}

impl ClusterView {
    pub(crate) fn of(gate: &Gate) -> Self {
        Self {
            id: gate.id().to_owned(),
            name: gate.name().to_owned(),
        }
    }
}

impl InstalledView {
    fn of(release: InstalledRelease, newest: Newest) -> Self {
        Self {
            state: state_of(&newest),
            newest: match newest {
                Newest::Newer(version) => Some(version),
                Newest::Installed | Newest::Unknown => None,
            },
            title: release.name.clone(),
            release: release.name,
            namespace: release.namespace,
            version: Some(release.version).filter(|version| !version.is_empty()),
            managed_by: release.managed_by,
        }
    }

    fn is_of(&self, version: &str) -> bool {
        self.version
            .as_deref()
            .is_some_and(|own| bare(own) == bare(version))
    }
}

fn told_apart(mut installed: Vec<InstalledView>) -> Vec<InstalledView> {
    let mut times: BTreeMap<String, usize> = BTreeMap::new();
    for one in &installed {
        *times.entry(one.release.clone()).or_default() += 1;
    }
    for one in &mut installed {
        if times.get(&one.release).is_some_and(|times| *times > 1) {
            one.title = format!("{}/{}", one.namespace, one.release);
        }
    }
    installed
}

async fn place(call: &Call<Pick>, chart: &chart::Model) -> Result<Place> {
    let showing = Showing::of_param(call.params().namespaces.as_deref())?;
    let (Some(cluster), Some(releases)) = (call.params().cluster, readable(call)?) else {
        return Ok(Place::default());
    };
    let Some(gate) = Gate::find(call.db(), cluster).await? else {
        return Ok(Place::default());
    };
    let cluster = Some(ClusterView::of(&gate));
    let namespaces = Some(NamespacesView::of_secrets(&gate, &showing));
    let read = match gate.secrets_shown(&showing) {
        Ok(read) => read,
        Err(refusal) => {
            return Ok(Place {
                cluster,
                namespaces,
                refusal: Some(refusal),
                ..Place::default()
            });
        }
    };
    let offers = offers(call.db(), BTreeSet::from([chart.name.as_str()])).await?;
    let found = releases
        .installed(call.db(), Some(gate.id()), &showing)
        .await?;
    let installed: Vec<InstalledView> = found
        .known
        .into_iter()
        .filter(|release| release.chart == chart.name)
        .filter_map(|release| {
            let judged = judged(&offers, &release.chart, &release.version);
            let is_here = judged.offers.iter().any(|offer| offer.chart_id == chart.id);
            is_here.then(|| InstalledView::of(release, judged.newest))
        })
        .collect();
    Ok(Place {
        cluster,
        namespaces,
        refusal: releases
            .refusal(&gate, &read)
            .filter(|_| installed.is_empty()),
        installed: told_apart(installed),
        unread: found.unread,
        everywhere: read == Scope::All,
    })
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = chart::Entity::find_by_id(call.params().id.as_str())
                .one(call.db())
                .await?
                .ok_or_else(missing)?;
            let repository = repository::Entity::find_by_id(row.repository_id.as_str())
                .one(call.db())
                .await?
                .ok_or_else(missing)?;
            let place = place(&call, &row).await?;
            let words = Words::of(&call)?;
            let kept: Vec<Kept> = serde_json::from_value(row.versions)?;
            let versions = kept
                .into_iter()
                .map(|kept| VersionView {
                    releases: place
                        .installed
                        .iter()
                        .filter(|release| release.is_of(&kept.version))
                        .map(|release| release.title.clone())
                        .collect(),
                    version: kept.version,
                    app_version: kept.app_version,
                    created_at: kept.created_at,
                })
                .collect();
            Ok(Shown {
                command: command::install(&row.name, &repository.url, &row.version),
                chart: ChartView {
                    id: row.id,
                    name: row.name,
                    description: row.description,
                    version: row.version,
                    app_version: row.app_version,
                    kube_version: row.kube_version,
                    home: row.home,
                    deprecated: row.deprecated,
                    changed_at: row.changed_at,
                },
                repository: RepositoryView {
                    needs_login: repository.login.is_some(),
                    id: repository.id,
                    name: repository.name,
                    kind: repository.kind,
                },
                versions,
                versions_cut: row.versions_cut,
                cluster: place.cluster,
                namespaces: place.namespaces,
                refusal: place.refusal.map(|refusal| words.refused(&refusal)),
                installed: place.installed,
                unread: place.unread,
                everywhere: place.everywhere,
            })
        })
}
