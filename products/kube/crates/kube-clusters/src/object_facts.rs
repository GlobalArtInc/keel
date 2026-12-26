use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel_kube_client::catalog;
use keel_kube_client::ownership::{POD_TEMPLATE_HASH, Parent};
use keel_kube_client::status::{self, Trouble};
use keel_kube_client::{Container, ContainerState, Ended, Namespace, Object, ObjectName, Pod, Row};

use crate::api::CLUSTER_PARAM;
use crate::object_place::ObjectAddress;
use crate::workload_page::{clean, label};

pub(crate) const PARTS_CAP: usize = 100;
pub(crate) const POD: &str = "pod";
pub(crate) const SERVICE: &str = "service";
pub(crate) const CONFIG_MAP: &str = "config_map";
pub(crate) const INGRESS: &str = "ingress";
const NODE: &str = "node";
const KEYS_CAP: usize = 1000;
const RULES_CAP: usize = 500;
const WORDS_CAP: usize = 32;
const EXTERNAL_NAME: &str = "ExternalName";
const NONE: &str = "None";
const NODE_LOST: &str = "NodeLost";
const EVERY_PATH: &str = "/";
const GETTING_READY: [&str; 3] = ["", "ContainerCreating", "PodInitializing"];
const CONFIG_MIRROR: &str = "/metadata/annotations/kubernetes.io~1config.mirror";
const FLUX_MARKS: [&str; 2] = ["kustomize.toolkit.fluxcd.io", "helm.toolkit.fluxcd.io"];
const ARGO_MARK: &str = "/metadata/annotations/argocd.argoproj.io~1tracking-id";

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

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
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
    last_end: Option<EndView>,
    init: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectContainerEnd")]
struct EndView {
    reason: Option<String>,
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

fn word(value: &Value, path: &str) -> Option<String> {
    text(value, path).map(label).filter(|word| !word.is_empty())
}

fn phrase(value: &Value, path: &str) -> Option<String> {
    text(value, path)
        .map(clean)
        .filter(|phrase| !phrase.is_empty())
}

fn joined<'v>(words: impl Iterator<Item = &'v str>) -> Option<String> {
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

    fn object(address: &ObjectAddress) -> Self {
        Self {
            screen: crate::object_page::GET,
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

    fn mono(key: &'static str, value: String) -> Self {
        Self {
            mono: true,
            ..Self::new(key, value)
        }
    }
}

pub(crate) fn pod(object: &Object) -> Pod {
    let (value, status) = (object.value(), status_of(object));
    let created_at = moment(value, "/metadata/creationTimestamp");
    let since = |kind: &str, reason: Option<&str>| {
        let condition = parts(status, "/conditions").find(|condition| {
            text(condition, "/type") == Some(kind)
                && text(condition, "/status") == Some("False")
                && (reason.is_none() || text(condition, "/reason") == reason)
        })?;
        moment(condition, "/lastTransitionTime").or(created_at)
    };
    let containers: Vec<Container> = [
        ("/spec/initContainers", "/initContainerStatuses", true),
        ("/spec/containers", "/containerStatuses", false),
    ]
    .into_iter()
    .flat_map(|(listed, said, init)| {
        parts(value, listed)
            .take(PARTS_CAP)
            .map(|own| container(own, said_of(status, said, own), init))
            .collect::<Vec<_>>()
    })
    .collect();
    Pod {
        namespace: object
            .namespace()
            .map_or_else(String::new, ToString::to_string),
        name: object.name().to_string(),
        uid: object.uid().unwrap_or_default().to_owned(),
        phase: word(status, "/phase").unwrap_or_default(),
        node: word(value, "/spec/nodeName"),
        ready: parts(status, "/conditions").any(|condition| {
            text(condition, "/type") == Some("Ready") && text(condition, "/status") == Some("True")
        }),
        closing: text(value, "/metadata/deletionTimestamp").is_some(),
        current: true,
        unready_since: since("Ready", None),
        no_room_since: since("PodScheduled", Some("Unschedulable")),
        restarts: containers.iter().fold(0, |sum: i32, container| {
            sum.saturating_add(container.restarts)
        }),
        created_at,
        containers,
    }
}

fn said_of<'v>(status: &'v Value, list: &str, own: &Value) -> &'v Value {
    parts(status, list)
        .take(PARTS_CAP)
        .find(|said| said["name"] == own["name"])
        .unwrap_or(&Value::Null)
}

fn container(own: &Value, said: &Value, init: bool) -> Container {
    let state = if let Some(ended) = ended(said, "/state/terminated") {
        ContainerState::Ended(ended)
    } else if said.pointer("/state/running").is_some() {
        ContainerState::Running {
            since: moment(said, "/state/running/startedAt"),
        }
    } else {
        ContainerState::Waiting {
            reason: word(said, "/state/waiting/reason").unwrap_or_default(),
            text: phrase(said, "/state/waiting/message").unwrap_or_default(),
        }
    };
    let restarts = said["restartCount"].as_i64().unwrap_or_default().max(0);
    Container {
        name: word(own, "/name").unwrap_or_default(),
        image: phrase(own, "/image").unwrap_or_default(),
        init,
        ready: said["ready"] == true,
        started: said["started"] == true,
        restarts: i32::try_from(restarts).unwrap_or(i32::MAX),
        state,
        last_end: ended(said, "/lastState/terminated"),
    }
}

fn ended(said: &Value, path: &str) -> Option<Ended> {
    let ended = said.pointer(path).filter(|ended| ended.is_object())?;
    Some(Ended {
        reason: word(ended, "/reason").unwrap_or_default(),
        code: ended["exitCode"]
            .as_i64()
            .and_then(|code| i32::try_from(code).ok())
            .unwrap_or(-1),
        at: moment(ended, "/finishedAt"),
    })
}

impl StatusView {
    pub(crate) fn of_pod(pod: &Pod, object: &Object, now: DateTime<Utc>) -> Self {
        let said = |key, tone, text: Option<String>| Self {
            key,
            tone,
            text: text.filter(|text| !text.is_empty()),
        };
        let phase = pod.phase.as_str();
        let reason = word(status_of(object), "/reason");
        if pod.closing {
            let key = if reason.as_deref() == Some(NODE_LOST) {
                "unknown"
            } else {
                "stopping"
            };
            return said(key, Tone::Neutral, None);
        }
        if phase == "Succeeded" {
            return said("finished", Tone::Neutral, None);
        }
        match status::trouble(pod, now) {
            Some(Trouble::OutOfMemory) => return said("out_of_memory", Tone::Danger, None),
            Some(Trouble::CrashLoop) => return said("crashing", Tone::Danger, None),
            Some(Trouble::ImagePull) => return said("image", Tone::Danger, None),
            Some(Trouble::ContainerConfig { text, .. }) => {
                return said("failed", Tone::Danger, Some(text));
            }
            Some(Trouble::NoRoom | Trouble::Probe) | None => {}
        }
        if phase == "Failed" {
            return said("failed", Tone::Danger, reason.or_else(|| broken(pod)));
        }
        if let Some(reason) = broken(pod) {
            return said("failed", Tone::Danger, Some(reason));
        }
        match phase {
            "Running" if pod.ready => said("running", Tone::Success, None),
            "Running" => said("not_ready", Tone::Warning, None),
            "Pending" => said("starting", Tone::Warning, None),
            _ => said("unknown", Tone::Neutral, None),
        }
    }
}

fn broken(pod: &Pod) -> Option<String> {
    pod.containers
        .iter()
        .filter(|container| !container.ready)
        .find_map(|container| match &container.state {
            ContainerState::Waiting { reason, .. } => {
                (!GETTING_READY.contains(&reason.as_str())).then(|| reason.clone())
            }
            ContainerState::Ended(ended) => (ended.code != 0).then(|| ended.reason.clone()),
            ContainerState::Running { .. } => None,
        })
}

impl ContainerView {
    fn of(container: &Container) -> Self {
        let filled = |reason: &String| Some(reason.clone()).filter(|reason| !reason.is_empty());
        let (status, reason) = match &container.state {
            ContainerState::Waiting { reason, .. } => ("waiting", filled(reason)),
            ContainerState::Running { .. } => ("running", None),
            ContainerState::Ended(ended) => ("ended", filled(&ended.reason)),
        };
        Self {
            name: container.name.clone(),
            image: container.image.clone(),
            ready: container.ready,
            restarts: container.restarts,
            status,
            reason,
            last_end: container.last_end.as_ref().map(|ended| EndView {
                reason: filled(&ended.reason),
                code: ended.code,
                at: ended.at,
            }),
            init: container.init,
        }
    }
}

pub(crate) fn events_uid(object: &Object) -> Option<&str> {
    text(object.value(), CONFIG_MIRROR).or_else(|| object.uid())
}

pub(crate) fn parent(object: &Object) -> Option<Parent> {
    let raw = parts(object.value(), "/metadata/ownerReferences")
        .find(|owner| owner["controller"] == true)?;
    let version = text(raw, "/apiVersion")?;
    let group = version.split_once('/').map_or("", |(group, _)| group);
    let (kind, name) = (text(raw, "/kind")?, text(raw, "/name")?);
    if [group, kind, name].iter().any(|text| label(text) != **text) {
        return None;
    }
    Some(Parent {
        group: group.to_owned(),
        kind: kind.to_owned(),
        name: ObjectName::parse(name).ok()?,
        uid: text(raw, "/uid").unwrap_or_default().to_owned(),
    })
}

pub(crate) fn seat(object: &Object, owner: Parent) -> Row {
    let hash = object.value()["metadata"]["labels"][POD_TEMPLATE_HASH].as_str();
    Row {
        uid: object.uid().unwrap_or_default().to_owned(),
        name: object.name().to_string(),
        object: Some(object.name().clone()),
        namespace: object.namespace().cloned(),
        owner: Some(owner),
        labels: hash
            .map(|hash| (POD_TEMPLATE_HASH.to_owned(), hash.to_owned()))
            .into_iter()
            .collect(),
        created_at: None,
        cells: Vec::new(),
    }
}

pub(crate) fn managed(object: &Object) -> Option<ManagedView> {
    let labels = &object.value()["metadata"]["labels"];
    let mark = |group: &str, part: &str| {
        labels[format!("{group}/{part}")]
            .as_str()
            .map(label)
            .filter(|mark| !mark.is_empty())
    };
    let flux = FLUX_MARKS.iter().find_map(|group| {
        Some(ManagedView {
            by: "flux",
            name: mark(group, "name")?,
            namespace: mark(group, "namespace"),
        })
    });
    flux.or_else(|| {
        let application = text(object.value(), ARGO_MARK)?.split(':').next()?;
        let (namespace, name) = match application.split_once('_') {
            Some((namespace, name)) => (Some(label(namespace)), label(name)),
            None => (None, label(application)),
        };
        (!name.is_empty()).then_some(ManagedView {
            by: "argo",
            name,
            namespace,
        })
    })
}

pub(crate) fn conditions(object: &Object) -> Vec<ConditionView> {
    parts(status_of(object), "/conditions")
        .take(PARTS_CAP)
        .filter_map(|condition| {
            Some(ConditionView {
                r#type: word(condition, "/type")?,
                status: word(condition, "/status").unwrap_or_default(),
                reason: word(condition, "/reason"),
                message: phrase(condition, "/message"),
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
        .filter_map(|(name, value)| {
            Some(LabelView {
                name: label(name),
                value: label(value.as_str()?),
            })
        })
        .collect()
}

pub(crate) fn has_pods(object: &Object) -> bool {
    let spec = &object.value()["spec"];
    spec["type"] != EXTERNAL_NAME
        && spec["selector"]
            .as_object()
            .is_some_and(|selector| !selector.is_empty())
}

impl Facts {
    pub(crate) fn of_pod(address: &ObjectAddress, object: &Object, pod: &Pod) -> Self {
        let (value, status) = (object.value(), status_of(object));
        let node = pod.node.clone().map(|node| FactView {
            open: neighbour(address, NODE, None, &node).map(|node| Opening::object(&node)),
            ..FactView::new("kube.object.fact.node", node)
        });
        let facts = [
            node,
            word(status, "/podIP").map(|ip| FactView::mono("kube.object.fact.pod_address", ip)),
            word(value, "/spec/serviceAccountName")
                .map(|name| FactView::new("kube.object.fact.service_account", name)),
            word(value, "/spec/restartPolicy")
                .map(|policy| FactView::new("kube.object.fact.restart_policy", policy)),
            word(status, "/qosClass").map(|class| FactView::new("kube.object.fact.quality", class)),
        ];
        Self {
            facts: facts.into_iter().flatten().collect(),
            containers: pod.containers.iter().map(ContainerView::of).collect(),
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
                    KeyView {
                        name: label(name),
                        bytes: if binary { unpacked(value) } else { value.len() },
                        binary,
                    }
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
            protocol: word(port, "/protocol").unwrap_or_else(|| "TCP".to_owned()),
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

    fn state(phase: &str, ready: bool, state: Value) -> Value {
        json!({
            "spec": { "containers": [{ "name": "app", "image": "shop/app:1" }] },
            "status": {
                "phase": phase,
                "conditions": [{ "type": "Ready", "status": if ready { "True" } else { "False" } }],
                "containerStatuses": [{ "name": "app", "ready": ready, "restartCount": 2, "state": state }],
            },
        })
    }

    #[test]
    fn the_state_of_a_pod_is_one_of_ten_words_and_a_strange_reason_is_told() {
        let waiting = |reason: &str| json!({ "waiting": { "reason": reason } });
        let ended = |reason: &str, code: i32| json!({ "terminated": { "reason": reason, "exitCode": code } });
        let running = || json!({ "running": {} });
        let mut closing = state("Running", true, running());
        closing["metadata"] = json!({ "deletionTimestamp": "2026-12-26T10:00:00Z" });
        let mut lost = closing.clone();
        lost["status"]["reason"] = json!("NodeLost");
        let mut evicted = state("Failed", false, running());
        evicted["status"]["reason"] = json!("Evicted\u{202e}");
        for (value, key, text) in [
            (state("Running", true, running()), "running", None),
            (state("Running", false, running()), "not_ready", None),
            (
                state("Running", false, ended("Completed", 0)),
                "not_ready",
                None,
            ),
            (
                state("Running", false, ended("Error", 1)),
                "failed",
                Some("Error"),
            ),
            (
                state("Pending", false, waiting("ContainerCreating")),
                "starting",
                None,
            ),
            (
                state("Pending", false, waiting("ErrImagePull")),
                "image",
                None,
            ),
            (
                state("Pending", false, waiting("Weird")),
                "failed",
                Some("Weird"),
            ),
            (
                state("Running", false, waiting("CrashLoopBackOff")),
                "crashing",
                None,
            ),
            (
                state("Failed", false, ended("OOMKilled", 137)),
                "out_of_memory",
                None,
            ),
            (
                state("Succeeded", false, ended("Completed", 0)),
                "finished",
                None,
            ),
            (evicted, "failed", Some("Evicted")),
            (closing, "stopping", None),
            (lost, "unknown", None),
            (json!({}), "unknown", None),
        ] {
            let object = live(value.clone());
            let shown = StatusView::of_pod(&pod(&object), &object, Utc::now());
            assert_eq!((shown.key, shown.text.as_deref()), (key, text), "{value}");
        }
    }

    #[test]
    fn a_container_that_has_not_been_started_is_shown_from_the_order_for_it() {
        let object = live(json!({ "spec": {
            "initContainers": [{ "name": "migrate", "image": "shop/migrate:1" }],
            "containers": [{ "name": "app", "image": "shop/app:1" }],
        } }));
        let found = pod(&object);
        let shown: Vec<ContainerView> = found.containers.iter().map(ContainerView::of).collect();
        let names: Vec<_> = shown
            .iter()
            .map(|own| (own.name.as_str(), own.init))
            .collect();
        assert_eq!(names, [("migrate", true), ("app", false)]);
        assert_eq!((shown[1].status, &shown[1].reason), ("waiting", &None));
        assert_eq!(shown[1].image, "shop/app:1");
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
    fn a_manager_is_read_from_the_marks_of_flux_and_argo_cd() {
        let of = |metadata: Value| managed(&live(json!({ "metadata": metadata })));
        let view = |by, name: &str, namespace: Option<&str>| {
            Some(ManagedView {
                by,
                name: name.to_owned(),
                namespace: namespace.map(str::to_owned),
            })
        };
        assert_eq!(of(json!({})), None);
        let flux = json!({ "labels": {
            "kustomize.toolkit.fluxcd.io/name": "apps",
            "kustomize.toolkit.fluxcd.io/namespace": "flux-system",
        } });
        assert_eq!(of(flux), view("flux", "apps", Some("flux-system")));
        let argo =
            |mark: &str| of(json!({ "annotations": { "argocd.argoproj.io/tracking-id": mark } }));
        assert_eq!(argo("shop:/Service:shop/web"), view("argo", "shop", None));
        assert_eq!(
            argo("team_shop:/Service:shop/web"),
            view("argo", "shop", Some("team"))
        );
        assert_eq!(argo(":/Service:shop/web"), None);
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
