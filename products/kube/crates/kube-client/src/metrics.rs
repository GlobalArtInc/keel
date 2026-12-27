use serde::Deserialize;

use crate::address::{Namespace, Path, Resource, Scope};
use crate::client::Client;
use crate::error::Error;
use crate::model::{Meta, Texts};
use crate::pages::Placed;
use crate::quantity;

const NODES: Resource = Resource::new("metrics.k8s.io", "v1beta1", "nodes");
const PODS: Resource = Resource::new("metrics.k8s.io", "v1beta1", "pods");
const UNAVAILABLE: u16 = 503;

#[derive(Clone, Debug, PartialEq)]
pub struct NodeUsage {
    pub name: String,
    pub cpu: f64,
    pub memory: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PodUsage {
    pub namespace: String,
    pub name: String,
    pub cpu: f64,
    pub memory: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PodLoad {
    pub pods: Vec<PodUsage>,
    pub closed: Vec<Namespace>,
}

#[derive(Deserialize)]
struct RawNodeUsage {
    metadata: Meta,
    usage: Texts,
}

#[derive(Deserialize)]
struct RawPodUsage {
    metadata: Meta,
    containers: Option<Vec<ContainerUsage>>,
}

#[derive(Deserialize)]
struct ContainerUsage {
    usage: Texts,
}

impl Placed for RawNodeUsage {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Placed for RawPodUsage {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Client {
    pub async fn node_usage(&self) -> Result<Option<Vec<NodeUsage>>, Error> {
        let raw = self
            .wire
            .list::<RawNodeUsage>(&Scope::All, |_| Path::of(NODES, None))
            .await;
        Ok(served(raw)?.map(|raw| {
            raw.into_iter()
                .map(|node| {
                    let (cpu, memory) = amounts(&node.usage);
                    NodeUsage {
                        name: node.metadata.name,
                        cpu,
                        memory,
                    }
                })
                .collect()
        }))
    }

    pub async fn pod_usage(&self, scope: &Scope) -> Result<Option<PodLoad>, Error> {
        let raw = self
            .wire
            .list_open::<RawPodUsage>(scope, |namespace| Path::of(PODS, namespace))
            .await;
        Ok(served(raw)?.map(|raw| PodLoad {
            pods: raw.items.into_iter().map(RawPodUsage::read).collect(),
            closed: raw.closed.into_iter().map(|(name, _)| name).collect(),
        }))
    }
}

impl RawPodUsage {
    fn read(self) -> PodUsage {
        let (cpu, memory) = self
            .containers
            .iter()
            .flatten()
            .map(|container| amounts(&container.usage))
            .fold((0.0, 0_i64), |sum, one| {
                (sum.0 + one.0, sum.1.saturating_add(one.1))
            });
        PodUsage {
            namespace: self.metadata.namespace,
            name: self.metadata.name,
            cpu,
            memory,
        }
    }
}

fn served<T>(answer: Result<T, Error>) -> Result<Option<T>, Error> {
    match answer {
        Ok(found) => Ok(Some(found)),
        Err(
            Error::NotFound { .. }
            | Error::Broken {
                status: Some(UNAVAILABLE),
                ..
            },
        ) => Ok(None),
        Err(error) => Err(error),
    }
}

fn amounts(usage: &Texts) -> (f64, i64) {
    (
        usage
            .get("cpu")
            .and_then(|text| quantity::parse(text))
            .unwrap_or_default(),
        usage
            .get("memory")
            .and_then(|text| quantity::whole(text))
            .unwrap_or_default(),
    )
}
