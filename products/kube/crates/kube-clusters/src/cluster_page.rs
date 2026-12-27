use std::cmp::Reverse;
use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::futures::stream::{self, StreamExt};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect,
    Select,
};
use keel::sdk::tokio;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::status;
use keel_kube_client::{
    Authority, Client, Error, Event, Kind as WorkloadKind, Name, Namespace, Node, NodeUsage, Pod,
    RunningPods, Scope,
};

use crate::access::{Granted, Rights};
use crate::api::Clusters;
use crate::event_list::is_open;
use crate::load::share;
use crate::object_place::is_wide;
use crate::probe::{Held, Judged};
use crate::showing::{LONGEST, NamespacesView, Showing};
use crate::workload_page::{LIMIT, clean, label, opened, within};
use crate::{cluster, probe, snapshot, workload};

pub(crate) const OVERVIEW: &str = "kube.cluster.overview";
const READ: &str = "kube.cluster.read";
const PROBLEM: &str = "kube.cluster.problem";
const READY: &str = "ready";
const FAILED: &str = "failed";
const STOPPED: &str = "stopped";
const PROGRESS: &str = "progress";
const ENDED: [&str; 2] = ["Failed", "Succeeded"];
const JOB: &str = "Job";
const CRON_JOB: &str = "CronJob";
const NODES_CAP: usize = 100;
const ROLES_CAP: usize = 10;
const EVENTS_CAP: usize = 10;
const PROBLEMS_CAP: usize = 20;
const ASKED: usize = 10;
const ASKED_AT_ONCE: usize = 4;
const CROWDED: f64 = 0.85;
const ENDS_SOON: TimeDelta = TimeDelta::days(30);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterOverviewPick")]
struct Pick {
    cluster: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = LONGEST))]
    namespaces: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterOverview",
    rename_all = "camelCase"
)]
struct Shown {
    id: String,
    name: String,
    server: String,
    version: Option<String>,
    state: String,
    error: Option<String>,
    seen_at: Option<DateTime<Utc>>,
    authority_until: Option<DateTime<Utc>>,
    account: Option<AccountView>,
    nodes: Option<NodesView>,
    namespaces: NamespacesView,
    workloads: WorkloadsView,
    pods: Option<PodsView>,
    problems: Vec<ProblemView>,
    elsewhere: u64,
    events: Vec<EventView>,
    metrics: Metrics,
    silent: Option<String>,
    denied: Vec<Part>,
    unread: Vec<Part>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterOverviewPart",
    rename_all = "lowercase"
)]
enum Part {
    Nodes,
    Metrics,
    Pods,
    Events,
    Rights,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterOverviewMetrics",
    rename_all = "lowercase"
)]
enum Metrics {
    Ok,
    Absent,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterOverviewAccount")]
struct AccountView {
    own: bool,
    access: Rights,
    namespaces: Option<Vec<String>>,
    secrets: bool,
    terminal: bool,
    granted: GrantedView,
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterOverviewGranted")]
struct GrantedView {
    see: Option<bool>,
    change: Option<bool>,
    secrets: Option<bool>,
    terminal: Option<bool>,
    everything: Option<bool>,
    elsewhere: Option<bool>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterOverviewNodes")]
struct NodesView {
    rows: Vec<NodeView>,
    ready: usize,
    total: usize,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterOverviewNode")]
struct NodeView {
    name: String,
    roles: Vec<String>,
    ready: bool,
    cpu: Option<f64>,
    memory: Option<f64>,
    pods: Option<usize>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterOverviewWorkloads")]
struct WorkloadsView {
    ready: i64,
    total: i64,
    managed: Vec<ManagedView>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterOverviewManaged")]
struct ManagedView {
    by: String,
    count: i64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterOverviewPods")]
struct PodsView {
    running: usize,
    capacity: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterProblemKind",
    rename_all = "lowercase"
)]
enum About {
    Workload,
    Node,
    Cluster,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterProblem")]
struct ProblemView {
    kind: About,
    name: String,
    namespace: Option<String>,
    reason: String,
    params: BTreeMap<String, i64>,
    since: Option<DateTime<Utc>>,
    target: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterOverviewEvent")]
struct EventView {
    at: DateTime<Utc>,
    warning: bool,
    object: ObjectView,
    reason: String,
    message: String,
    count: i32,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterOverviewObject")]
struct ObjectView {
    kind: String,
    name: String,
    namespace: Option<String>,
}

pub(crate) fn overview() -> FunctionDef {
    function::<Pick, Shown>(OVERVIEW)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("cluster")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let showing = Showing::of_param(call.params().namespaces.as_deref())?;
            let row = cluster::Entity::find_by_id(call.params().cluster.to_string())
                .one(call.db())
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
            let now = call.require::<dyn Clock>()?.now();
            let counts = WorkloadsView::read(call.db(), &row, &showing).await?;
            let unwell = unwell(call.db(), &row, &showing).await?;
            let mut shown = Shown::stored(&row, &showing, counts, now);
            shown.elsewhere = elsewhere(call.db(), &row, &showing).await?;
            let until = Instant::now() + LIMIT;
            let clusters = call.require::<dyn Clusters>()?;
            match reached(clusters.as_ref(), call.db(), &row, until).await? {
                Ok((client, granted)) => {
                    let sight = Sight {
                        client: &client,
                        granted: &granted,
                        showing: &showing,
                        until,
                    };
                    shown.look(sight, &unwell, now).await;
                }
                Err(key) => {
                    shown.silent = Some(key);
                    let unasked = |row| ProblemView::of_workload(row, &Cause::default());
                    shown.problems.extend(unwell.iter().map(unasked));
                }
            }
            shown.problems.truncate(PROBLEMS_CAP);
            Ok(shown)
        })
}

async fn reached(
    clusters: &dyn Clusters,
    db: &Db,
    row: &cluster::Model,
    until: Instant,
) -> Result<Result<(Client, Granted), String>> {
    let granted = match Granted::stored(row) {
        Ok(granted) => granted,
        Err(refused) => return Ok(Err(refused.key().to_owned())),
    };
    let client = match opened(clusters, db, &row.id, until).await? {
        Ok(client) => client,
        Err(key) => return Ok(Err(key)),
    };
    Ok(match within(until, client.version()).await {
        Ok(_) => Ok((client, granted)),
        Err(error) => Err(probe::reason(&error)),
    })
}

fn troubled(row: &cluster::Model) -> Select<workload::Entity> {
    let short = Condition::all()
        .add(workload::Column::Status.eq(PROGRESS))
        .add(workload::Column::Kind.is_not_in([JOB, CRON_JOB]))
        .add(Expr::col(workload::Column::Ready).lt(Expr::col(workload::Column::Wanted)));
    workload::Entity::find()
        .filter(snapshot::workloads(row))
        .filter(
            Condition::any()
                .add(workload::Column::Status.eq(FAILED))
                .add(short),
        )
}

async fn unwell(db: &Db, row: &cluster::Model, showing: &Showing) -> Result<Vec<workload::Model>> {
    let shown = snapshot::inside(&showing.scope(), workload::Column::Namespace);
    Ok(troubled(row)
        .filter(Condition::all().add_option(shown))
        .order_by_asc(workload::Column::Status)
        .order_by_asc(workload::Column::Namespace)
        .order_by_asc(workload::Column::Name)
        .order_by_asc(workload::Column::Kind)
        .limit(PROBLEMS_CAP as u64)
        .all(db)
        .await?)
}

async fn elsewhere(db: &Db, row: &cluster::Model, showing: &Showing) -> Result<u64> {
    match snapshot::outside(&showing.scope(), workload::Column::Namespace) {
        Some(outside) => Ok(troubled(row).filter(outside).count(db).await?),
        None => Ok(0),
    }
}

impl WorkloadsView {
    async fn read(db: &Db, row: &cluster::Model, showing: &Showing) -> Result<Self> {
        let shown = snapshot::inside(&showing.scope(), workload::Column::Namespace);
        let ordinary = showing
            .hides_system()
            .then(|| workload::Column::System.eq(false));
        let counted = workload::Entity::find()
            .select_only()
            .column(workload::Column::Status)
            .column(workload::Column::Manager)
            .column_as(workload::Column::Id.count(), "count")
            .filter(
                snapshot::workloads(row)
                    .add_option(shown)
                    .add_option(ordinary),
            )
            .group_by(workload::Column::Status)
            .group_by(workload::Column::Manager)
            .into_tuple::<(String, Option<String>, i64)>()
            .all(db)
            .await?;
        Ok(Self::of(counted))
    }

    fn of(counted: Vec<(String, Option<String>, i64)>) -> Self {
        let (mut ready, mut total) = (0, 0);
        let mut managed: BTreeMap<String, i64> = BTreeMap::new();
        for (status, manager, count) in counted {
            if status == STOPPED {
                continue;
            }
            total += count;
            if status == READY {
                ready += count;
            }
            if let Some(manager) = manager {
                *managed.entry(manager).or_default() += count;
            }
        }
        Self {
            ready,
            total,
            managed: managed
                .into_iter()
                .map(|(by, count)| ManagedView { by, count })
                .collect(),
        }
    }
}

impl Shown {
    fn stored(
        row: &cluster::Model,
        showing: &Showing,
        workloads: WorkloadsView,
        now: DateTime<Utc>,
    ) -> Self {
        let authority_until = Authority::from_pem(&row.authority)
            .ok()
            .and_then(|authority| authority.until());
        Self {
            id: row.id.clone(),
            name: row.name.clone(),
            server: row.server.clone(),
            version: row.version.as_deref().map(label),
            state: row.state.clone(),
            error: row.error.as_deref().map(key_alone),
            seen_at: row.seen_at,
            authority_until,
            namespaces: NamespacesView::of(row, showing),
            account: Granted::stored(row)
                .ok()
                .map(|granted| AccountView::of(row.own_account, &granted)),
            nodes: None,
            workloads,
            pods: None,
            problems: authority_until
                .and_then(|until| ProblemView::of_authority(&row.name, until, now))
                .into_iter()
                .collect(),
            elsewhere: 0,
            events: Vec::new(),
            metrics: Metrics::Ok,
            silent: None,
            denied: Vec::new(),
            unread: vec![
                Part::Nodes,
                Part::Metrics,
                Part::Pods,
                Part::Events,
                Part::Rights,
            ],
        }
    }

    async fn look(&mut self, sight: Sight<'_>, unwell: &[workload::Model], now: DateTime<Utc>) {
        let Sight {
            client,
            granted,
            showing,
            until,
        } = sight;
        let reading = &granted.reading();
        let pods = async {
            match granted.permitted() {
                Scope::All => Some(within(until, client.running_pods()).await),
                Scope::Named(_) | Scope::Except(_) => None,
            }
        };
        let (nodes, usage, pods, events, causes, held) = tokio::join!(
            within(until, client.nodes()),
            within(until, client.node_usage()),
            pods,
            recent(sight),
            causes(client, reading, unwell, until, now),
            probe::held(client, granted, until),
        );
        self.unread.clear();
        let nodes = self.known(Part::Nodes, nodes);
        let usage = match self.known(Part::Metrics, usage) {
            Some(None) => {
                self.metrics = Metrics::Absent;
                Vec::new()
            }
            usage => usage.flatten().unwrap_or_default(),
        };
        let pods = match pods {
            Some(pods) => self.known(Part::Pods, pods),
            None => {
                self.denied.push(Part::Pods);
                None
            }
        };
        self.hear(events);
        self.weigh(held);
        let is_whole = *showing == Showing::Everything && *reading == Scope::All;
        self.pods = pods.as_ref().map(|pods| PodsView {
            running: running(pods, reading, showing),
            capacity: nodes.as_deref().filter(|_| is_whole).and_then(capacity),
        });
        let nodes = nodes.as_deref().map(|nodes| measured(nodes, &usage));
        self.nodes = nodes
            .as_deref()
            .map(|nodes| NodesView::of(nodes, pods.as_ref()));
        let nodes = nodes.unwrap_or_default();
        let (failed, short): (Vec<_>, Vec<_>) = unwell
            .iter()
            .zip(&causes)
            .partition(|(row, _)| row.status == FAILED);
        let told = |(row, cause): (&workload::Model, &Cause)| ProblemView::of_workload(row, cause);
        self.problems.extend(ProblemView::of_lost(&nodes));
        self.problems.extend(failed.into_iter().map(told));
        self.problems.extend(ProblemView::of_crowded(&nodes));
        self.problems.extend(short.into_iter().map(told));
    }

    fn hear(&mut self, answers: Vec<Result<Vec<Event>, Error>>) {
        let refused = answers
            .iter()
            .all(|answer| answer.as_ref().is_err_and(is_forbidden));
        let mut found = Vec::new();
        let mut missed = None;
        for answer in answers {
            match answer {
                Ok(events) => found.extend(events),
                Err(error) => missed = Some(error),
            }
        }
        if refused {
            self.denied.push(Part::Events);
        } else if let Some(error) = missed {
            self.miss(Part::Events, &error);
        }
        found.sort_by_key(|event| Reverse(event.last_at));
        self.events = found
            .iter()
            .filter_map(EventView::of)
            .take(EVENTS_CAP)
            .collect();
    }

    fn weigh(&mut self, held: Held) {
        let answers = [
            &held.see,
            &held.change,
            &held.secrets,
            &held.terminal,
            &held.everything,
            &held.elsewhere,
        ];
        let failed = answers
            .into_iter()
            .flatten()
            .find_map(|answer| answer.as_ref().err());
        if let Some(error) = failed {
            self.miss(Part::Rights, error);
        } else if !held.is_complete {
            self.unread.push(Part::Rights);
        }
        let told = |answer: Judged| answer.and_then(Result::ok);
        if let Some(account) = &mut self.account {
            account.granted = GrantedView {
                see: told(held.see),
                change: told(held.change),
                secrets: told(held.secrets),
                terminal: told(held.terminal),
                everything: told(held.everything),
                elsewhere: told(held.elsewhere),
            };
        }
    }

    fn known<T>(&mut self, part: Part, read: Result<T, Error>) -> Option<T> {
        match read {
            Ok(found) => Some(found),
            Err(error) if is_forbidden(&error) => {
                self.denied.push(part);
                None
            }
            Err(error) => {
                self.miss(part, &error);
                None
            }
        }
    }

    fn miss(&mut self, part: Part, error: &Error) {
        tracing::warn!(
            cluster = self.id,
            part = ?part,
            reason = probe::reason(error),
            "a part of the page of a cluster was not read"
        );
        self.unread.push(part);
    }
}

pub(crate) fn key_alone(error: &str) -> String {
    error.split(':').next().unwrap_or(error).to_owned()
}

impl AccountView {
    fn of(own: bool, granted: &Granted) -> Self {
        Self {
            own,
            access: granted.rights,
            namespaces: match &granted.scope {
                Scope::All => None,
                Scope::Named(_) | Scope::Except(_) => Some(granted.namespaces()),
            },
            secrets: granted.secrets,
            terminal: granted.terminal,
            granted: GrantedView::default(),
        }
    }
}

#[derive(Clone, Copy)]
struct Sight<'s> {
    client: &'s Client,
    granted: &'s Granted,
    showing: &'s Showing,
    until: Instant,
}

fn running(pods: &RunningPods, reading: &Scope, showing: &Showing) -> usize {
    let mine = pods
        .by_namespace
        .iter()
        .filter(|(namespace, _)| reading.covers(namespace) && showing.shows(namespace.as_str()));
    mine.map(|(_, count)| count).sum()
}

struct Measured<'a> {
    node: &'a Node,
    cpu: Option<f64>,
    memory: Option<f64>,
}

fn measured<'a>(nodes: &'a [Node], usage: &[NodeUsage]) -> Vec<Measured<'a>> {
    let usage: BTreeMap<&str, &NodeUsage> = usage
        .iter()
        .map(|usage| (usage.name.as_str(), usage))
        .collect();
    let mut measured: Vec<Measured<'a>> = nodes
        .iter()
        .map(|node| {
            let used = usage.get(node.name.as_str());
            Measured {
                node,
                cpu: share(used.map(|used| used.cpu), node.cpu),
                memory: share(
                    used.map(|used| used.memory as f64),
                    node.memory.map(|bytes| bytes as f64),
                ),
            }
        })
        .collect();
    measured.sort_by(|one, other| one.node.name.cmp(&other.node.name));
    measured
}

fn capacity(nodes: &[Node]) -> Option<i64> {
    let room = nodes.iter().try_fold(0_i64, |room, node| {
        node.pods.map(|pods| room.saturating_add(pods))
    });
    room.filter(|_| !nodes.is_empty())
}

impl NodesView {
    fn of(nodes: &[Measured<'_>], pods: Option<&RunningPods>) -> Self {
        Self {
            rows: nodes
                .iter()
                .take(NODES_CAP)
                .map(|measured| NodeView::of(measured, pods))
                .collect(),
            ready: nodes.iter().filter(|measured| measured.node.ready).count(),
            total: nodes.len(),
        }
    }
}

impl NodeView {
    fn of(measured: &Measured<'_>, pods: Option<&RunningPods>) -> Self {
        let node = measured.node;
        Self {
            name: label(&node.name),
            roles: node
                .roles
                .iter()
                .filter(|role| !role.is_empty())
                .take(ROLES_CAP)
                .map(|role| label(role))
                .collect(),
            ready: node.ready,
            cpu: measured.cpu,
            memory: measured.memory,
            pods: pods.map(|pods| pods.by_node.get(&node.name).copied().unwrap_or_default()),
        }
    }
}

impl EventView {
    fn of(event: &Event) -> Option<Self> {
        Some(Self {
            at: event.last_at?,
            warning: event.warning,
            object: ObjectView {
                kind: label(&event.kind),
                name: label(&event.name),
                namespace: event.namespace.as_deref().map(label),
            },
            reason: label(&event.reason),
            message: clean(&event.text),
            count: event.count,
        })
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Cause {
    trouble: Option<&'static str>,
    since: Option<DateTime<Utc>>,
}

impl Cause {
    fn of(pods: &[Pod], now: DateTime<Utc>) -> Self {
        let mut unready: Vec<&Pod> = pods
            .iter()
            .filter(|pod| !pod.ready && !pod.closing && !ENDED.contains(&pod.phase.as_str()))
            .collect();
        unready.sort_by(|one, other| one.name.cmp(&other.name));
        Self {
            trouble: unready
                .iter()
                .find_map(|pod| status::trouble(pod, now))
                .map(|trouble| trouble.key()),
            since: unready
                .iter()
                .filter_map(|pod| pod.no_room_since.or(pod.unready_since))
                .min(),
        }
    }
}

type Place = (WorkloadKind, Namespace, Name);

fn place(reading: &Scope, row: &workload::Model) -> Option<Place> {
    let kind = WorkloadKind::parse(&row.kind)?;
    let namespace = Namespace::parse(&row.namespace).ok()?;
    let name = Name::parse(&row.name).ok()?;
    let by_pods = matches!(
        kind,
        WorkloadKind::Deployment | WorkloadKind::StatefulSet | WorkloadKind::DaemonSet
    );
    (by_pods && row.ready < row.wanted && reading.covers(&namespace))
        .then_some((kind, namespace, name))
}

fn places(reading: &Scope, unwell: &[workload::Model]) -> Vec<Option<Place>> {
    let mut left = ASKED;
    unwell
        .iter()
        .map(|row| {
            let place = place(reading, row).filter(|_| left > 0);
            left -= usize::from(place.is_some());
            place
        })
        .collect()
}

async fn causes(
    client: &Client,
    reading: &Scope,
    unwell: &[workload::Model],
    until: Instant,
    now: DateTime<Utc>,
) -> Vec<Cause> {
    let asked: Vec<_> = unwell
        .iter()
        .zip(places(reading, unwell))
        .map(|(row, place)| async move {
            match place {
                Some(place) => cause(client, row, place, until, now).await,
                None => Cause::default(),
            }
        })
        .collect();
    stream::iter(asked).buffered(ASKED_AT_ONCE).collect().await
}

async fn cause(
    client: &Client,
    row: &workload::Model,
    (kind, namespace, name): Place,
    until: Instant,
    now: DateTime<Utc>,
) -> Cause {
    match within(until, client.pods(kind, &namespace, &name)).await {
        Ok(pods) => Cause::of(&pods, now),
        Err(error) => {
            tracing::warn!(
                cluster = row.cluster_id,
                workload = row.id,
                reason = probe::reason(&error),
                "the pods of a workload with a problem were not read"
            );
            Cause::default()
        }
    }
}

async fn recent(sight: Sight<'_>) -> Vec<Result<Vec<Event>, Error>> {
    let Sight {
        client,
        granted,
        showing,
        until,
    } = sight;
    let (reading, secrets) = (&granted.reading(), &granted.secrets());
    let has_any = !reading.is_empty();
    let wanted = &reading.clone().common(showing.scope());
    if has_any && wanted.is_empty() {
        return vec![Ok(Vec::new())];
    }
    let is_whole = is_wide(&granted.permitted(), wanted);
    let places: Vec<Scope> = match wanted {
        Scope::Named(names) if !is_whole => names
            .iter()
            .map(|name| Scope::Named([name.clone()].into()))
            .collect(),
        Scope::All | Scope::Named(_) => vec![Scope::All],
        Scope::Except(_) => vec![wanted.clone()],
    };
    let asked: Vec<_> = places
        .into_iter()
        .map(|place| async move {
            let read = within(until, client.recent_events(&place, wanted)).await;
            read.map(|mut events| {
                events.retain(|event| {
                    let named = event.namespace.as_deref().map(Namespace::parse);
                    let namespace = named.and_then(Result::ok);
                    let is_shown = if event.warning {
                        showing.shows_problem(namespace.as_ref())
                    } else {
                        namespace
                            .as_ref()
                            .is_none_or(|namespace| showing.shows(namespace.as_str()))
                    };
                    let is_named = !event.is_about_a_namespace()
                        || reading.keeps(Namespace::parse(&event.name).ok().as_ref());
                    is_shown
                        && is_named
                        && is_open(
                            event.is_about_a_secret(),
                            namespace.as_ref(),
                            secrets.as_ref(),
                        )
                });
                events.truncate(EVENTS_CAP);
                events
            })
        })
        .collect();
    stream::iter(asked).buffered(ASKED_AT_ONCE).collect().await
}

fn is_forbidden(error: &Error) -> bool {
    matches!(error.cause(), Error::Forbidden { .. })
}

impl ProblemView {
    fn new(kind: About, name: String, reason: &str) -> Self {
        Self {
            kind,
            name,
            namespace: None,
            reason: format!("{PROBLEM}.{reason}"),
            params: BTreeMap::new(),
            since: None,
            target: None,
        }
    }

    fn param(mut self, name: &str, value: i64) -> Self {
        self.params.insert(name.to_owned(), value);
        self
    }

    fn of_authority(cluster: &str, until: DateTime<Utc>, now: DateTime<Utc>) -> Option<Self> {
        let left = until - now;
        let problem = |reason| Self::new(About::Cluster, cluster.to_owned(), reason);
        if left <= TimeDelta::zero() {
            Some(Self {
                since: Some(until),
                ..problem("authority_ended")
            })
        } else {
            (left < ENDS_SOON).then(|| problem("authority_ends").param("days", left.num_days()))
        }
    }

    fn of_node(node: &Node, reason: &str) -> Self {
        Self::new(About::Node, label(&node.name), reason)
    }

    fn of_lost(nodes: &[Measured<'_>]) -> Vec<Self> {
        nodes
            .iter()
            .filter(|measured| !measured.node.ready)
            .take(PROBLEMS_CAP)
            .map(|measured| Self {
                since: measured.node.unready_since,
                ..Self::of_node(measured.node, "node_not_ready")
            })
            .collect()
    }

    fn of_crowded(nodes: &[Measured<'_>]) -> Vec<Self> {
        nodes
            .iter()
            .flat_map(|measured| {
                [
                    (measured.node, measured.memory, "node_memory"),
                    (measured.node, measured.cpu, "node_cpu"),
                ]
            })
            .filter_map(|(node, share, reason)| {
                let share = share.filter(|share| *share > CROWDED)?;
                let percent = (share * 100.0).round() as i64;
                Some(Self::of_node(node, reason).param("percent", percent))
            })
            .take(PROBLEMS_CAP)
            .collect()
    }

    fn of_workload(row: &workload::Model, cause: &Cause) -> Self {
        let reason = match row.kind.as_str() {
            JOB => "job",
            CRON_JOB => "cron_job",
            _ if row.ready >= row.wanted => "rollout",
            _ => cause.trouble.unwrap_or(if row.status == FAILED {
                "failed"
            } else {
                "not_ready"
            }),
        };
        let problem = Self::new(About::Workload, row.name.clone(), reason)
            .param("ready", i64::from(row.ready))
            .param("wanted", i64::from(row.wanted));
        Self {
            namespace: Some(row.namespace.clone()),
            since: cause.since,
            target: Some(row.id.clone()),
            ..problem
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-25T17:00:00Z";

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().expect("a time")
    }

    fn node(name: &str, ready: bool) -> Node {
        Node {
            name: name.to_owned(),
            ready,
            unready_since: (!ready).then(|| at(NOW)),
            cordoned: false,
            roles: Vec::new(),
            version: String::new(),
            cpu: Some(4.0),
            memory: Some(1000),
            pods: Some(110),
        }
    }

    fn usage(name: &str, cpu: f64, memory: i64) -> NodeUsage {
        NodeUsage {
            name: name.to_owned(),
            cpu,
            memory,
        }
    }

    fn row(kind: &str, status: &str, ready: i32) -> workload::Model {
        workload::Model {
            id: "w1".to_owned(),
            cluster_id: "c1".to_owned(),
            namespace: "shop".to_owned(),
            kind: kind.to_owned(),
            name: "checkout".to_owned(),
            uid: String::new(),
            ready,
            wanted: 3,
            status: status.to_owned(),
            image: String::new(),
            images: json!([]),
            manager: None,
            manager_name: None,
            image_updater: false,
            system: false,
            changed_at: None,
            seen_at: at(NOW),
        }
    }

    #[test]
    fn the_authority_is_a_problem_only_in_its_last_30_days() {
        for (until, reason, days) in [
            ("2027-01-24T17:00:00Z", None, None),
            (
                "2027-01-24T16:59:59Z",
                Some("kube.cluster.problem.authority_ends"),
                Some(29),
            ),
            (
                "2026-12-25T17:00:00Z",
                Some("kube.cluster.problem.authority_ended"),
                None,
            ),
        ] {
            let found = ProblemView::of_authority("production", at(until), at(NOW));
            let shown = found.as_ref().map(|found| found.reason.as_str());
            assert_eq!(shown, reason, "{until}");
            let left = found.and_then(|found| found.params.get("days").copied());
            assert_eq!(left, days, "{until}");
        }
    }

    #[test]
    fn a_node_is_a_problem_when_it_is_lost_or_more_than_85_percent_full() {
        let nodes = [node("b", true), node("c", false), node("a", true)];
        let found = measured(&nodes, &[usage("a", 3.6, 850), usage("b", 1.0, 880)]);
        let shown: Vec<_> = ProblemView::of_lost(&found)
            .into_iter()
            .chain(ProblemView::of_crowded(&found))
            .map(|problem| (problem.name, problem.reason, problem.params))
            .collect();
        let percent = |percent: i64| BTreeMap::from([("percent".to_owned(), percent)]);
        let reason = |reason: &str| format!("{PROBLEM}.{reason}");
        assert_eq!(
            shown,
            [
                ("c".to_owned(), reason("node_not_ready"), BTreeMap::new()),
                ("a".to_owned(), reason("node_cpu"), percent(90)),
                ("b".to_owned(), reason("node_memory"), percent(88)),
            ]
        );
    }

    #[test]
    fn rows_of_nodes_are_limited_and_their_number_is_not() {
        let nodes: Vec<Node> = (0..101)
            .map(|number| node(&format!("n{number:03}"), number > 0))
            .collect();
        let shown = NodesView::of(&measured(&nodes, &[]), None);
        assert_eq!(
            (shown.rows.len(), shown.ready, shown.total),
            (100, 100, 101)
        );
        assert_eq!(shown.rows[0].name, "n000");
        assert_eq!((shown.rows[0].cpu, shown.rows[0].pods), (None, None));
        assert_eq!(capacity(&nodes), Some(11_110));
        assert_eq!(capacity(&[]), None);
    }

    #[test]
    fn a_stopped_workload_is_counted_neither_as_ready_nor_at_all() {
        let flux = || Some("flux".to_owned());
        let counted = vec![
            ("ready".to_owned(), flux(), 4),
            ("failed".to_owned(), None, 1),
            ("stopped".to_owned(), flux(), 2),
        ];
        let expected = WorkloadsView {
            ready: 4,
            total: 5,
            managed: vec![ManagedView {
                by: "flux".to_owned(),
                count: 4,
            }],
        };
        assert_eq!(WorkloadsView::of(counted), expected);
    }

    #[test]
    fn only_workloads_whose_pods_are_asked_for_spend_the_limit() {
        let mut unwell = vec![row("Job", "failed", 0), row("Deployment", "failed", 3)];
        unwell.extend((0..=ASKED).map(|_| row("Deployment", "failed", 2)));
        let found: Vec<bool> = places(&Scope::All, &unwell)
            .iter()
            .map(Option::is_some)
            .collect();
        assert_eq!(found[..2], [false, false]);
        assert_eq!(found[2..2 + ASKED], [true; ASKED]);
        assert!(!found[2 + ASKED]);
    }

    #[test]
    fn a_workload_names_what_is_wrong_as_far_as_it_is_known() {
        let memory = Cause {
            trouble: Some("out_of_memory"),
            since: Some(at(NOW)),
        };
        let unknown = Cause::default();
        for (row, cause, expected) in [
            (row("Deployment", "failed", 2), &memory, "out_of_memory"),
            (row("Deployment", "failed", 2), &unknown, "failed"),
            (row("DaemonSet", "progress", 2), &unknown, "not_ready"),
            (row("Deployment", "failed", 3), &unknown, "rollout"),
            (row("Job", "failed", 0), &unknown, "job"),
            (row("CronJob", "failed", 0), &unknown, "cron_job"),
        ] {
            let found = ProblemView::of_workload(&row, cause);
            assert_eq!(found.reason, format!("{PROBLEM}.{expected}"));
            assert_eq!(found.target.as_deref(), Some("w1"));
            assert_eq!(found.since, cause.since);
        }
    }
}
