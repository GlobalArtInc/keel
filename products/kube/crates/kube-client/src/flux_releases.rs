use serde::Deserialize;
use serde::de::IgnoredAny;

use crate::address::{Namespace, ObjectKind, Path, Scope};
use crate::client::Client;
use crate::error::Error;
use crate::pages::{Objects, Placed};

const GROUP: &str = "helm.toolkit.fluxcd.io";
const VERSIONS: [&str; 3] = ["v2", "v2beta2", "v2beta1"];
const PLURAL: &str = "helmreleases";
const KIND: &str = "HelmRelease";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FluxReleases {
    pub releases: Vec<FluxRelease>,
    pub cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluxRelease {
    pub home: Option<Namespace>,
    pub namespace: String,
    pub name: String,
}

#[derive(Deserialize)]
struct RawRelease {
    metadata: Option<RawMeta>,
    spec: Option<RawSpec>,
    status: Option<RawStatus>,
}

#[derive(Default, Deserialize)]
struct RawMeta {
    name: Option<String>,
    namespace: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSpec {
    kube_config: Option<IgnoredAny>,
    release_name: Option<String>,
    storage_namespace: Option<String>,
    target_namespace: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStatus {
    storage_namespace: Option<String>,
    history: Option<Vec<RawSnapshot>>,
}

#[derive(Deserialize)]
struct RawSnapshot {
    name: Option<String>,
}

impl Placed for RawRelease {
    fn home(&self) -> Option<&str> {
        self.metadata.as_ref()?.namespace.as_deref()
    }
}

impl Client {
    pub async fn flux_releases(&self, scope: &Scope, most: usize) -> Result<FluxReleases, Error> {
        for version in VERSIONS {
            let kind = ObjectKind::new(GROUP, version, PLURAL, KIND, true);
            let read = self
                .wire
                .capped(
                    scope,
                    |namespace| Path::of(&kind, namespace),
                    &mut Objects(RawRelease::read),
                    most,
                )
                .await;
            match read {
                Ok(found) => {
                    return Ok(FluxReleases {
                        releases: found.items.into_iter().flatten().collect(),
                        cut: found.cut,
                    });
                }
                Err(error) if matches!(error.cause(), Error::NotFound { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(FluxReleases::default())
    }
}

impl RawRelease {
    fn read(self) -> Option<FluxRelease> {
        let own = self.metadata.unwrap_or_default();
        let spec = self.spec.unwrap_or_default();
        let status = self.status.unwrap_or_default();
        if spec.kube_config.is_some() {
            return None;
        }
        let deployed = status
            .history
            .and_then(|history| history.into_iter().next())
            .and_then(|snapshot| said(snapshot.name));
        let own_name = said(own.name)?;
        let home = own
            .namespace
            .as_deref()
            .and_then(|home| Namespace::parse(home).ok());
        let name = deployed
            .or_else(|| said(spec.release_name))
            .unwrap_or_else(|| match said(spec.target_namespace) {
                Some(target) => format!("{target}-{own_name}"),
                None => own_name,
            });
        let namespace = said(status.storage_namespace)
            .or_else(|| said(spec.storage_namespace))
            .or_else(|| said(own.namespace))?;
        Some(FluxRelease {
            home,
            namespace,
            name,
        })
    }
}

fn said(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}
