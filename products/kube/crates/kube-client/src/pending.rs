use std::ops::Add;

use serde::Deserialize;

use crate::address::{Namespace, Path, Resource, Scope};
use crate::client::Client;
use crate::error::Error;
use crate::model::Texts;
use crate::ownership::POD_TEMPLATE_HASH;
use crate::pages::{Objects, Placed};
use crate::quantity;
use crate::scalers::{RawCondition, found};
use crate::source::without_logins;
use crate::status::PodStatus;
use crate::table::{Head, RawHead, Row};

const PODS: Resource = Resource::new("", "v1", "pods");
const PENDING: &str = "Pending";
const ONLY_PENDING: &str = "status.phase=Pending";
const SCHEDULED: &str = "PodScheduled";
const ALWAYS: &str = "Always";
const CPU: &str = "cpu";
const MEMORY: &str = "memory";
const WORD_CAP: usize = 64;
const TEXT_CAP: usize = 512;

#[derive(Clone, Debug, PartialEq)]
pub struct PendingPods {
    pub pods: Vec<PendingPod>,
    pub cut: bool,
    pub closed: Vec<Namespace>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PendingPod {
    pub pod: Row,
    pub wait: Wait,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Wait {
    pub state: WaitState,
    pub reason: String,
    pub text: Option<String>,
    pub cpu: Option<f64>,
    pub memory: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WaitState {
    Unscheduled,
    Failed,
    Image,
    Waiting,
}

impl WaitState {
    pub const ALL: [Self; 4] = [Self::Unscheduled, Self::Waiting, Self::Image, Self::Failed];

    pub fn key(self) -> &'static str {
        match self {
            Self::Unscheduled => "unscheduled",
            Self::Failed => "failed",
            Self::Image => "image",
            Self::Waiting => "waiting",
        }
    }

    fn of(reason: &str) -> Self {
        match PodStatus::of(reason, None) {
            PodStatus::Image => Self::Image,
            PodStatus::Crashing | PodStatus::OutOfMemory | PodStatus::Failed => Self::Failed,
            _ => Self::Waiting,
        }
    }
}

#[derive(Deserialize)]
struct RawPending {
    metadata: Option<RawHead>,
    spec: Option<RawSpec>,
    status: Option<RawStatus>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSpec {
    node_name: Option<String>,
    containers: Option<Vec<RawContainer>>,
    init_containers: Option<Vec<RawContainer>>,
    resources: Option<RawResources>,
    overhead: Option<Texts>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawContainer {
    resources: Option<RawResources>,
    restart_policy: Option<String>,
}

#[derive(Deserialize)]
struct RawResources {
    requests: Option<Texts>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStatus {
    conditions: Option<Vec<RawCondition>>,
    init_container_statuses: Option<Vec<RawSeat>>,
    container_statuses: Option<Vec<RawSeat>>,
}

#[derive(Deserialize)]
struct RawSeat {
    state: Option<RawState>,
}

#[derive(Deserialize)]
struct RawState {
    waiting: Option<RawWaiting>,
    terminated: Option<RawEnd>,
}

#[derive(Deserialize)]
struct RawWaiting {
    reason: Option<String>,
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEnd {
    reason: Option<String>,
    exit_code: Option<i64>,
}

struct Told {
    state: WaitState,
    reason: Option<String>,
    text: Option<String>,
}

impl Placed for RawPending {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Client {
    pub async fn pending_pods(&self, scope: &Scope, most: usize) -> Result<PendingPods, Error> {
        let found = self
            .wire
            .capped(
                scope,
                |namespace| Path::of(PODS, namespace).fields(ONLY_PENDING),
                &mut Objects(RawPending::read),
                most,
            )
            .await?;
        Ok(PendingPods {
            pods: found.items,
            cut: found.cut,
            closed: found.closed,
        })
    }
}

impl RawPending {
    fn read(self) -> PendingPod {
        let spec = self.spec.unwrap_or_default();
        let (cpu, memory) = (spec.requested(CPU), spec.requested(MEMORY));
        let is_placed = spec.node_name.is_some_and(|node| !node.is_empty());
        let Told {
            state,
            reason,
            text,
        } = self.status.unwrap_or_default().told(is_placed);
        let mut metadata = self.metadata.unwrap_or_default();
        let hash = metadata
            .labels
            .take()
            .and_then(|mut labels| labels.remove(POD_TEMPLATE_HASH));
        let Head {
            uid,
            name,
            object,
            namespace,
            owner,
            created_at,
            mut room,
        } = metadata.read(true);
        let labels = hash
            .map(|hash| (POD_TEMPLATE_HASH.to_owned(), room.text(&hash, WORD_CAP)))
            .into_iter()
            .collect();
        let reason = room.text(&reason.unwrap_or_default(), WORD_CAP);
        let text = room.text(&without_logins(&text.unwrap_or_default()), TEXT_CAP);
        PendingPod {
            pod: Row {
                uid,
                name,
                object,
                namespace,
                owner,
                labels,
                created_at,
                cells: Vec::new(),
            },
            wait: Wait {
                state,
                reason: if reason.is_empty() {
                    PENDING.to_owned()
                } else {
                    reason
                },
                text: (!text.is_empty()).then_some(text),
                cpu,
                memory,
            },
        }
    }
}

impl RawStatus {
    fn told(self, is_placed: bool) -> Told {
        if !is_placed {
            let conditions = self.conditions.unwrap_or_default();
            let refused = found(&conditions, SCHEDULED).filter(|told| !told.holds());
            return Told {
                state: WaitState::Unscheduled,
                reason: refused.and_then(|told| told.reason.clone()),
                text: refused.and_then(|told| told.message.clone()),
            };
        }
        self.init_container_statuses
            .into_iter()
            .chain(self.container_statuses)
            .flatten()
            .filter_map(|seat| seat.state?.told())
            .min_by_key(|told| told.state)
            .unwrap_or(Told {
                state: WaitState::Waiting,
                reason: None,
                text: None,
            })
    }
}

impl RawState {
    fn told(self) -> Option<Told> {
        if let Some(end) = self.terminated {
            return (end.exit_code != Some(0)).then_some(Told {
                state: WaitState::Failed,
                reason: end.reason,
                text: None,
            });
        }
        let RawWaiting { reason, message } = self.waiting?;
        Some(Told {
            state: WaitState::of(reason.as_deref().unwrap_or_default()),
            reason,
            text: message,
        })
    }
}

impl RawSpec {
    fn requested(&self, resource: &str) -> Option<f64> {
        let amount = |amounts: Option<&Texts>| {
            amounts?
                .get(resource)
                .and_then(|text| quantity::parse(text))
        };
        let asked = |resources: Option<&RawResources>| amount(resources?.requests.as_ref());
        let main = self
            .containers
            .iter()
            .flatten()
            .filter_map(|container| asked(container.resources.as_ref()))
            .reduce(f64::add);
        let (mut beside, mut peak) = (None, None);
        for container in self.init_containers.iter().flatten() {
            let running = joined(beside, asked(container.resources.as_ref()), f64::add);
            if container.restart_policy.as_deref() == Some(ALWAYS) {
                beside = running;
            }
            peak = joined(peak, running, f64::max);
        }
        let all = joined(joined(main, beside, f64::add), peak, f64::max);
        let whole = asked(self.resources.as_ref()).or(all);
        joined(whole, amount(self.overhead.as_ref()), f64::add)
    }
}

fn joined(one: Option<f64>, other: Option<f64>, join: fn(f64, f64) -> f64) -> Option<f64> {
    one.into_iter().chain(other).reduce(join)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn read(spec: Value, status: Value) -> Wait {
        let pod = json!({
            "metadata": { "name": "web", "namespace": "shop", "uid": "u" },
            "spec": spec,
            "status": status,
        });
        serde_json::from_value::<RawPending>(pod)
            .unwrap()
            .read()
            .wait
    }

    fn told(spec: Value, status: Value) -> (WaitState, String, Option<String>) {
        let wait = read(spec, status);
        (wait.state, wait.reason, wait.text)
    }

    #[test]
    fn a_pod_says_what_it_waits_for_and_the_worst_of_its_containers_speaks() {
        let on = || json!({ "nodeName": "eu-1" });
        let waiting = |reason: &str| json!({ "state": { "waiting": { "reason": reason, "message": "why\nso" } } });
        let ended = |code: i64| json!({ "state": { "terminated": { "reason": "Error", "exitCode": code, "message": "hunter2" } } });
        let condition = |status: &str| {
            json!({ "conditions": [{
                "type": "PodScheduled", "status": status, "reason": "Unschedulable",
                "message": "0/3 nodes are available:\n3 Insufficient cpu.",
            }] })
        };
        let some = |text: &str| Some(text.to_owned());
        for (spec, status, state, reason, text) in [
            (
                json!({}),
                condition("False"),
                WaitState::Unscheduled,
                "Unschedulable",
                some("0/3 nodes are available: 3 Insufficient cpu."),
            ),
            (
                json!({ "nodeName": "" }),
                json!({}),
                WaitState::Unscheduled,
                "Pending",
                None,
            ),
            (on(), condition("True"), WaitState::Waiting, "Pending", None),
            (
                on(),
                json!({ "containerStatuses": [waiting("ContainerCreating")] }),
                WaitState::Waiting,
                "ContainerCreating",
                some("why so"),
            ),
            (
                on(),
                json!({ "containerStatuses": [waiting("ContainerCreating"), waiting("ImagePullBackOff")] }),
                WaitState::Image,
                "ImagePullBackOff",
                some("why so"),
            ),
            (
                on(),
                json!({ "initContainerStatuses": [ended(0), waiting("CrashLoopBackOff")],
                        "containerStatuses": [waiting("PodInitializing"), waiting("ErrImagePull")] }),
                WaitState::Failed,
                "CrashLoopBackOff",
                some("why so"),
            ),
            (
                on(),
                json!({ "initContainerStatuses": [ended(1)] }),
                WaitState::Failed,
                "Error",
                None,
            ),
        ] {
            let said = told(spec, status.clone());
            assert_eq!(said, (state, reason.to_owned(), text), "{status}");
        }
    }

    #[test]
    fn requests_are_added_the_way_the_scheduler_does() {
        let asks = |cpu: &str| json!({ "resources": { "requests": { "cpu": cpu } } });
        let beside = |cpu: &str| {
            let mut container = asks(cpu);
            container["restartPolicy"] = json!("Always");
            container
        };
        for (spec, cpu) in [
            (json!({}), None),
            (json!({ "containers": [{}, { "resources": {} }] }), None),
            (
                json!({ "containers": [asks("250m"), {}, asks("1")] }),
                Some(1.25),
            ),
            (
                json!({ "containers": [asks("1")], "initContainers": [asks("500m"), asks("2")] }),
                Some(2.0),
            ),
            (
                json!({ "containers": [asks("1")], "initContainers": [beside("500m"), asks("250m")] }),
                Some(1.5),
            ),
            (
                json!({ "containers": [asks("1")], "initContainers": [asks("2"), beside("500m"), asks("2")] }),
                Some(2.5),
            ),
            (
                json!({ "containers": [asks("1")], "overhead": { "cpu": "250m" } }),
                Some(1.25),
            ),
            (
                json!({ "containers": [asks("1")], "resources": { "requests": { "cpu": "4" } } }),
                Some(4.0),
            ),
        ] {
            assert_eq!(read(spec.clone(), json!({})).cpu, cpu, "{spec}");
        }
        let memory =
            json!({ "containers": [{ "resources": { "requests": { "memory": "128Mi" } } }] });
        let wait = read(memory, json!({}));
        assert_eq!((wait.cpu, wait.memory), (None, Some(134_217_728.0)));
    }
}
