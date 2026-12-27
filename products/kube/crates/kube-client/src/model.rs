use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde::de::IgnoredAny;

use crate::address::{Name, Namespace, ObjectKind, ObjectName, Resource, group_of};
use crate::catalog::{self, KINDS};
use crate::events::{ListedEvent, Origin};
use crate::history::NUMBER;
use crate::objects::Object;
use crate::ownership::{self, Owner};
use crate::pages::Placed;
use crate::quantity;
use crate::source::without_logins;
use crate::status::Facts;

pub(crate) const ROLE_LABEL: &str = "node-role.kubernetes.io/";
pub(crate) const ALWAYS: &str = "Always";
const TEMPLATE_GENERATION: &str = "deprecated.daemonset.template.generation";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Deployment,
    StatefulSet,
    DaemonSet,
    Job,
    CronJob,
}

impl Kind {
    pub const ALL: [Self; 5] = [
        Self::Deployment,
        Self::StatefulSet,
        Self::DaemonSet,
        Self::Job,
        Self::CronJob,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deployment => "Deployment",
            Self::StatefulSet => "StatefulSet",
            Self::DaemonSet => "DaemonSet",
            Self::Job => "Job",
            Self::CronJob => "CronJob",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    pub(crate) fn resource(self) -> Resource {
        match self {
            Self::Deployment => Resource::new("apps", "v1", "deployments"),
            Self::StatefulSet => Resource::new("apps", "v1", "statefulsets"),
            Self::DaemonSet => Resource::new("apps", "v1", "daemonsets"),
            Self::Job => Resource::new("batch", "v1", "jobs"),
            Self::CronJob => Resource::new("batch", "v1", "cronjobs"),
        }
    }

    pub(crate) fn api_version(self) -> String {
        let resource = self.resource();
        format!("{}/{}", resource.group, resource.version)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    Workload(Kind, Name),
    Pod(Name),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamespaceEntry {
    pub name: String,
    pub closing: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub name: String,
    pub ready: bool,
    pub unready_since: Option<DateTime<Utc>>,
    pub cordoned: bool,
    pub roles: Vec<String>,
    pub version: String,
    pub cpu: Option<f64>,
    pub memory: Option<i64>,
    pub pods: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workload {
    pub kind: Kind,
    pub namespace: String,
    pub name: String,
    pub uid: String,
    pub wanted: i32,
    pub ready: i32,
    pub images: Vec<String>,
    pub image_updater: bool,
    pub created_at: Option<DateTime<Utc>>,
    pub changed_at: Option<DateTime<Utc>>,
    pub(crate) selector: Option<String>,
    pub(crate) marked: Option<Owner>,
    pub(crate) revision: Option<String>,
    pub(crate) facts: Facts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pod {
    pub namespace: String,
    pub name: String,
    pub uid: String,
    pub phase: String,
    pub node: Option<String>,
    pub ready: bool,
    pub closing: bool,
    pub current: bool,
    pub unready_since: Option<DateTime<Utc>>,
    pub no_room_since: Option<DateTime<Utc>>,
    pub restarts: i32,
    pub created_at: Option<DateTime<Utc>>,
    pub containers: Vec<Container>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunningPods {
    pub total: usize,
    pub by_node: BTreeMap<String, usize>,
    pub by_namespace: BTreeMap<Namespace, usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    pub image: String,
    pub init: bool,
    pub ready: bool,
    pub started: bool,
    pub restarts: i32,
    pub state: ContainerState,
    pub last_end: Option<Ended>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContainerState {
    Waiting { reason: String, text: String },
    Running { since: Option<DateTime<Utc>> },
    Ended(Ended),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub reason: String,
    pub code: i32,
    pub at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: String,
    pub name: String,
    pub namespace: Option<String>,
    pub warning: bool,
    pub reason: String,
    pub text: String,
    pub count: i32,
    pub first_at: Option<DateTime<Utc>>,
    pub last_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
pub(crate) struct Page<T> {
    pub kind: Option<String>,
    pub metadata: Option<PageMeta>,
    pub items: Option<Vec<T>>,
}

#[derive(Deserialize)]
pub(crate) struct PageMeta {
    pub r#continue: Option<String>,
}

pub(crate) type Texts = BTreeMap<String, String>;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Meta {
    pub name: String,
    #[serde(default)]
    pub namespace: String,
    #[serde(default)]
    pub uid: String,
    pub labels: Option<Texts>,
    pub annotations: Option<Texts>,
    pub generation: Option<i64>,
    pub creation_timestamp: Option<DateTime<Utc>>,
    pub deletion_timestamp: Option<DateTime<Utc>>,
    pub owner_references: Option<Vec<OwnerReference>>,
    managed_fields: Option<Vec<ManagedField>>,
}

#[derive(Clone, Deserialize)]
pub(crate) struct OwnerReference {
    pub uid: String,
    pub controller: Option<bool>,
}

#[derive(Clone, Deserialize)]
struct ManagedField {
    manager: Option<String>,
    subresource: Option<String>,
    time: Option<DateTime<Utc>>,
}

impl Placed for Meta {
    fn home(&self) -> Option<&str> {
        Some(&self.namespace)
    }
}

impl Placed for Entry {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Placed for Named {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Placed for RawNode {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Placed for RawWorkload {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Placed for RawPod {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Placed for RawEvent {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Meta {
    pub(crate) fn label(&self, key: &str) -> Option<&str> {
        self.labels.as_ref()?.get(key).map(String::as_str)
    }

    pub(crate) fn annotation(&self, key: &str) -> Option<&str> {
        self.annotations.as_ref()?.get(key).map(String::as_str)
    }

    pub(crate) fn controlled_by(&self, uid: &str) -> bool {
        !uid.is_empty()
            && self
                .owner_references
                .iter()
                .flatten()
                .any(|owner| owner.controller == Some(true) && owner.uid == uid)
    }

    fn changed_at(&self) -> Option<DateTime<Utc>> {
        self.managed_fields
            .iter()
            .flatten()
            .filter(|field| {
                field.subresource.as_deref() != Some("status") && field.manager.is_some()
            })
            .filter_map(|field| field.time)
            .max()
            .or(self.creation_timestamp)
    }
}

#[derive(Deserialize)]
pub(crate) struct Entry {
    pub metadata: Meta,
}

#[derive(Deserialize)]
pub(crate) struct Named {
    pub metadata: Meta,
    pub status: Option<Phase>,
}

#[derive(Deserialize)]
pub(crate) struct Phase {
    phase: Option<String>,
}

impl From<Named> for NamespaceEntry {
    fn from(named: Named) -> Self {
        Self {
            closing: named.status.and_then(|status| status.phase).as_deref() == Some("Terminating"),
            name: named.metadata.name,
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Condition {
    pub r#type: String,
    pub status: String,
    pub reason: Option<String>,
    last_transition_time: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
pub(crate) struct RawNode {
    metadata: Meta,
    spec: Option<NodeSpec>,
    status: Option<NodeStatus>,
}

#[derive(Deserialize)]
struct NodeSpec {
    unschedulable: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeStatus {
    allocatable: Option<Texts>,
    conditions: Option<Vec<Condition>>,
    node_info: Option<NodeInfo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeInfo {
    kubelet_version: Option<String>,
}

impl From<RawNode> for Node {
    fn from(raw: RawNode) -> Self {
        let status = raw.status.unwrap_or_default();
        let amount = |key: &str| status.allocatable.as_ref().and_then(|room| room.get(key));
        Self {
            ready: holds(status.conditions.as_deref(), "Ready"),
            unready_since: status
                .conditions
                .iter()
                .flatten()
                .find(|condition| condition.r#type == "Ready" && condition.status != "True")
                .and_then(|condition| condition.last_transition_time),
            cordoned: raw.spec.and_then(|spec| spec.unschedulable) == Some(true),
            roles: raw
                .metadata
                .labels
                .iter()
                .flatten()
                .filter_map(|(key, _)| key.strip_prefix(ROLE_LABEL))
                .map(str::to_owned)
                .collect(),
            cpu: amount("cpu").and_then(|text| quantity::parse(text)),
            memory: amount("memory").and_then(|text| quantity::whole(text)),
            pods: amount("pods").and_then(|text| quantity::whole(text)),
            version: status
                .node_info
                .and_then(|info| info.kubelet_version)
                .unwrap_or_default(),
            name: raw.metadata.name,
        }
    }
}

pub(crate) fn holds(conditions: Option<&[Condition]>, kind: &str) -> bool {
    conditions
        .unwrap_or_default()
        .iter()
        .any(|condition| condition.r#type == kind && condition.status == "True")
}

#[derive(Deserialize)]
pub(crate) struct RawWorkload {
    pub metadata: Meta,
    spec: Option<Spec>,
    status: Option<Status>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Spec {
    pub replicas: Option<i64>,
    pub completions: Option<i64>,
    pub suspend: Option<bool>,
    pub update_strategy: Option<UpdateStrategy>,
    selector: Option<Selector>,
    template: Option<Template>,
    job_template: Option<JobTemplate>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateStrategy {
    pub r#type: Option<String>,
    pub rolling_update: Option<RollingUpdate>,
}

#[derive(Deserialize)]
pub(crate) struct RollingUpdate {
    pub partition: Option<i64>,
}

#[derive(Deserialize)]
struct JobTemplate {
    spec: Option<JobTemplateSpec>,
}

#[derive(Deserialize)]
struct JobTemplateSpec {
    template: Option<Template>,
}

#[derive(Deserialize)]
pub(crate) struct Template {
    spec: Option<TemplateSpec>,
}

#[derive(Deserialize)]
struct TemplateSpec {
    containers: Option<Vec<Image>>,
}

#[derive(Deserialize)]
struct Image {
    image: Option<String>,
}

impl Template {
    pub(crate) fn images(self) -> Vec<String> {
        let mut images = Vec::new();
        for container in self
            .spec
            .and_then(|spec| spec.containers)
            .unwrap_or_default()
        {
            if let Some(image) = container.image
                && !images.contains(&image)
            {
                images.push(image);
            }
        }
        images
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub observed_generation: Option<i64>,
    pub replicas: Option<i64>,
    pub ready_replicas: Option<i64>,
    pub updated_replicas: Option<i64>,
    pub current_revision: Option<String>,
    pub update_revision: Option<String>,
    pub desired_number_scheduled: Option<i64>,
    pub number_ready: Option<i64>,
    pub updated_number_scheduled: Option<i64>,
    pub succeeded: Option<i64>,
    pub active: Option<Active>,
    pub last_schedule_time: Option<DateTime<Utc>>,
    pub last_successful_time: Option<DateTime<Utc>>,
    pub conditions: Option<Vec<Condition>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum Active {
    Count(i64),
    Jobs(Vec<IgnoredAny>),
}

impl RawWorkload {
    pub(crate) fn read(self, kind: Kind) -> Workload {
        let spec = self.spec.unwrap_or_default();
        let status = self.status.unwrap_or_default();
        let facts = Facts::of(kind, self.metadata.generation, &spec, &status);
        let template = spec
            .template
            .or_else(|| spec.job_template?.spec?.template)
            .map(Template::images);
        let labels = self.metadata.labels.clone().unwrap_or_default();
        let annotations = self.metadata.annotations.clone().unwrap_or_default();
        Workload {
            kind,
            wanted: facts.wanted,
            ready: facts.ready,
            images: template.unwrap_or_default(),
            marked: ownership::marked(&labels, &annotations),
            revision: match kind {
                Kind::Deployment => annotations.get(NUMBER).cloned(),
                Kind::StatefulSet => status.update_revision,
                Kind::DaemonSet => annotations.get(TEMPLATE_GENERATION).cloned(),
                Kind::Job | Kind::CronJob => None,
            },
            image_updater: ownership::image_updater(&annotations),
            created_at: self.metadata.creation_timestamp,
            changed_at: self.metadata.changed_at(),
            selector: spec.selector.and_then(Selector::text),
            facts,
            namespace: self.metadata.namespace,
            name: self.metadata.name,
            uid: self.metadata.uid,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Selector {
    match_labels: Option<Texts>,
    match_expressions: Option<Vec<Expression>>,
}

#[derive(Deserialize)]
struct Expression {
    key: String,
    operator: String,
    values: Option<Vec<String>>,
}

impl Selector {
    fn text(self) -> Option<String> {
        let mut parts = Vec::new();
        for (key, value) in self.match_labels.unwrap_or_default() {
            if !is_word(&key) || !is_word(&value) {
                return None;
            }
            parts.push(format!("{key}={value}"));
        }
        for expression in self.match_expressions.unwrap_or_default() {
            let key = expression.key;
            let values = expression.values.unwrap_or_default();
            if !is_word(&key) || !values.iter().all(|value| is_word(value)) {
                return None;
            }
            parts.push(match expression.operator.as_str() {
                "In" if !values.is_empty() => format!("{key} in ({})", values.join(",")),
                "NotIn" if !values.is_empty() => format!("{key} notin ({})", values.join(",")),
                "Exists" => key,
                "DoesNotExist" => format!("!{key}"),
                _ => return None,
            });
        }
        (!parts.is_empty()).then(|| parts.join(","))
    }
}

pub(crate) fn chosen_by(labels: Texts) -> Option<String> {
    let selector = Selector {
        match_labels: Some(labels),
        match_expressions: None,
    };
    selector.text()
}

fn is_word(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/'))
}

#[derive(Deserialize)]
pub(crate) struct RawPod {
    pub metadata: Meta,
    spec: Option<PodSpec>,
    status: Option<PodStatus>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PodSpec {
    node_name: Option<String>,
    init_containers: Option<Vec<InitContainer>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitContainer {
    name: Option<String>,
    restart_policy: Option<String>,
}

impl PodSpec {
    fn beside(&self) -> BTreeSet<&str> {
        self.init_containers
            .iter()
            .flatten()
            .filter(|own| own.restart_policy.as_deref() == Some(ALWAYS))
            .filter_map(|own| own.name.as_deref())
            .collect()
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PodStatus {
    phase: Option<String>,
    conditions: Option<Vec<Condition>>,
    container_statuses: Option<Vec<ContainerStatus>>,
    init_container_statuses: Option<Vec<ContainerStatus>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContainerStatus {
    name: String,
    image: Option<String>,
    ready: Option<bool>,
    started: Option<bool>,
    restart_count: Option<i64>,
    state: Option<RawState>,
    last_state: Option<RawState>,
}

#[derive(Default, Deserialize)]
struct RawState {
    waiting: Option<RawWaiting>,
    running: Option<RawRunning>,
    terminated: Option<RawEnded>,
}

#[derive(Deserialize)]
struct RawWaiting {
    reason: Option<String>,
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRunning {
    started_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEnded {
    reason: Option<String>,
    exit_code: Option<i64>,
    finished_at: Option<DateTime<Utc>>,
}

impl From<RawEnded> for Ended {
    fn from(raw: RawEnded) -> Self {
        Self {
            reason: raw.reason.unwrap_or_default(),
            code: raw
                .exit_code
                .and_then(|code| i32::try_from(code).ok())
                .unwrap_or(-1),
            at: raw.finished_at,
        }
    }
}

impl ContainerStatus {
    fn read(self, init: bool, say: impl Fn(&str) -> String) -> Container {
        let state = self.state.unwrap_or_default();
        Container {
            name: self.name,
            image: self.image.unwrap_or_default(),
            init,
            ready: self.ready == Some(true),
            started: self.started == Some(true),
            restarts: count(self.restart_count),
            state: match (state.terminated, state.running, state.waiting) {
                (Some(ended), _, _) => ContainerState::Ended(ended.into()),
                (None, Some(running), _) => ContainerState::Running {
                    since: running.started_at,
                },
                (None, None, waiting) => {
                    let (reason, message) = waiting
                        .map(|waiting| (waiting.reason, waiting.message))
                        .unwrap_or_default();
                    ContainerState::Waiting {
                        reason: reason.unwrap_or_default(),
                        text: say(&without_logins(&message.unwrap_or_default())),
                    }
                }
            },
            last_end: self
                .last_state
                .and_then(|state| state.terminated)
                .map(Ended::from),
        }
    }
}

impl RawPod {
    pub(crate) fn of(object: &Object) -> Result<Self, serde_json::Error> {
        let value = object.value();
        Ok(Self {
            metadata: Meta::deserialize(&value["metadata"])?,
            spec: Option::deserialize(&value["spec"])?,
            status: match object.status() {
                Some(status) => Option::deserialize(status)?,
                None => None,
            },
        })
    }

    pub(crate) fn read(self, current: bool, say: impl Fn(&str) -> String) -> Pod {
        let spec = self.spec.unwrap_or_default();
        let status = self.status.unwrap_or_default();
        let since = |kind: &str, reason: Option<&str>| {
            let condition = status.conditions.iter().flatten().find(|condition| {
                condition.r#type == kind
                    && condition.status == "False"
                    && (reason.is_none() || condition.reason.as_deref() == reason)
            })?;
            condition
                .last_transition_time
                .or(self.metadata.creation_timestamp)
        };
        let unready_since = since("Ready", None);
        let no_room_since = since("PodScheduled", Some("Unschedulable"));
        let names = spec.beside();
        let (beside, first): (Vec<_>, Vec<_>) = status
            .init_container_statuses
            .unwrap_or_default()
            .into_iter()
            .partition(|container| names.contains(container.name.as_str()));
        let usual = status.container_statuses.unwrap_or_default();
        let first = first
            .into_iter()
            .map(|container| container.read(true, &say));
        let lasting = usual
            .into_iter()
            .chain(beside)
            .map(|container| container.read(false, &say));
        let containers: Vec<Container> = first.chain(lasting).collect();
        Pod {
            ready: holds(status.conditions.as_deref(), "Ready"),
            closing: self.metadata.deletion_timestamp.is_some(),
            current,
            unready_since,
            no_room_since,
            restarts: containers.iter().fold(0, |sum: i32, container| {
                sum.saturating_add(container.restarts)
            }),
            phase: status.phase.unwrap_or_default(),
            node: spec.node_name,
            created_at: self.metadata.creation_timestamp,
            containers,
            namespace: self.metadata.namespace,
            name: self.metadata.name,
            uid: self.metadata.uid,
        }
    }
}

pub(crate) fn count(value: Option<i64>) -> i32 {
    i32::try_from(value.unwrap_or_default().max(0)).unwrap_or(i32::MAX)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawEvent {
    metadata: Meta,
    involved_object: Involved,
    r#type: Option<String>,
    reason: Option<String>,
    message: Option<String>,
    count: Option<i64>,
    first_timestamp: Option<DateTime<Utc>>,
    last_timestamp: Option<DateTime<Utc>>,
    event_time: Option<DateTime<Utc>>,
    series: Option<Series>,
}

#[derive(Deserialize)]
struct Involved {
    #[serde(rename = "apiVersion")]
    api_version: Option<String>,
    uid: Option<String>,
    kind: Option<String>,
    name: Option<String>,
    namespace: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Series {
    count: Option<i64>,
    last_observed_time: Option<DateTime<Utc>>,
}

impl Involved {
    fn has_keys_in_messages(&self) -> bool {
        let version = self.api_version.as_deref().unwrap_or_default();
        if !version.is_empty() {
            return catalog::has_keys_in_messages(group_of(version));
        }
        KINDS.iter().any(|entry| {
            catalog::has_keys_in_messages(entry.group) && self.kind.as_deref() == Some(entry.kind)
        })
    }
}

impl RawEvent {
    pub(crate) fn is_about(&self, kind: &ObjectKind, name: &ObjectName, uid: Option<&str>) -> bool {
        let about = &self.involved_object;
        let filled = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
        about.kind.as_deref() == Some(kind.kind())
            && about.name.as_deref() == Some(name.as_str())
            && filled(&about.api_version).is_none_or(|version| group_of(&version) == kind.group())
            && uid.is_none_or(|uid| {
                filled(&about.uid).is_none_or(|own| own == uid || own == name.as_str())
            })
    }

    pub(crate) fn listed(self) -> ListedEvent {
        let series = self.series.as_ref();
        let last_at = self
            .last_timestamp
            .or_else(|| series?.last_observed_time)
            .or(self.event_time);
        let version = self.involved_object.api_version.as_deref();
        let origin = Origin {
            uid: self.metadata.uid.clone(),
            name: self.metadata.name.clone(),
            namespace: self.metadata.namespace.clone(),
            group: version
                .filter(|version| !version.is_empty())
                .map(|version| group_of(version).to_owned()),
        };
        ListedEvent::new(
            origin,
            Event {
                last_at,
                ..Event::from(self)
            },
        )
    }
}

impl From<RawEvent> for Event {
    fn from(raw: RawEvent) -> Self {
        let (repeats, seen) = raw
            .series
            .map(|series| (series.count, series.last_observed_time))
            .unwrap_or_default();
        let first = raw
            .first_timestamp
            .or(raw.event_time)
            .or(raw.metadata.creation_timestamp);
        let text = raw
            .message
            .filter(|_| !raw.involved_object.has_keys_in_messages());
        Self {
            kind: raw.involved_object.kind.unwrap_or_default(),
            name: raw.involved_object.name.unwrap_or_default(),
            namespace: raw
                .involved_object
                .namespace
                .filter(|namespace| !namespace.is_empty()),
            warning: raw.r#type.as_deref() == Some("Warning"),
            reason: raw.reason.unwrap_or_default(),
            text: without_logins(&text.unwrap_or_default()).into_owned(),
            count: count(repeats.or(raw.count)).max(1),
            first_at: first,
            last_at: seen.or(raw.last_timestamp).or(first),
        }
    }
}
