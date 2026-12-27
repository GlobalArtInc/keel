use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel_kube_client::catalog;
use keel_kube_client::ownership::Owner;
use keel_kube_client::status::{self, PodStatus, Trouble};
use keel_kube_client::{
    Container, ContainerState, Ended, Namespace, Object, ObjectName, Pod, quantity, without_logins,
};

use crate::api::CLUSTER_PARAM;
use crate::object_place::{Gate, ObjectAddress};
use crate::pod_list::{self, Told, tone};
use crate::workload_page::{clean, label, written};

pub(crate) const PARTS_CAP: usize = 100;
pub(crate) const POD: &str = "pod";
pub(crate) const SERVICE: &str = "service";
pub(crate) const CONFIG_MAP: &str = "config_map";
pub(crate) const INGRESS: &str = "ingress";
pub(crate) const NODE: &str = "node";
const SERVICE_ACCOUNT: &str = "service_account";
const ALWAYS: &str = "Always";
const STARTS_AGAIN: &str = "kube.object.view.container.startsAgain";
pub(crate) const KEYS_CAP: usize = 1000;
const RULES_CAP: usize = 500;
const WORDS_CAP: usize = 32;
const CONTAINER_PORTS_CAP: usize = 32;
const TCP: &str = "TCP";
const PROTOCOLS: [&str; 3] = [TCP, "UDP", "SCTP"];
const READY: &str = "ready";
const NONE_READY: &str = "none";
const NO_READY_PODS: &str = "kube.object.view.noReadyPods";
const ONE_READY_POD: &str = "kube.object.view.readyPods.one";
const READY_PODS: &str = "kube.object.view.readyPods.many";
const EXTERNAL_NAME: &str = "ExternalName";
const NONE: &str = "None";
const EVERY_PATH: &str = "/";
const CONFIG_MIRROR: &str = "/metadata/annotations/kubernetes.io~1config.mirror";

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectOpening")]
pub(crate) struct Opening {
    screen: &'static str,
    params: BTreeMap<&'static str, String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectStatus")]
pub(crate) struct StatusView {
    key: &'static str,
    tone: Tone,
    text: Option<String>,
    code: Option<String>,
    word: String,
    count: Option<usize>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectReadiness")]
pub(crate) struct ReadinessView {
    pub ready: usize,
    pub total: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectContainerState")]
struct StateView {
    word: String,
    tone: Tone,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectManager")]
pub(crate) struct ManagedView {
    by: &'static str,
    name: String,
    namespace: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectFact")]
pub(crate) struct FactView {
    key: &'static str,
    value: String,
    mono: bool,
    open: Option<Opening>,
}

#[derive(Debug, PartialEq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectContainer",
    rename_all = "camelCase"
)]
pub(crate) struct ContainerView {
    name: String,
    image: String,
    ready: bool,
    restarts: i32,
    status: &'static str,
    reason: Option<String>,
    state: StateView,
    last_end: Option<EndView>,
    init: bool,
    cpu_request: Option<f64>,
    memory_request: Option<i64>,
    memory_limit: Option<i64>,
    ports: Vec<ContainerPortView>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectContainerPort")]
struct ContainerPortView {
    name: Option<String>,
    port: u16,
    protocol: &'static str,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectContainerEnd")]
struct EndView {
    reason: Option<String>,
    word: String,
    code: i32,
    at: Option<DateTime<Utc>>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectPort")]
pub(crate) struct PortView {
    name: Option<String>,
    port: u16,
    target: Option<String>,
    protocol: String,
    node: Option<u16>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectKey")]
pub(crate) struct KeyView {
    name: String,
    bytes: usize,
    binary: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectRule")]
pub(crate) struct RuleView {
    host: Option<String>,
    path: String,
    service: String,
    port: Option<String>,
    open: Option<Opening>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectTls")]
pub(crate) struct TlsView {
    hosts: Vec<String>,
    secret: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectCondition",
    rename_all = "camelCase"
)]
pub(crate) struct ConditionView {
    r#type: String,
    status: String,
    reason: Option<String>,
    message: Option<String>,
    changed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectLabel")]
pub(crate) struct LabelView {
    name: String,
    value: String,
}

#[derive(Default)]
pub(crate) struct Facts {
    pub facts: Vec<FactView>,
    pub readiness: Option<ReadinessView>,
    pub containers: Vec<ContainerView>,
    pub ports: Vec<PortView>,
    pub keys: Vec<KeyView>,
    pub rules: Vec<RuleView>,
    pub tls: Vec<TlsView>,
}

pub(crate) fn parts<'v>(value: &'v Value, path: &str) -> impl Iterator<Item = &'v Value> {
    value
        .pointer(path)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

pub(crate) fn text<'v>(value: &'v Value, path: &str) -> Option<&'v str> {
    value
        .pointer(path)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

pub(crate) fn moment(value: &Value, path: &str) -> Option<DateTime<Utc>> {
    text(value, path)?.parse().ok()
}

pub(crate) fn word(value: &Value, path: &str) -> Option<String> {
    text(value, path).map(label).filter(|word| !word.is_empty())
}

fn phrase(value: &Value, path: &str) -> Option<String> {
    text(value, path)
        .map(clean)
        .filter(|phrase| !phrase.is_empty())
}

pub(crate) fn joined<'v>(words: impl Iterator<Item = &'v str>) -> Option<String> {
    let words: Vec<String> = words.take(WORDS_CAP).map(label).collect();
    Some(clean(&words.join(", "))).filter(|joined| !joined.is_empty())
}

fn number(value: &Value) -> Option<u16> {
    value
        .as_i64()
        .and_then(|number| u16::try_from(number).ok())
        .filter(|number| *number != 0)
}

pub(crate) fn status_of(object: &Object) -> &Value {
    object.status().unwrap_or(&Value::Null)
}

pub(crate) fn neighbour(
    address: &ObjectAddress,
    kind: &str,
    namespace: Option<&Namespace>,
    name: &str,
) -> Option<ObjectAddress> {
    if label(name) != name {
        return None;
    }
    ObjectAddress::of(
        address.cluster,
        catalog::by_id(kind)?,
        namespace.cloned(),
        ObjectName::parse(name).ok()?,
    )
}

impl Opening {
    pub(crate) fn workload(id: String) -> Self {
        Self {
            screen: crate::workload_page::GET,
            params: BTreeMap::from([("id", id)]),
        }
    }

    pub(crate) fn object(address: &ObjectAddress) -> Self {
        Self::of(crate::object_page::GET, address)
    }

    pub(crate) fn secret(address: &ObjectAddress) -> Self {
        Self::of(crate::secrets::GET, address)
    }

    fn of(screen: &'static str, address: &ObjectAddress) -> Self {
        Self {
            screen,
            params: BTreeMap::from([
                ("id", address.to_string()),
                (CLUSTER_PARAM, address.cluster.to_string()),
            ]),
        }
    }
}

impl FactView {
    pub(crate) fn new(key: &'static str, value: String) -> Self {
        Self {
            key,
            value,
            mono: false,
            open: None,
        }
    }

    pub(crate) fn mono(key: &'static str, value: String) -> Self {
        Self {
            mono: true,
            ..Self::new(key, value)
        }
    }
}

impl StatusView {
    pub(crate) fn of(told: &Told<'_>, pod: &Pod, object: &Object, now: DateTime<Utc>) -> Self {
        let status = told.status;
        let detail = match (status, status::trouble(pod, now)) {
            (PodStatus::Starting, Some(Trouble::NoRoom)) => no_room(object),
            (PodStatus::Failed, Some(Trouble::ContainerConfig { text, .. })) => Some(clean(&text)),
            _ => None,
        };
        Self {
            key: status.key(),
            tone: tone(status),
            text: detail
                .filter(|text| !text.is_empty())
                .or_else(|| told.reason.map(label)),
            code: told.code.map(label),
            word: pod_list::word(status),
            count: None,
        }
    }

    pub(crate) fn of_service(ready: usize) -> Self {
        let (key, tone, word) = match ready {
            0 => (NONE_READY, Tone::Warning, NO_READY_PODS),
            1 => (READY, Tone::Success, ONE_READY_POD),
            _ => (READY, Tone::Success, READY_PODS),
        };
        Self {
            key,
            tone,
            text: None,
            code: None,
            word: word.to_owned(),
            count: Some(ready),
        }
    }
}

fn no_room(object: &Object) -> Option<String> {
    parts(status_of(object), "/conditions")
        .find(|condition| {
            text(condition, "/type") == Some("PodScheduled")
                && text(condition, "/status") == Some("False")
        })
        .and_then(|condition| phrase(condition, "/message"))
}

impl StateView {
    fn of(container: &Container, init: bool) -> Self {
        let status = match &container.state {
            ContainerState::Waiting { reason, .. } if reason.is_empty() => PodStatus::Starting,
            ContainerState::Waiting { reason, .. } => PodStatus::of(reason, None),
            ContainerState::Running { .. } if container.ready || init => PodStatus::Running,
            ContainerState::Running { .. } => PodStatus::NotReady,
            ContainerState::Ended(ended) => end(ended),
        };
        Self::told(status)
    }

    fn told(status: PodStatus) -> Self {
        Self {
            word: match status {
                PodStatus::Crashing => STARTS_AGAIN.to_owned(),
                status => pod_list::word(status),
            },
            tone: tone(status),
        }
    }
}

fn end(ended: &Ended) -> PodStatus {
    match (ended.reason.as_str(), ended.code) {
        ("", 0) => PodStatus::Finished,
        ("", _) => PodStatus::Failed,
        (reason, _) => PodStatus::of(reason, None),
    }
}

impl ReadinessView {
    fn of(containers: &[ContainerView]) -> Self {
        let own = || containers.iter().filter(|container| !container.init);
        Self {
            ready: own().filter(|container| container.ready).count(),
            total: own().count(),
        }
    }
}

impl ContainerView {
    fn all(object: &Object, seen: &[Container]) -> Vec<Self> {
        let before = parts(object.value(), "/spec/initContainers").take(PARTS_CAP);
        let (beside, first): (Vec<&Value>, Vec<&Value>) =
            before.partition(|own| text(own, "/restartPolicy") == Some(ALWAYS));
        let usual = parts(object.value(), "/spec/containers").take(PARTS_CAP);
        let find = |own: &Value, init: bool| {
            let name = text(own, "/name").unwrap_or_default();
            seen.iter()
                .find(|seen| seen.init == init && seen.name == name)
        };
        let first = first
            .into_iter()
            .map(|own| Self::ordered(own, find(own, true), true));
        let usual = usual.map(|own| Self::ordered(own, find(own, false), false));
        let beside = beside
            .into_iter()
            .map(|own| Self::ordered(own, find(own, false), false));
        first.chain(usual).chain(beside).collect()
    }

    fn ordered(own: &Value, seen: Option<&Container>, init: bool) -> Self {
        let amount = |path: &str| {
            let text = own.pointer(path).and_then(written)?;
            quantity::parse(&text)
        };
        let bytes = |path: &str| amount(path).map(|bytes| bytes.round() as i64);
        Self {
            name: word(own, "/name").unwrap_or_default(),
            image: phrase(own, "/image").unwrap_or_default(),
            init,
            cpu_request: amount("/resources/requests/cpu"),
            memory_request: bytes("/resources/requests/memory"),
            memory_limit: bytes("/resources/limits/memory"),
            ports: parts(own, "/ports")
                .filter(|_| !init)
                .filter_map(ContainerPortView::of)
                .take(CONTAINER_PORTS_CAP)
                .collect(),
            ..seen.map_or_else(Self::waiting, |seen| Self::of(seen, init))
        }
    }

    fn waiting() -> Self {
        Self {
            name: String::new(),
            image: String::new(),
            ready: false,
            restarts: 0,
            status: "waiting",
            reason: None,
            state: StateView::told(PodStatus::Starting),
            last_end: None,
            init: false,
            cpu_request: None,
            memory_request: None,
            memory_limit: None,
            ports: Vec::new(),
        }
    }

    fn of(container: &Container, init: bool) -> Self {
        let filled = |reason: &str| Some(label(reason)).filter(|reason| !reason.is_empty());
        let (status, reason) = match &container.state {
            ContainerState::Waiting { reason, .. } => ("waiting", filled(reason)),
            ContainerState::Running { .. } => ("running", None),
            ContainerState::Ended(ended) => ("ended", filled(&ended.reason)),
        };
        Self {
            ready: container.ready,
            restarts: container.restarts,
            status,
            reason,
            state: StateView::of(container, init),
            last_end: container.last_end.as_ref().map(|ended| EndView {
                reason: filled(&ended.reason),
                word: pod_list::word(end(ended)),
                code: ended.code,
                at: ended.at,
            }),
            ..Self::waiting()
        }
    }
}

impl ContainerPortView {
    fn of(port: &Value) -> Option<Self> {
        let protocol = match &port["protocol"] {
            Value::Null => TCP,
            given => PROTOCOLS
                .into_iter()
                .find(|known| given.as_str() == Some(*known))?,
        };
        Some(Self {
            name: word(port, "/name"),
            port: number(&port["containerPort"])?,
            protocol,
        })
    }
}

pub(crate) fn events_uid(object: &Object) -> Option<&str> {
    text(object.value(), CONFIG_MIRROR).or_else(|| object.uid())
}

impl ManagedView {
    pub(crate) fn of(owner: &Owner) -> Self {
        Self {
            by: owner.tool.manager(),
            name: label(&owner.name),
            namespace: owner
                .namespace
                .as_deref()
                .map(label)
                .filter(|namespace| !namespace.is_empty()),
        }
    }
}

pub(crate) fn conditions(object: &Object) -> Vec<ConditionView> {
    let has_keys = catalog::has_keys_in_messages(object.kind().group());
    parts(status_of(object), "/conditions")
        .take(PARTS_CAP)
        .filter_map(|condition| {
            Some(ConditionView {
                r#type: word(condition, "/type")?,
                status: word(condition, "/status").unwrap_or_default(),
                reason: word(condition, "/reason"),
                message: text(condition, "/message")
                    .filter(|_| !has_keys)
                    .map(|message| clean(&without_logins(message)))
                    .filter(|message| !message.is_empty()),
                changed_at: moment(condition, "/lastTransitionTime"),
            })
        })
        .collect()
}

pub(crate) fn labels(object: &Object) -> Vec<LabelView> {
    object.value()["metadata"]["labels"]
        .as_object()
        .into_iter()
        .flatten()
        .take(PARTS_CAP)
        .filter_map(|(name, value)| Some(LabelView::new(name, value.as_str()?)))
        .collect()
}

impl KeyView {
    pub(crate) fn new(name: &str, bytes: usize, binary: bool) -> Self {
        Self {
            name: label(name),
            bytes,
            binary,
        }
    }
}

impl LabelView {
    pub(crate) fn new(name: &str, value: &str) -> Self {
        Self {
            name: label(name),
            value: label(value),
        }
    }
}

impl Facts {
    pub(crate) fn of_pod(address: &ObjectAddress, gate: &Gate, object: &Object, pod: &Pod) -> Self {
        let opening = |kind: &str, namespace: Option<&Namespace>, name: &str| {
            neighbour(address, kind, namespace, name)
                .filter(|found| gate.opens(found))
                .map(|found| Opening::object(&found))
        };
        let (value, status) = (object.value(), status_of(object));
        let node = pod.node.as_deref().map(label).map(|node| FactView {
            open: opening(NODE, None, &node),
            ..FactView::new("kube.object.fact.node", node)
        });
        let namespace = address.namespace.as_ref();
        let account = word(value, "/spec/serviceAccountName").map(|name| FactView {
            open: opening(SERVICE_ACCOUNT, namespace, &name),
            ..FactView::new("kube.object.fact.service_account", name)
        });
        let containers = ContainerView::all(object, &pod.containers);
        let facts = [
            node,
            word(status, "/podIP").map(|ip| FactView::mono("kube.object.fact.pod_address", ip)),
            account,
            word(value, "/spec/restartPolicy")
                .map(|policy| FactView::new("kube.object.fact.restart_policy", policy)),
            word(status, "/qosClass").map(|class| FactView::new("kube.object.fact.quality", class)),
        ];
        Self {
            facts: facts.into_iter().flatten().collect(),
            readiness: Some(ReadinessView::of(&containers)),
            containers,
            ..Self::default()
        }
    }

    pub(crate) fn of_service(object: &Object) -> Self {
        let (value, status) = (object.value(), status_of(object));
        let external = value["spec"]["type"] == EXTERNAL_NAME;
        let mut inside: Vec<&str> = parts(value, "/spec/clusterIPs")
            .filter_map(Value::as_str)
            .collect();
        if inside.is_empty() {
            inside.extend(text(value, "/spec/clusterIP"));
        }
        let headless = inside.contains(&NONE);
        inside.retain(|address| *address != NONE);
        let outside =
            entrances(status).chain(parts(value, "/spec/externalIPs").filter_map(Value::as_str));
        let selector: Vec<String> = value["spec"]["selector"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some(format!("{key}={}", value.as_str()?)))
            .collect();
        let facts = [
            word(value, "/spec/type").map(|kind| FactView::new("kube.object.fact.type", kind)),
            joined(inside.into_iter())
                .or_else(|| headless.then(|| NONE.to_owned()))
                .map(|inside| FactView::mono("kube.object.fact.cluster_address", inside)),
            joined(outside)
                .map(|outside| FactView::mono("kube.object.fact.outside_address", outside)),
            word(value, "/spec/externalName")
                .filter(|_| external)
                .map(|name| FactView::mono("kube.object.fact.external_name", name)),
            joined(selector.iter().map(String::as_str))
                .map(|selector| FactView::mono("kube.object.fact.selector", selector)),
        ];
        Self {
            facts: facts.into_iter().flatten().collect(),
            ports: parts(value, "/spec/ports")
                .take(PARTS_CAP)
                .filter_map(PortView::of)
                .collect(),
            ..Self::default()
        }
    }

    pub(crate) fn of_config_map(object: &Object) -> Self {
        let kept = |part: &str| object.value()[part].as_object();
        let texts = kept("data").into_iter().flatten().map(|key| (key, false));
        let bytes = kept("binaryData").into_iter().flatten();
        let keys = texts.chain(bytes.map(|key| (key, true)));
        let total = ["data", "binaryData"]
            .iter()
            .filter_map(|part| kept(part))
            .map(|kept| kept.len())
            .sum::<usize>();
        Self {
            facts: vec![FactView::new("kube.object.fact.keys", total.to_string())],
            keys: keys
                .take(KEYS_CAP)
                .map(|((name, value), binary)| {
                    let value = value.as_str().unwrap_or_default();
                    let bytes = if binary { unpacked(value) } else { value.len() };
                    KeyView::new(name, bytes, binary)
                })
                .collect(),
            ..Self::default()
        }
    }

    pub(crate) fn of_ingress(address: &ObjectAddress, object: &Object) -> Self {
        let (value, status) = (object.value(), status_of(object));
        let facts = [
            word(value, "/spec/ingressClassName")
                .map(|class| FactView::new("kube.object.fact.ingress_class", class)),
            joined(entrances(status))
                .map(|outside| FactView::mono("kube.object.fact.outside_address", outside)),
        ];
        let ruled = parts(value, "/spec/rules").flat_map(|rule| {
            parts(rule, "/http/paths").filter_map(move |path| {
                let place = phrase(path, "/path").unwrap_or_else(|| EVERY_PATH.to_owned());
                RuleView::of(address, word(rule, "/host"), place, path.get("backend")?)
            })
        });
        let default = value
            .pointer("/spec/defaultBackend")
            .and_then(|backend| RuleView::of(address, None, EVERY_PATH.to_owned(), backend));
        Self {
            facts: facts.into_iter().flatten().collect(),
            rules: ruled.chain(default).take(RULES_CAP).collect(),
            tls: parts(value, "/spec/tls")
                .take(PARTS_CAP)
                .map(|tls| TlsView {
                    hosts: parts(tls, "/hosts")
                        .take(PARTS_CAP)
                        .filter_map(Value::as_str)
                        .map(label)
                        .collect(),
                    secret: word(tls, "/secretName"),
                })
                .collect(),
            ..Self::default()
        }
    }
}

fn entrances(status: &Value) -> impl Iterator<Item = &str> {
    parts(status, "/loadBalancer/ingress")
        .filter_map(|entrance| text(entrance, "/ip").or_else(|| text(entrance, "/hostname")))
}

fn unpacked(text: &str) -> usize {
    let padding = text.bytes().rev().take_while(|sign| *sign == b'=').count();
    (text.len() / 4 * 3).saturating_sub(padding)
}

impl PortView {
    fn of(port: &Value) -> Option<Self> {
        Some(Self {
            name: word(port, "/name"),
            port: number(&port["port"])?,
            target: number(&port["targetPort"])
                .map(|target| target.to_string())
                .or_else(|| word(port, "/targetPort")),
            protocol: word(port, "/protocol").unwrap_or_else(|| TCP.to_owned()),
            node: number(&port["nodePort"]),
        })
    }
}

impl RuleView {
    fn of(
        address: &ObjectAddress,
        host: Option<String>,
        path: String,
        backend: &Value,
    ) -> Option<Self> {
        let Some(name) = text(backend, "/service/name") else {
            let kind = word(backend, "/resource/kind")?;
            let name = word(backend, "/resource/name")?;
            return Some(Self {
                host,
                path,
                service: format!("{kind}/{name}"),
                port: None,
                open: None,
            });
        };
        let port = &backend["service"]["port"];
        Some(Self {
            host,
            path,
            service: label(name),
            port: number(&port["number"])
                .map(|port| port.to_string())
                .or_else(|| word(port, "/name")),
            open: neighbour(address, SERVICE, address.namespace.as_ref(), name)
                .map(|service| Opening::object(&service)),
        })
    }
}

#[cfg(test)]
mod tests {
    use keel_kube_client::ObjectKind;

    use super::*;

    const HOME: &str = "00000000000000000000000001";

    fn object(plural: &'static str, kind: &'static str, mut value: Value) -> Object {
        value["apiVersion"] = json!("v1");
        value["kind"] = json!(kind);
        value["metadata"]["name"] = json!("checkout-1");
        value["metadata"]["namespace"] = json!("shop");
        Object::of(&ObjectKind::new("", "v1", plural, kind, true), value).expect("an object")
    }

    fn live(value: Value) -> Object {
        object("pods", "Pod", value)
    }

    #[test]
    fn a_container_that_has_not_been_started_is_shown_from_the_order_for_it() {
        let object = live(json!({ "spec": {
            "initContainers": [{ "name": "migrate", "image": "shop/migrate:1" }],
            "containers": [{ "name": "app", "image": "shop/app:1" }],
        } }));
        let shown = ContainerView::all(&object, &[]);
        let names: Vec<_> = shown
            .iter()
            .map(|own| (own.name.as_str(), own.init))
            .collect();
        assert_eq!(names, [("migrate", true), ("app", false)]);
        assert_eq!((shown[1].status, &shown[1].reason), ("waiting", &None));
        assert_eq!(shown[1].image, "shop/app:1");
        assert_eq!(shown[1].state.word, "kube.pod.status.starting");
        let ready = ReadinessView::of(&shown);
        assert_eq!((ready.ready, ready.total), (0, 1));
    }

    #[test]
    fn a_container_that_runs_beside_the_others_counts_as_one_of_them() {
        let object = live(json!({ "spec": {
            "initContainers": [
                { "name": "migrate" },
                { "name": "proxy", "restartPolicy": "Always" },
            ],
            "containers": [{ "name": "app" }],
        } }));
        let container = |name: &str, init: bool, ready: bool, state: ContainerState| Container {
            name: name.to_owned(),
            image: String::new(),
            init,
            ready,
            started: true,
            restarts: 0,
            state,
            last_end: None,
        };
        let done = ContainerState::Ended(Ended {
            reason: "Completed".to_owned(),
            code: 0,
            at: None,
        });
        let running = ContainerState::Running { since: None };
        let seen = [
            container("migrate", true, true, done),
            container("proxy", false, false, running.clone()),
            container("app", false, true, running),
        ];
        let shown = ContainerView::all(&object, &seen);
        let told: Vec<_> = shown
            .iter()
            .map(|own| (own.name.as_str(), own.init, own.state.word.as_str()))
            .collect();
        assert_eq!(
            told,
            [
                ("migrate", true, "kube.pod.status.finished"),
                ("app", false, "kube.pod.status.running"),
                ("proxy", false, "kube.pod.status.not_ready"),
            ]
        );
        let ready = ReadinessView::of(&shown);
        assert_eq!((ready.ready, ready.total), (1, 2));
    }

    #[test]
    fn a_container_shows_the_ports_that_are_ports() {
        let object = live(json!({ "spec": { "containers": [{ "name": "app", "ports": [
            { "containerPort": 1, "protocol": "TCP", "name": " ht\u{202e}tp " },
            { "containerPort": 65535, "protocol": "UDP" },
            { "containerPort": 3868, "protocol": "SCTP", "name": 7 },
            { "containerPort": 8080 },
            { "containerPort": 0 },
            { "containerPort": 65536 },
            { "containerPort": "8081" },
            { "containerPort": 8082, "protocol": "tcp" },
            { "containerPort": 8083, "protocol": 6 },
            { "name": "none" },
            "8084",
        ] }] } }));
        let shown = ContainerView::all(&object, &[]);
        let ports: Vec<_> = shown[0]
            .ports
            .iter()
            .map(|port| (port.name.as_deref(), port.port, port.protocol))
            .collect();
        assert_eq!(
            ports,
            [
                (Some("http"), 1, "TCP"),
                (None, 65535, "UDP"),
                (None, 3868, "SCTP"),
                (None, 8080, "TCP"),
            ]
        );
    }

    #[test]
    fn only_containers_that_keep_running_show_ports_and_no_more_than_the_cap() {
        let ports = |count: usize| {
            let ports = (1..=count).map(|port| json!({ "containerPort": port }));
            Value::Array(ports.collect())
        };
        let object = live(json!({ "spec": {
            "initContainers": [
                { "name": "migrate", "ports": ports(1) },
                { "name": "proxy", "restartPolicy": "Always", "ports": ports(2) },
            ],
            "containers": [{ "name": "app", "ports": ports(CONTAINER_PORTS_CAP + 1) }],
        } }));
        let shown = ContainerView::all(&object, &[]);
        let counts: Vec<_> = shown
            .iter()
            .map(|own| (own.name.as_str(), own.ports.len()))
            .collect();
        assert_eq!(
            counts,
            [("migrate", 0), ("app", CONTAINER_PORTS_CAP), ("proxy", 2)]
        );
    }

    #[test]
    fn a_container_is_told_of_in_the_words_of_the_list_of_pods() {
        let waiting = |reason: &str| ContainerState::Waiting {
            reason: reason.to_owned(),
            text: String::new(),
        };
        let ended = |reason: &str, code: i32| {
            ContainerState::Ended(Ended {
                reason: reason.to_owned(),
                code,
                at: None,
            })
        };
        let running = || ContainerState::Running { since: None };
        for (state, ready, init, word, tone) in [
            (
                waiting("CrashLoopBackOff"),
                false,
                false,
                STARTS_AGAIN,
                Tone::Danger,
            ),
            (
                waiting("ErrImagePull"),
                false,
                false,
                "kube.pod.status.image",
                Tone::Danger,
            ),
            (
                waiting(""),
                false,
                false,
                "kube.pod.status.starting",
                Tone::Warning,
            ),
            (
                running(),
                true,
                false,
                "kube.pod.status.running",
                Tone::Success,
            ),
            (
                running(),
                false,
                false,
                "kube.pod.status.not_ready",
                Tone::Warning,
            ),
            (
                running(),
                false,
                true,
                "kube.pod.status.running",
                Tone::Success,
            ),
            (
                ended("OOMKilled", 137),
                false,
                false,
                "kube.pod.status.out_of_memory",
                Tone::Danger,
            ),
            (
                ended("", 0),
                true,
                true,
                "kube.pod.status.finished",
                Tone::Neutral,
            ),
            (
                ended("", 1),
                false,
                false,
                "kube.pod.status.failed",
                Tone::Danger,
            ),
        ] {
            let container = Container {
                name: "app".to_owned(),
                image: String::new(),
                init,
                ready,
                started: true,
                restarts: 0,
                state,
                last_end: None,
            };
            let expected = StateView {
                word: word.to_owned(),
                tone,
            };
            assert_eq!(
                StateView::of(&container, init),
                expected,
                "{:?}",
                container.state
            );
        }
    }

    #[test]
    fn events_of_a_static_pod_are_known_by_the_mark_of_its_node() {
        let mirrored = live(json!({ "metadata": {
            "uid": "u1", "annotations": { "kubernetes.io/config.mirror": "c0nf1g" },
        } }));
        assert_eq!(events_uid(&mirrored), Some("c0nf1g"));
        let plain = live(json!({ "metadata": { "uid": "u1" } }));
        assert_eq!(events_uid(&plain), Some("u1"));
    }

    #[test]
    fn a_config_map_shows_its_keys_with_their_sizes_and_no_values() {
        let map = object(
            "configmaps",
            "ConfigMap",
            json!({
                "data": { "app.ini": "password=привет" },
                "binaryData": { "logo": "AAECAw==" },
            }),
        );
        let Facts { keys, facts, .. } = Facts::of_config_map(&map);
        let shown: Vec<_> = keys
            .iter()
            .map(|key| (key.name.as_str(), key.bytes, key.binary))
            .collect();
        assert_eq!(shown, [("app.ini", 21, false), ("logo", 4, true)]);
        assert_eq!(facts[0].value, "2");
    }

    #[test]
    fn a_rule_leads_to_its_service_unless_the_name_is_not_one() {
        let backend =
            |name: &str| json!({ "service": { "name": name, "port": { "name": "http" } } });
        let ingress = object(
            "ingresses",
            "Ingress",
            json!({ "spec": {
            "defaultBackend": { "resource": { "kind": "Bucket", "name": "static" } },
            "rules": [
                { "host": "shop.example.com", "http": { "paths": [
                    { "path": "/", "backend": backend("web") },
                    { "backend": backend("../web") },
                ] } },
                { "host": "bare.example.com" },
            ],
        } }),
        );
        let address =
            ObjectAddress::parse(&format!("{HOME}/ingress/shop/checkout-1")).expect("an address");
        let rules = Facts::of_ingress(&address, &ingress).rules;
        let shown: Vec<_> = rules
            .iter()
            .map(|rule| {
                (
                    rule.path.as_str(),
                    rule.service.as_str(),
                    rule.open.is_some(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("/", "web", true),
                ("/", "../web", false),
                ("/", "Bucket/static", false)
            ]
        );
        assert_eq!(rules[0].port.as_deref(), Some("http"));
        let open = rules[0].open.as_ref().expect("a link");
        assert_eq!(open.params["id"], format!("{HOME}/service/shop/web"));
        assert_eq!(rules[2].host, None);
    }
}
