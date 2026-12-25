use serde::Deserialize;

use crate::address::{Path, Resource, Scope};
use crate::client::Client;
use crate::error::Error;
use crate::model::{Meta, Texts};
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

    pub async fn pod_usage(&self, scope: &Scope) -> Result<Option<Vec<PodUsage>>, Error> {
        let raw = self
            .wire
            .list::<RawPodUsage>(scope, |namespace| Path::of(PODS, namespace))
            .await;
        Ok(served(raw)?.map(|raw| {
            raw.into_iter()
                .map(|pod| {
                    let (cpu, memory) = pod
                        .containers
                        .iter()
                        .flatten()
                        .map(|container| amounts(&container.usage))
                        .fold((0.0, 0_i64), |sum, one| {
                            (sum.0 + one.0, sum.1.saturating_add(one.1))
                        });
                    PodUsage {
                        namespace: pod.metadata.namespace,
                        name: pod.metadata.name,
                        cpu,
                        memory,
                    }
                })
                .collect()
        }))
    }
}

pub(crate) fn served<T>(answer: Result<Vec<T>, Error>) -> Result<Option<Vec<T>>, Error> {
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
