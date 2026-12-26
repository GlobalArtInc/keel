use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, QuerySelect};
use keel::sdk::system::PermissionCatalogue;
use keel_kube_clusters::api::{Gate, HelmSource, HelmSources};
use keel_registry::Host;

use crate::address::{Address, REGISTRY, RepositoryKind};
use crate::change::MANAGE;
use crate::entity::repository;
use crate::page::ClusterView;
use crate::words::{RefusalView, Words};

const FLUX: &str = "kube.chart.flux";
const SOURCES: &str = "kube.flux_source.list";
const READ_SOURCES: &str = "kube.object.read";
const SITES: [&str; 2] = ["https://", "http://"];

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeChartFluxPick")]
struct Pick {
    cluster: Id,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeChartFlux")]
struct Shown {
    cluster: ClusterView,
    refusal: Option<RefusalView>,
    items: Vec<SourceView>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeChartFluxSource")]
struct SourceView {
    name: String,
    namespace: String,
    kind: RepositoryKind,
    url: String,
    added: bool,
}

impl SourceView {
    fn of(source: HelmSource, known: &[String]) -> Option<Self> {
        let kind = kind_of(&source.address)?;
        Some(Self {
            added: is_added(&source.address, known),
            name: source.name,
            namespace: source.namespace,
            url: source.address,
            kind,
        })
    }
}

fn kind_of(address: &str) -> Option<RepositoryKind> {
    if address.starts_with(REGISTRY) {
        Some(RepositoryKind::Oci)
    } else {
        let is_site = SITES.iter().any(|scheme| address.starts_with(scheme));
        is_site.then_some(RepositoryKind::Index)
    }
}

fn is_added(address: &str, known: &[String]) -> bool {
    let own = Address::parse(address).ok().map(|own| own.to_string());
    let above = above(address);
    known.iter().any(|known| {
        own.as_ref() == Some(known)
            || above
                .as_ref()
                .is_some_and(|above| known.starts_with(above.as_str()))
    })
}

fn above(address: &str) -> Option<String> {
    let place = address.strip_prefix(REGISTRY)?.trim_end_matches('/');
    let (host, path) = place.split_once('/').unwrap_or((place, ""));
    let host = Host::parse(&host.to_ascii_lowercase()).ok()?;
    Some(if path.is_empty() {
        format!("{REGISTRY}{host}/")
    } else {
        format!("{REGISTRY}{host}/{path}/")
    })
}

fn refuse_unseen(call: &Call<Pick>) -> Result<()> {
    let principal = call.principal();
    if !principal.scope.admits(SOURCES) {
        return Err(KeelError::forbidden("keel.error.token_scope").param("function", SOURCES));
    }
    let catalogue = call.require::<dyn PermissionCatalogue>()?;
    if !catalogue.holds(principal, READ_SOURCES) {
        return Err(KeelError::forbidden("keel.error.permission").param("permission", READ_SOURCES));
    }
    Ok(())
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Shown>(FLUX)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .key("cluster")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            refuse_unseen(&call)?;
            let gate = Gate::read(call.db(), call.params().cluster).await?;
            let sources = call.require::<dyn HelmSources>()?;
            let (refusal, sources) = match sources.used_by_flux(call.db(), &gate).await? {
                Ok(sources) => (None, sources),
                Err(refusal) => (Some(Words::of(&call)?.refused(&refusal)), Vec::new()),
            };
            let known: Vec<String> = repository::Entity::find()
                .select_only()
                .column(repository::Column::Url)
                .into_tuple()
                .all(call.db())
                .await?;
            let mut items: Vec<SourceView> = sources
                .into_iter()
                .filter_map(|source| SourceView::of(source, &known))
                .collect();
            items.sort_by(|one, other| {
                (&one.name, &one.namespace, &one.url).cmp(&(
                    &other.name,
                    &other.namespace,
                    &other.url,
                ))
            });
            Ok(Shown {
                cluster: ClusterView::of(&gate),
                refusal,
                items,
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_is_added_when_keel_knows_its_address_or_a_chart_below_it() {
        let known = [
            "https://charts.example.com/stable",
            "oci://registry.example.com/charts/shop",
            "oci://docker.io/library/cache",
        ]
        .map(str::to_owned);
        for (address, kind, is_added) in [
            (
                "https://Charts.example.com/stable/",
                RepositoryKind::Index,
                true,
            ),
            (
                "https://charts.example.com/stab",
                RepositoryKind::Index,
                false,
            ),
            (
                "http://charts.example.com/stable",
                RepositoryKind::Index,
                false,
            ),
            (
                "oci://registry.example.com/charts/shop",
                RepositoryKind::Oci,
                true,
            ),
            (
                "oci://Registry.example.com/charts/",
                RepositoryKind::Oci,
                true,
            ),
            ("oci://registry.example.com", RepositoryKind::Oci, true),
            (
                "oci://registry.example.com/char",
                RepositoryKind::Oci,
                false,
            ),
            ("oci://docker.io/cache", RepositoryKind::Oci, true),
            (
                "oci://registry-1.docker.io/library",
                RepositoryKind::Oci,
                true,
            ),
        ] {
            let source = HelmSource {
                name: "shop".to_owned(),
                namespace: "flux-system".to_owned(),
                address: address.to_owned(),
            };
            let shown = SourceView::of(source, &known).expect("a source");
            assert_eq!((shown.kind, shown.added), (kind, is_added), "{address}");
        }
        assert_eq!(kind_of("ssh://git@example.com/charts"), None);
    }
}
