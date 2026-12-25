use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::futures::stream::{self, StreamExt};
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::serde_json::Map;
use keel::sdk::tokio;
use keel::sdk::tokio::time::{Instant, timeout_at};
use keel::types::ErrorCode;
use keel_kube_client::ownership::{self, Owner};
use keel_kube_client::status::{self, Trouble};
use keel_kube_client::{
    Access as Question, Client, Container, ContainerState, Error, Event, Kind as WorkloadKind,
    Name, Namespace, Pod, PodUsage, Revision, Scope, Source, Subject, Workload,
};

use crate::access::{Granted, Refused, Rights};
use crate::api::Clusters;
use crate::probe;
use crate::workload_actions::Offer;
use crate::{cluster, workload};

pub(crate) const GET: &str = "kube.workload.get";
pub(crate) const ERROR_GONE: &str = "kube.workload.error.gone";
pub(crate) const ERROR_NAMESPACE: &str = "kube.workload.error.namespace";
pub(crate) const LIMIT: Duration = Duration::from_secs(15);
const READ: &str = "kube.workload.read";
const ERROR_VIEW_ONLY: &str = "kube.workload.error.view_only";
const ERROR_TIMEOUT: &str = "kube.cluster.error.timeout";
const ERROR_METRICS: &str = "kube.cluster.error.metrics";
const SOURCE_PARTIAL: &str = "kube.workload.source.partial";
const ARGO_GROUP: &str = "argoproj.io";
const ARGO_APPLICATIONS: &str = "applications";
const NAME_CAP: usize = 253;
const TEXT_CAP: usize = 1000;
const PODS_CAP: usize = 500;
const EVENTS_CAP: usize = 50;
const VERSIONS_CAP: usize = 100;
const PARTS_CAP: usize = 100;
const PODS_ASKED: usize = 10;
const ASKED_AT_ONCE: usize = 4;
const DIGEST_SHOWN: usize = 19;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "WorkloadPick")]
struct Pick {
    id: Id,
}

pub(crate) struct Place {
    pub row: workload::Model,
    pub cluster: cluster::Model,
    pub granted: Result<Granted, Refused>,
    pub kind: WorkloadKind,
    pub namespace: Namespace,
    pub name: Name,
}

impl Place {
    pub(crate) async fn read(db: &Db, id: &Id) -> Result<Self> {
        let missing = || KeelError::not_found("keel.error.not_found");
        let row = workload::Entity::find_by_id(id.to_string())
            .one(db)
            .await?
            .ok_or_else(missing)?;
        let cluster = cluster::Entity::find_by_id(row.cluster_id.as_str())
            .one(db)
            .await?
            .ok_or_else(missing)?;
        let unread = |_: Error| KeelError::internal("keel.error.internal");
        Ok(Self {
            granted: Granted::stored(&cluster),
            kind: WorkloadKind::parse(&row.kind)
                .ok_or_else(|| KeelError::internal("keel.error.internal"))?,
            namespace: Namespace::parse(&row.namespace).map_err(unread)?,
            name: Name::parse(&row.name).map_err(unread)?,
            row,
            cluster,
        })
    }

    pub(crate) async fn stands(&self, db: &Db) -> Result<bool> {
        let cluster = cluster::Entity::find_by_id(self.cluster.id.as_str())
            .one(db)
            .await?;
        let row = workload::Entity::find_by_id(self.row.id.as_str())
            .one(db)
            .await?;
        Ok(cluster.is_some_and(|now| {
            now.server == self.cluster.server
                && now.authority == self.cluster.authority
                && now.credential_sealed == self.cluster.credential_sealed
                && now.access == self.cluster.access
                && now.namespaces == self.cluster.namespaces
        }) && row.is_some())
    }

    pub(crate) fn named(&self) -> Map<String, Value> {
        [
            ("cluster", &self.cluster.name),
            ("clusterId", &self.row.cluster_id),
            ("namespace", &self.row.namespace),
            ("kind", &self.row.kind),
            ("name", &self.row.name),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), json!(value)))
        .collect()
    }

    pub(crate) fn readable(&self) -> Result<Scope, &'static str> {
        let reading = self
            .granted
            .as_ref()
            .map_err(|refused| refused.key())?
            .reading();
        if covers(&reading, &self.namespace) {
            Ok(reading)
        } else {
            Err(ERROR_NAMESPACE)
        }
    }

    pub(crate) fn operable(&self) -> Result<Scope, &'static str> {
        let granted = self.granted.as_ref().map_err(|refused| refused.key())?;
        match granted.rights {
            Rights::View => Err(ERROR_VIEW_ONLY),
            Rights::Work | Rights::Full if !covers(&granted.scope, &self.namespace) => {
                Err(ERROR_NAMESPACE)
            }
            Rights::Work | Rights::Full => Ok(granted.reading()),
        }
    }
}

fn covers(scope: &Scope, namespace: &Namespace) -> bool {
    match scope {
        Scope::All => true,
        Scope::Named(names) => names.contains(namespace),
    }
}

pub(crate) async fn within<T>(
    until: Instant,
    call: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    timeout_at(until, call)
        .await
        .unwrap_or(Err(Error::Timeout { sent: true }))
}

pub(crate) async fn opened(
    clusters: &dyn Clusters,
    db: &Db,
    cluster: &str,
    until: Instant,
) -> Result<Result<Client, String>> {
    match timeout_at(until, clusters.open(db, cluster)).await {
        Ok(Ok(client)) => Ok(Ok(client)),
        Ok(Err(error)) if error.code() == ErrorCode::Unavailable => Ok(Err(error.key().to_owned())),
        Ok(Err(error)) => Err(error),
        Err(_) => Ok(Err(ERROR_TIMEOUT.to_owned())),
    }
}

pub(crate) fn clean(text: &str) -> String {
    clipped(text, TEXT_CAP)
}

pub(crate) fn label(text: &str) -> String {
    clipped(text, NAME_CAP)
}

fn clipped(text: &str, cap: usize) -> String {
    text.trim()
        .chars()
        .filter(|sign| !turns_text(*sign))
        .take(cap)
        .map(|sign| if sign.is_control() { ' ' } else { sign })
        .collect()
}

fn turns_text(sign: char) -> bool {
    matches!(
        sign,
        '\u{061c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}'
            | '\u{feff}'
    )
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadPage",
    rename_all = "camelCase"
)]
struct Shown {
    id: String,
    cluster_id: String,
    cluster: String,
    namespace: String,
    kind: String,
    name: String,
    live: bool,
    reason: Option<String>,
    seen_at: DateTime<Utc>,
    status: String,
    ready: i32,
    wanted: i32,
    replicas: Option<i32>,
    created_at: Option<DateTime<Utc>>,
    changed_at: Option<DateTime<Utc>>,
    images: Vec<ImageView>,
    actions: Vec<Offer>,
    actions_reason: Option<String>,
    troubles: Vec<TroubleView>,
    pods: Vec<PodView>,
    pods_total: usize,
    pods_reason: Option<String>,
    usage_reason: Option<String>,
    events: Vec<EventView>,
    events_reason: Option<String>,
    versions: Vec<VersionView>,
    versions_reason: Option<String>,
    resources: Vec<ResourcesView>,
    strategy: Option<StrategyView>,
    spec_reason: Option<String>,
    manager: Option<ManagerView>,
    manager_reason: Option<String>,
    image_updater: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadImage",
    rename_all = "camelCase"
)]
struct ImageView {
    image: String,
    version: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadTrouble",
    rename_all = "camelCase"
)]
struct TroubleView {
    pod: String,
    key: String,
    container: Option<String>,
    text: Option<String>,
    restarts: i32,
    since: Option<DateTime<Utc>>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadPod",
    rename_all = "camelCase"
)]
struct PodView {
    name: String,
    uid: String,
    phase: String,
    ready: bool,
    closing: bool,
    current: bool,
    trouble: Option<String>,
    node: Option<String>,
    restarts: i32,
    created_at: Option<DateTime<Utc>>,
    cpu: Option<f64>,
    memory: Option<i64>,
    containers: Vec<ContainerView>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadContainer",
    rename_all = "camelCase"
)]
struct ContainerView {
    name: String,
    init: bool,
    ready: bool,
    restarts: i32,
    state: &'static str,
    reason: Option<String>,
    text: Option<String>,
    at: Option<DateTime<Utc>>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadEvent",
    rename_all = "camelCase"
)]
struct EventView {
    kind: String,
    name: String,
    warning: bool,
    reason: String,
    text: String,
    count: i32,
    first_at: Option<DateTime<Utc>>,
    last_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadVersion",
    rename_all = "camelCase"
)]
struct VersionView {
    number: i64,
    images: Vec<ImageView>,
    created_at: Option<DateTime<Utc>>,
    current: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadResources",
    rename_all = "camelCase"
)]
struct ResourcesView {
    container: String,
    cpu_request: Option<String>,
    cpu_limit: Option<String>,
    memory_request: Option<String>,
    memory_limit: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadStrategy",
    rename_all = "camelCase"
)]
struct StrategyView {
    way: String,
    max_surge: Option<String>,
    max_unavailable: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadManager",
    rename_all = "camelCase"
)]
struct ManagerView {
    tool: String,
    name: Option<String>,
    namespace: Option<String>,
    address: Option<String>,
    path: Option<String>,
    reference: Option<String>,
    revision: Option<String>,
    ready: Option<bool>,
    interval_seconds: Option<u64>,
    checked_at: Option<DateTime<Utc>>,
    next_check_at: Option<DateTime<Utc>>,
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let place = Place::read(call.db(), &call.params().id).await?;
            let mut shown = Shown::stored(&place);
            let reading = match place.readable() {
                Ok(reading) => reading,
                Err(key) => return Ok(shown.silent(key)),
            };
            let until = Instant::now() + LIMIT;
            let clusters = call.require::<dyn Clusters>()?;
            let client =
                match opened(clusters.as_ref(), call.db(), &place.cluster.id, until).await? {
                    Ok(client) => client,
                    Err(key) => return Ok(shown.silent(&key)),
                };
            let asked = client.workload(place.kind, &place.namespace, &place.name);
            let live = match within(until, asked).await {
                Ok(live) => live,
                Err(error) => return Ok(shown.silent(&fault(&error))),
            };
            let now = call.require::<dyn Clock>()?.now();
            shown
                .look(&client, &place, &live, &reading, until, now)
                .await;
            Ok(shown)
        })
}

pub(crate) fn fault(error: &Error) -> String {
    match error.cause() {
        Error::NotFound { .. } => ERROR_GONE.to_owned(),
        _ => probe::reason(error),
    }
}

impl Shown {
    fn stored(place: &Place) -> Self {
        let row = &place.row;
        let listed: Vec<&str> = row
            .images
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let images = if listed.is_empty() {
            pictured([row.image.as_str()])
        } else {
            pictured(listed)
        };
        let (actions, actions_reason) = match place.operable() {
            Ok(_) => (Offer::of(place.kind), None),
            Err(key) => (Vec::new(), Some(key.to_owned())),
        };
        Self {
            id: row.id.clone(),
            cluster_id: row.cluster_id.clone(),
            cluster: place.cluster.name.clone(),
            namespace: row.namespace.clone(),
            kind: row.kind.clone(),
            name: row.name.clone(),
            live: false,
            reason: None,
            seen_at: row.seen_at,
            status: row.status.clone(),
            ready: row.ready,
            wanted: row.wanted,
            replicas: Offer::Scale.fits(place.kind).then_some(row.wanted),
            created_at: None,
            changed_at: row.changed_at,
            images,
            actions,
            actions_reason,
            troubles: Vec::new(),
            pods: Vec::new(),
            pods_total: 0,
            pods_reason: None,
            usage_reason: None,
            events: Vec::new(),
            events_reason: None,
            versions: Vec::new(),
            versions_reason: None,
            resources: Vec::new(),
            strategy: None,
            spec_reason: None,
            manager: row.manager.as_ref().map(|tool| ManagerView {
                tool: tool.clone(),
                name: row.manager_name.clone(),
                namespace: None,
                address: None,
                path: None,
                reference: None,
                revision: None,
                ready: None,
                interval_seconds: None,
                checked_at: None,
                next_check_at: None,
            }),
            manager_reason: None,
            image_updater: row.image_updater,
        }
    }

    fn silent(mut self, key: &str) -> Self {
        self.reason = Some(key.to_owned());
        self
    }

    async fn look(
        &mut self,
        client: &Client,
        place: &Place,
        live: &Workload,
        reading: &Scope,
        until: Instant,
        now: DateTime<Utc>,
    ) {
        let (kind, namespace, name) = (place.kind, &place.namespace, &place.name);
        let around = Scope::Named([namespace.clone()].into());
        let of_workload = Subject::Workload(kind, name.clone());
        let pods = async {
            let pods = within(until, client.pods(kind, namespace, name)).await;
            let events = match &pods {
                Ok(pods) => pod_events(client, namespace, pods, until).await,
                Err(_) => Vec::new(),
            };
            (pods, events)
        };
        let versions = async {
            if Offer::Rollback.fits(kind) {
                within(until, client.history(kind, namespace, name)).await
            } else {
                Ok(Vec::new())
            }
        };
        let ((pods, mut events), own_events, versions, object, usage, manager) = tokio::join!(
            pods,
            within(until, client.events(namespace, &of_workload)),
            versions,
            within(until, client.get(kind, namespace, name)),
            within(until, client.pod_usage(&around)),
            managed(client, live, reading, until),
        );
        self.live = true;
        self.seen_at = now;
        self.ready = live.ready;
        self.wanted = live.wanted;
        self.replicas = Offer::Scale.fits(kind).then_some(live.wanted);
        self.created_at = live.created_at;
        self.changed_at = live.changed_at;
        self.images = pictured(live.images.iter().map(String::as_str));
        self.image_updater = live.image_updater;
        self.status = status::of(live, pods.as_deref().unwrap_or_default(), now)
            .key()
            .to_owned();
        let usage = match usage {
            Ok(Some(usage)) => usage,
            Ok(None) => {
                self.usage_reason = Some(ERROR_METRICS.to_owned());
                Vec::new()
            }
            Err(error) => {
                self.usage_reason = Some(probe::reason(&error));
                Vec::new()
            }
        };
        match pods {
            Ok(pods) => self.pods(&pods, &usage, now),
            Err(error) => self.pods_reason = Some(fault(&error)),
        }
        events.push(own_events);
        self.events(events);
        match versions {
            Ok(versions) => {
                self.versions = versions
                    .iter()
                    .take(VERSIONS_CAP)
                    .map(VersionView::of)
                    .collect();
            }
            Err(error) => self.versions_reason = Some(fault(&error)),
        }
        match object {
            Ok(object) => {
                self.resources = resources(kind, object.value());
                self.strategy = strategy(kind, object.value());
            }
            Err(error) => self.spec_reason = Some(fault(&error)),
        }
        (self.manager, self.manager_reason) = manager;
    }

    fn pods(&mut self, pods: &[Pod], usage: &[PodUsage], now: DateTime<Utc>) {
        let usage: BTreeMap<&str, &PodUsage> = usage
            .iter()
            .map(|usage| (usage.name.as_str(), usage))
            .collect();
        let mut judged: Vec<(&Pod, Option<Trouble>)> = pods
            .iter()
            .map(|pod| (pod, status::trouble(pod, now)))
            .collect();
        judged.sort_by(|(one, sick), (other, well)| {
            (sick.is_none(), &one.name).cmp(&(well.is_none(), &other.name))
        });
        self.pods_total = judged.len();
        judged.truncate(PODS_CAP);
        for (pod, trouble) in judged {
            if let Some(trouble) = &trouble {
                self.troubles.push(TroubleView::of(pod, trouble));
            }
            let used = usage.get(pod.name.as_str());
            self.pods.push(PodView {
                name: label(&pod.name),
                uid: label(&pod.uid),
                phase: label(&pod.phase),
                ready: pod.ready,
                closing: pod.closing,
                current: pod.current,
                trouble: trouble.map(|trouble| trouble.key().to_owned()),
                node: pod.node.as_deref().map(label),
                restarts: pod.restarts,
                created_at: pod.created_at,
                cpu: used.map(|used| used.cpu).filter(|cpu| cpu.is_finite()),
                memory: used.map(|used| used.memory),
                containers: pod
                    .containers
                    .iter()
                    .take(PARTS_CAP)
                    .map(ContainerView::of)
                    .collect(),
            });
        }
    }

    fn events(&mut self, asked: Vec<Result<Vec<Event>, Error>>) {
        let mut found = Vec::new();
        for answer in asked {
            match answer {
                Ok(events) => found.extend(events),
                Err(error) => {
                    self.events_reason
                        .get_or_insert_with(|| probe::reason(&error));
                }
            }
        }
        found.sort_by_key(|event| Reverse(event.last_at));
        self.events = found.iter().take(EVENTS_CAP).map(EventView::of).collect();
    }
}

async fn pod_events(
    client: &Client,
    namespace: &Namespace,
    pods: &[Pod],
    until: Instant,
) -> Vec<Result<Vec<Event>, Error>> {
    let mut asked: Vec<&Pod> = pods.iter().collect();
    asked.sort_by_key(|pod| (pod.ready, Reverse(pod.created_at)));
    let names: Vec<Name> = asked
        .into_iter()
        .filter_map(|pod| Name::parse(&pod.name).ok())
        .take(PODS_ASKED)
        .collect();
    let asked: Vec<_> =
        names
            .into_iter()
            .map(|name| async move {
                within(until, client.events(namespace, &Subject::Pod(name))).await
            })
            .collect();
    stream::iter(asked)
        .buffer_unordered(ASKED_AT_ONCE)
        .collect()
        .await
}

pub(crate) enum Doubt {
    Unread(Error),
    Partial,
}

pub(crate) async fn owned(
    client: &Client,
    live: &Workload,
    reading: &Scope,
    until: Instant,
) -> Result<Option<Owner>, Doubt> {
    let marked = ownership::of(live, &[]);
    let applications = match within(until, client.applications(reading)).await {
        Ok(applications) => applications,
        Err(_) if marked.is_some() => return Ok(marked),
        Err(error) => return Err(Doubt::Unread(error)),
    };
    let read = applications.is_some();
    if let Some(owner) = ownership::of(live, &applications.unwrap_or_default()) {
        return Ok(Some(owner));
    }
    if matches!(reading, Scope::Named(_)) {
        return Err(Doubt::Partial);
    }
    if read {
        return Ok(None);
    }
    let question = [Question::new("list", ARGO_GROUP, ARGO_APPLICATIONS)];
    match within(until, client.can_i(&question)).await {
        Ok(allowed) if allowed.first() == Some(&true) => Ok(None),
        Ok(_) => Err(Doubt::Partial),
        Err(error) => Err(Doubt::Unread(error)),
    }
}

async fn managed(
    client: &Client,
    live: &Workload,
    reading: &Scope,
    until: Instant,
) -> (Option<ManagerView>, Option<String>) {
    let owner = match owned(client, live, reading, until).await {
        Ok(Some(owner)) => owner,
        Ok(None) => return (None, None),
        Err(doubt) => {
            if let Doubt::Unread(error) = doubt {
                tracing::warn!(namespace = live.namespace, name = live.name, error = %error, "the source of a workload was not read");
            }
            return (None, Some(SOURCE_PARTIAL.to_owned()));
        }
    };
    let (source, reason) = if follows(reading, &owner) {
        match within(until, client.managed_by(&owner)).await {
            Ok(source) => (source, None),
            Err(error) => (None, Some(probe::reason(&error))),
        }
    } else {
        (None, Some(ERROR_NAMESPACE.to_owned()))
    };
    (Some(ManagerView::of(&owner, source.as_ref())), reason)
}

fn follows(reading: &Scope, owner: &Owner) -> bool {
    match reading {
        Scope::All => true,
        Scope::Named(_) => owner
            .namespace
            .as_deref()
            .and_then(|namespace| Namespace::parse(namespace).ok())
            .is_some_and(|namespace| covers(reading, &namespace)),
    }
}

impl TroubleView {
    fn of(pod: &Pod, trouble: &Trouble) -> Self {
        let (container, text) = match trouble {
            Trouble::ContainerConfig { container, text } => {
                (Some(label(container)), Some(clean(text)))
            }
            _ => (alone_unready(pod).map(label), None),
        };
        Self {
            pod: label(&pod.name),
            key: trouble.key().to_owned(),
            container,
            text,
            restarts: pod.restarts,
            since: pod.no_room_since.or(pod.unready_since),
        }
    }
}

fn alone_unready(pod: &Pod) -> Option<&str> {
    let mut unready = pod.containers.iter().filter(|container| !container.ready);
    match (unready.next(), unready.next()) {
        (Some(container), None) => Some(&container.name),
        _ => None,
    }
}

impl ContainerView {
    fn of(container: &Container) -> Self {
        let (state, reason, text, at) = match &container.state {
            ContainerState::Waiting { reason, text } => {
                ("waiting", Some(label(reason)), Some(clean(text)), None)
            }
            ContainerState::Running { since } => ("running", None, None, *since),
            ContainerState::Ended(ended) => ("ended", Some(label(&ended.reason)), None, ended.at),
        };
        Self {
            name: label(&container.name),
            init: container.init,
            ready: container.ready,
            restarts: container.restarts,
            state,
            reason: reason.filter(|reason| !reason.is_empty()),
            text: text.filter(|text| !text.is_empty()),
            at,
        }
    }
}

impl EventView {
    fn of(event: &Event) -> Self {
        Self {
            kind: label(&event.kind),
            name: label(&event.name),
            warning: event.warning,
            reason: label(&event.reason),
            text: clean(&event.text),
            count: event.count,
            first_at: event.first_at,
            last_at: event.last_at,
        }
    }
}

impl VersionView {
    fn of(revision: &Revision) -> Self {
        Self {
            number: revision.number,
            images: pictured(revision.images.iter().map(String::as_str)),
            created_at: revision.created_at,
            current: revision.current,
        }
    }
}

impl ManagerView {
    fn of(owner: &Owner, source: Option<&Source>) -> Self {
        let text = |part: fn(&Source) -> &Option<String>| {
            source.and_then(|source| part(source).as_deref()).map(clean)
        };
        let checked_at = source.and_then(|source| source.checked_at);
        let interval = source.and_then(|source| source.interval);
        Self {
            tool: owner.tool.manager().to_owned(),
            name: Some(label(&owner.name)),
            namespace: owner.namespace.as_deref().map(label),
            address: text(|source| &source.address),
            path: text(|source| &source.path),
            reference: text(|source| &source.reference),
            revision: text(|source| &source.revision),
            ready: source.and_then(|source| source.ready),
            interval_seconds: interval.map(|interval| interval.as_secs()),
            checked_at,
            next_check_at: checked_at
                .zip(interval.and_then(|interval| TimeDelta::from_std(interval).ok()))
                .and_then(|(checked, interval)| checked.checked_add_signed(interval)),
        }
    }
}

fn pictured<'a>(images: impl IntoIterator<Item = &'a str>) -> Vec<ImageView> {
    images
        .into_iter()
        .filter(|image| !image.is_empty())
        .take(PARTS_CAP)
        .map(|image| ImageView {
            image: clean(image),
            version: version(image),
        })
        .collect()
}

fn version(image: &str) -> Option<String> {
    let (name, digest) = match image.split_once('@') {
        Some((name, digest)) => (name, Some(digest)),
        None => (image, None),
    };
    let last = name.rsplit('/').next().unwrap_or(name);
    let tag = last.split_once(':').map(|(_, tag)| tag);
    let short = |digest: &str| digest.chars().take(DIGEST_SHOWN).collect::<String>();
    tag.filter(|tag| !tag.is_empty())
        .map(label)
        .or_else(|| digest.map(|digest| label(&short(digest))))
}

fn resources(kind: WorkloadKind, object: &Value) -> Vec<ResourcesView> {
    let path = match kind {
        WorkloadKind::CronJob => "/spec/jobTemplate/spec/template/spec/containers",
        WorkloadKind::Deployment
        | WorkloadKind::StatefulSet
        | WorkloadKind::DaemonSet
        | WorkloadKind::Job => "/spec/template/spec/containers",
    };
    object
        .pointer(path)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(PARTS_CAP)
        .map(|container| {
            let amount = |path: &str| container.pointer(path).and_then(written);
            ResourcesView {
                container: container["name"].as_str().map(label).unwrap_or_default(),
                cpu_request: amount("/resources/requests/cpu"),
                cpu_limit: amount("/resources/limits/cpu"),
                memory_request: amount("/resources/requests/memory"),
                memory_limit: amount("/resources/limits/memory"),
            }
        })
        .collect()
}

fn strategy(kind: WorkloadKind, object: &Value) -> Option<StrategyView> {
    let strategy = match kind {
        WorkloadKind::Deployment => object.pointer("/spec/strategy"),
        WorkloadKind::StatefulSet | WorkloadKind::DaemonSet => {
            object.pointer("/spec/updateStrategy")
        }
        WorkloadKind::Job | WorkloadKind::CronJob => None,
    }?;
    let amount = |path: &str| strategy.pointer(path).and_then(written);
    Some(StrategyView {
        way: label(strategy["type"].as_str()?),
        max_surge: amount("/rollingUpdate/maxSurge"),
        max_unavailable: amount("/rollingUpdate/maxUnavailable"),
    })
}

fn written(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(label(text)),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_of_an_image_is_its_tag_or_the_start_of_its_digest() {
        for (image, expected) in [
            ("registry.example.com:5000/shop/app:3.8.1", Some("3.8.1")),
            ("registry.example.com:5000/shop/app", None),
            ("app:1@sha256:0123456789abcdef", Some("1")),
            ("app@sha256:0123456789abcdef", Some("sha256:0123456789ab")),
            ("app:", None),
        ] {
            assert_eq!(version(image).as_deref(), expected, "{image}");
        }
    }

    #[test]
    fn a_text_of_the_cluster_neither_turns_the_line_nor_breaks_it_nor_outgrows_it() {
        assert_eq!(clean("a\u{202e}b\u{1b}[31m\nc"), "ab [31m c");
        assert_eq!(clean(&"x".repeat(5000)).len(), TEXT_CAP);
    }

    #[test]
    fn resources_and_the_strategy_are_shown_as_the_cluster_writes_them() {
        let object = json!({ "spec": {
            "strategy": { "type": "RollingUpdate", "rollingUpdate": { "maxSurge": 1, "maxUnavailable": "25%" } },
            "template": { "spec": { "containers": [
                { "name": "app", "resources": { "requests": { "cpu": 1, "memory": "128Mi" }, "limits": { "memory": "256Mi" } } },
                { "name": "side" },
            ] } },
        } });
        let found = resources(WorkloadKind::Deployment, &object);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].cpu_request.as_deref(), Some("1"));
        assert_eq!(found[0].cpu_limit, None);
        assert_eq!(found[0].memory_limit.as_deref(), Some("256Mi"));
        assert_eq!(
            strategy(WorkloadKind::Deployment, &object),
            Some(StrategyView {
                way: "RollingUpdate".to_owned(),
                max_surge: Some("1".to_owned()),
                max_unavailable: Some("25%".to_owned()),
            })
        );
        assert_eq!(strategy(WorkloadKind::Job, &object), None);
    }
}
