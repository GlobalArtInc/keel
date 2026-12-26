use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

use crate::address::{Namespace, ObjectName, Path, Resource, Scope};
use crate::client::Client;
use crate::error::Error;
use crate::pages::Objects;
use crate::table::{Head, RawHead};
use crate::text::Room;

const SERVICES: Resource = Resource::new("", "v1", "services");
const SLICES: Resource = Resource::new("discovery.k8s.io", "v1", "endpointslices");
const SERVICE_NAME: &str = "kubernetes.io/service-name";
const EXTERNAL_NAME: &str = "ExternalName";
const HEADLESS: &str = "None";
const PARTS_CAP: usize = 32;
const WORD_CAP: usize = 64;
const ADDRESS_CAP: usize = 253;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Services {
    pub services: Vec<Service>,
    pub cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    pub uid: String,
    pub name: String,
    pub object: Option<ObjectName>,
    pub namespace: Option<Namespace>,
    pub kind: String,
    pub selects: bool,
    pub headless: bool,
    pub inside: Vec<String>,
    pub outside: Vec<String>,
    pub external_name: Option<String>,
    pub ports: Vec<ServicePort>,
    pub cut: bool,
    pub created_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServicePort {
    pub name: String,
    pub protocol: String,
    pub port: u16,
    pub target: Option<String>,
    pub node_port: Option<u16>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServicePods {
    pub ready: usize,
    pub total: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Endpoints(BTreeMap<(Namespace, ObjectName), ServicePods>);

#[derive(Deserialize)]
struct RawService {
    metadata: Option<RawHead>,
    spec: Option<RawSpec>,
    status: Option<RawStatus>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSpec {
    r#type: Option<String>,
    #[serde(rename = "clusterIP")]
    cluster_ip: Option<String>,
    #[serde(rename = "clusterIPs")]
    cluster_ips: Option<Vec<String>>,
    #[serde(rename = "externalIPs")]
    external_ips: Option<Vec<String>>,
    external_name: Option<String>,
    selector: Option<BTreeMap<String, IgnoredAny>>,
    ports: Option<Vec<RawPort>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPort {
    name: Option<String>,
    protocol: Option<String>,
    port: Option<i64>,
    target_port: Option<Value>,
    node_port: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStatus {
    load_balancer: Option<RawBalancer>,
}

#[derive(Deserialize)]
struct RawBalancer {
    ingress: Option<Vec<RawEntrance>>,
}

#[derive(Deserialize)]
struct RawEntrance {
    ip: Option<String>,
    hostname: Option<String>,
}

#[derive(Deserialize)]
struct RawSlice {
    metadata: Option<RawHead>,
    endpoints: Option<Vec<RawEndpoint>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEndpoint {
    conditions: Option<RawConditions>,
    target_ref: Option<RawTarget>,
}

#[derive(Deserialize)]
struct RawConditions {
    ready: Option<bool>,
}

#[derive(Deserialize)]
struct RawTarget {
    kind: Option<String>,
    name: Option<String>,
}

struct Slice {
    service: Option<(Namespace, ObjectName)>,
    pods: Vec<(String, bool)>,
}

impl Client {
    pub async fn services(&self, scope: &Scope, most: usize) -> Result<Services, Error> {
        let found = self
            .wire
            .capped(
                &scope.places(),
                |namespace| Path::of(SERVICES, namespace),
                &mut Objects(RawService::read),
                most,
            )
            .await?;
        Ok(Services {
            services: found.items,
            cut: found.cut,
        })
    }

    pub async fn endpoints(&self, scope: &Scope) -> Result<Endpoints, Error> {
        let found = self
            .wire
            .capped(
                &scope.places(),
                |namespace| Path::of(SLICES, namespace).query("labelSelector", SERVICE_NAME),
                &mut Objects(RawSlice::read),
                usize::MAX,
            )
            .await?;
        if found.cut {
            return Err(Error::TooLarge);
        }
        Ok(Endpoints::of(found.items))
    }
}

impl Endpoints {
    fn of(slices: Vec<Slice>) -> Self {
        let mut seen: BTreeMap<_, BTreeMap<String, bool>> = BTreeMap::new();
        for slice in slices {
            let Some(service) = slice.service else {
                continue;
            };
            let pods = seen.entry(service).or_default();
            for (pod, ready) in slice.pods {
                *pods.entry(pod).or_default() |= ready;
            }
        }
        Self(
            seen.into_iter()
                .map(|(service, pods)| {
                    let count = ServicePods {
                        ready: pods.values().filter(|ready| **ready).count(),
                        total: pods.len(),
                    };
                    (service, count)
                })
                .collect(),
        )
    }

    pub fn pods(&self, service: &Service) -> Option<ServicePods> {
        if !service.selects {
            return None;
        }
        let place = (service.namespace.clone()?, service.object.clone()?);
        Some(self.0.get(&place).copied().unwrap_or_default())
    }
}

impl RawSlice {
    fn read(self) -> Slice {
        let head = self.metadata.unwrap_or_default();
        let service = head
            .labels
            .as_ref()
            .and_then(|labels| labels.get(SERVICE_NAME))
            .and_then(|service| ObjectName::parse(service).ok());
        let pods = self
            .endpoints
            .into_iter()
            .flatten()
            .filter_map(|endpoint| {
                let ready = endpoint.conditions.and_then(|conditions| conditions.ready);
                let target = endpoint.target_ref?;
                (target.kind.as_deref() == Some("Pod"))
                    .then_some((target.name?, ready != Some(false)))
            })
            .collect();
        Slice {
            service: head.read(true).namespace.zip(service),
            pods,
        }
    }
}

impl RawService {
    fn read(self) -> Service {
        let spec = self.spec.unwrap_or_default();
        let Head {
            uid,
            name,
            object,
            namespace,
            created_at,
            mut room,
            ..
        } = self.metadata.unwrap_or_default().read(true);
        let kind = room.text(&spec.r#type.unwrap_or_default(), WORD_CAP);
        let mut cut = false;
        let mut shown = |texts: Vec<String>| {
            cut |= texts.len() > PARTS_CAP;
            let texts = texts.into_iter().take(PARTS_CAP);
            texts
                .map(|text| room.text(&text, ADDRESS_CAP))
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
        };
        let mut inside = spec
            .cluster_ips
            .filter(|addresses| !addresses.is_empty())
            .unwrap_or_else(|| spec.cluster_ip.into_iter().collect());
        let headless = inside.iter().any(|address| address == HEADLESS);
        inside.retain(|address| address != HEADLESS);
        let inside = shown(inside);
        let balancer = self.status.and_then(|status| status.load_balancer);
        let outside = balancer
            .and_then(|balancer| balancer.ingress)
            .into_iter()
            .flatten()
            .filter_map(|entrance| {
                entrance
                    .ip
                    .filter(|ip| !ip.is_empty())
                    .or(entrance.hostname)
            })
            .chain(spec.external_ips.into_iter().flatten())
            .collect();
        let outside = shown(outside);
        let external = kind == EXTERNAL_NAME;
        let external_name = spec.external_name.filter(|_| external);
        let external_name = shown(external_name.into_iter().collect()).pop();
        let raw = spec.ports.unwrap_or_default();
        let sent = raw.len();
        let ports: Vec<ServicePort> = raw
            .into_iter()
            .take(PARTS_CAP)
            .filter_map(|port| port.read(&mut room))
            .collect();
        Service {
            cut: cut || room.cut || ports.len() < sent,
            selects: !external && spec.selector.is_some_and(|selector| !selector.is_empty()),
            uid,
            name,
            object,
            namespace,
            kind,
            headless,
            inside,
            outside,
            external_name,
            ports,
            created_at,
        }
    }
}

impl RawPort {
    fn read(self, room: &mut Room) -> Option<ServicePort> {
        Some(ServicePort {
            port: number(self.port)?,
            name: room.text(&self.name.unwrap_or_default(), WORD_CAP),
            protocol: room.text(self.protocol.as_deref().unwrap_or("TCP"), WORD_CAP),
            target: match self.target_port {
                Some(Value::String(target)) => Some(room.text(&target, WORD_CAP)),
                Some(Value::Number(target)) => Some(target.to_string()),
                _ => None,
            }
            .filter(|target| !target.is_empty() && target != "0"),
            node_port: number(self.node_port),
        })
    }
}

fn number(port: Option<i64>) -> Option<u16> {
    port.and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0)
}
