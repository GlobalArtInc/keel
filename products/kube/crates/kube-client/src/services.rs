use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

use crate::address::{Name, Namespace, ObjectKind, ObjectName, Path, Resource, Scope};
use crate::client::Client;
use crate::error::Error;
use crate::model::{Texts, chosen_by};
use crate::objects::Object;
use crate::pages::{Objects, Placed};
use crate::table::{Head, Pick, RawHead, TableQuery};
use crate::text::Room;
use crate::workloads::POD;

const SERVICE: ObjectKind = ObjectKind::new("", "v1", "services", "Service", true);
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
    pub closed: Vec<Namespace>,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServicePod {
    pub name: String,
    pub ready: bool,
    pub node: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Endpoints {
    known: BTreeMap<Place, Counts>,
    closed: Vec<Namespace>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    pods: ServicePods,
    addresses: ServicePods,
}

type Place = (Namespace, ObjectName);
type Behind = BTreeMap<Place, Ends>;

#[derive(Default)]
struct Ends {
    pods: BTreeMap<String, Seat>,
    others: BTreeMap<String, bool>,
}

#[derive(Default)]
struct Seat {
    ready: bool,
    node: Option<String>,
}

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
    addresses: Option<Vec<String>>,
    conditions: Option<RawConditions>,
    node_name: Option<String>,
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
    service: Option<Place>,
    pods: Vec<(String, Seat)>,
    others: Vec<(String, bool)>,
}

impl Placed for RawService {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Placed for RawSlice {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Client {
    pub async fn services(&self, scope: &Scope, most: usize) -> Result<Services, Error> {
        let found = self
            .wire
            .capped(
                scope,
                |namespace| Path::of(SERVICES, namespace),
                &mut Objects(RawService::read),
                most,
            )
            .await?;
        Ok(Services {
            services: found.items,
            cut: found.cut,
            closed: found.closed,
        })
    }

    pub async fn endpoints(&self, scope: &Scope) -> Result<Endpoints, Error> {
        let (behind, closed) = self.behind(scope, SERVICE_NAME).await?;
        Ok(Endpoints::of(behind, closed))
    }

    pub async fn service_pods(&self, service: &Object) -> Result<Option<Vec<ServicePod>>, Error> {
        let Some(namespace) = home(service)? else {
            return Ok(None);
        };
        let name = Name::parse(service.name().as_str())?;
        let scope = Scope::Named([namespace.clone()].into());
        let (mut behind, _) = self
            .behind(&scope, &format!("{SERVICE_NAME}={name}"))
            .await?;
        let place = (namespace, service.name().clone());
        let Ends { pods, .. } = behind.remove(&place).unwrap_or_default();
        Ok(Some(
            pods.into_iter()
                .map(|(name, Seat { ready, node })| ServicePod { name, ready, node })
                .collect(),
        ))
    }

    pub async fn service_pod_ages(
        &self,
        service: &Object,
    ) -> Result<BTreeMap<String, DateTime<Utc>>, Error> {
        let Some(namespace) = home(service)? else {
            return Ok(BTreeMap::new());
        };
        let scope = Scope::Named([namespace].into());
        let selector = Texts::deserialize(&service.value()["spec"]["selector"])
            .ok()
            .and_then(chosen_by)
            .ok_or_else(|| Error::broken("the selector of the service cannot be read"))?;
        let query = TableQuery {
            rows: self.wire.limits.list_items,
            labels: &[],
        };
        let table = self
            .chosen(&POD, &scope, query, Pick::Labels(&selector))
            .await?;
        if table.cut {
            return Err(Error::TooLarge);
        }
        Ok(table
            .rows
            .into_iter()
            .filter_map(|row| Some((row.name, row.created_at?)))
            .collect())
    }

    async fn behind(
        &self,
        scope: &Scope,
        selector: &str,
    ) -> Result<(Behind, Vec<Namespace>), Error> {
        let found = self
            .wire
            .capped(
                scope,
                |namespace| Path::of(SLICES, namespace).query("labelSelector", selector),
                &mut Objects(RawSlice::read),
                usize::MAX,
            )
            .await?;
        if found.cut {
            return Err(Error::TooLarge);
        }
        Ok((merged(found.items), found.closed))
    }
}

fn merged(slices: Vec<Slice>) -> Behind {
    let mut behind = Behind::new();
    for slice in slices {
        let Some(service) = slice.service else {
            continue;
        };
        let ends = behind.entry(service).or_default();
        for (pod, seat) in slice.pods {
            let own = ends.pods.entry(pod).or_default();
            own.ready |= seat.ready;
            own.node = own.node.take().or(seat.node);
        }
        for (address, ready) in slice.others {
            *ends.others.entry(address).or_default() |= ready;
        }
    }
    behind
}

impl Endpoints {
    fn of(behind: Behind, closed: Vec<Namespace>) -> Self {
        let known = behind
            .into_iter()
            .map(|(service, Ends { pods, others })| {
                let pods = ServicePods {
                    ready: pods.values().filter(|pod| pod.ready).count(),
                    total: pods.len(),
                };
                let addresses = ServicePods {
                    ready: pods.ready + others.values().filter(|ready| **ready).count(),
                    total: pods.total + others.len(),
                };
                (service, Counts { pods, addresses })
            })
            .collect();
        Self { known, closed }
    }

    pub fn pods(&self, service: &Service) -> Option<ServicePods> {
        if !service.selects {
            return None;
        }
        self.counts(service).map(|counts| counts.pods)
    }

    pub fn addresses(&self, service: &Service) -> Option<ServicePods> {
        if service.selects || service.kind == EXTERNAL_NAME {
            return None;
        }
        let Counts { addresses, .. } = self.counts(service)?;
        (addresses.total > 0).then_some(addresses)
    }

    fn counts(&self, service: &Service) -> Option<Counts> {
        let place = (service.namespace.clone()?, service.object.clone()?);
        if self.closed.contains(&place.0) {
            return None;
        }
        Some(self.known.get(&place).copied().unwrap_or_default())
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
        let (mut pods, mut others) = (Vec::new(), Vec::new());
        for endpoint in self.endpoints.into_iter().flatten() {
            let ready = endpoint.conditions.and_then(|conditions| conditions.ready);
            let ready = ready != Some(false);
            let pod = endpoint
                .target_ref
                .filter(|target| target.kind.as_deref() == Some("Pod"))
                .and_then(|target| target.name);
            if let Some(pod) = pod {
                let node = endpoint.node_name;
                pods.push((pod, Seat { ready, node }));
            } else {
                let addresses = endpoint.addresses.into_iter().flatten();
                others.extend(addresses.map(|address| (address, ready)));
            }
        }
        Slice {
            service: head.read(true).namespace.zip(service),
            pods,
            others,
        }
    }
}

impl RawSpec {
    fn selects(&self) -> bool {
        let chosen = self.selector.as_ref();
        self.r#type.as_deref() != Some(EXTERNAL_NAME)
            && chosen.is_some_and(|selector| !selector.is_empty())
    }
}

fn home(service: &Object) -> Result<Option<Namespace>, Error> {
    let Some(namespace) = service.namespace().filter(|_| *service.kind() == SERVICE) else {
        return Err(Error::invalid("kind", "the object is not a service"));
    };
    let spec = Option::<RawSpec>::deserialize(&service.value()["spec"])
        .map_err(|_| Error::broken("the service cannot be read"))?;
    let selects = spec.is_some_and(|spec| spec.selects());
    Ok(selects.then(|| namespace.clone()))
}

impl RawService {
    fn read(self) -> Service {
        let spec = self.spec.unwrap_or_default();
        let selects = spec.selects();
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
            selects,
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
