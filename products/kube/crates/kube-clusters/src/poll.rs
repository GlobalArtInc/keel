use std::collections::BTreeSet;
use std::sync::OnceLock;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::future::join_all;
use keel::sdk::futures::stream::{self, StreamExt};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::system::{Caller, CallerOptions, SecretCipher};
use keel::sdk::tokio;
use keel::sdk::tokio::sync::oneshot;
use keel::sdk::tokio::time::{Instant, timeout_at};
use keel_kube_client::ownership::{self, Application};
use keel_kube_client::status::{self, Status};
use keel_kube_client::{
    CertificateFault, Client, Error, Kind, Name, Namespace, Node, NodeUsage, Scope, Workload,
};
use keel_system::cron::api::{CronJob, JobRun, JobRunExt};

use crate::absent::{self, Turns};
use crate::access::{self, Granted, Refused};
use crate::address::{self, Fault};
use crate::lanes::{Closed, Lanes, Stage};
use crate::snapshots::Sheets;
use crate::store::Changed;
use crate::{cluster, probe, store};

pub(crate) const JOB: &str = "kube.cluster.poll";
const POLLED: &str = "kube.cluster.polled";
const WORKLOADS_CHANGED: &str = "kube.workload.polled";
const EVERY_MINUTE: &str = "* * * * *";
pub(crate) const NOT_STARTED: &str = "kube.cluster.error.detached";
const PODS_AT_ONCE: usize = 4;
const MAX_OBJECTS: usize = 20_000;
const PER_CLUSTER: Duration = Duration::from_secs(45);
const SYSTEM_PREFIX: &str = "kube-";

pub(crate) type Place = (&'static str, Option<String>);

pub(crate) struct Reading {
    pub version: String,
    pub nodes: Option<Nodes>,
    pub usage: Option<Usage>,
    pub workloads: Vec<Found>,
    pub complete: BTreeSet<Place>,
    pub applications_read: bool,
    pub kinds: Option<BTreeSet<&'static str>>,
}

pub(crate) struct Nodes {
    pub total: i32,
    pub ready: i32,
    pub cpu: Option<f32>,
    pub memory: Option<i64>,
}

pub(crate) struct Usage {
    pub cpu: f32,
    pub memory: i64,
}

pub(crate) struct Found {
    pub namespace: String,
    pub kind: &'static str,
    pub name: String,
    pub uid: String,
    pub ready: i32,
    pub wanted: i32,
    pub status: &'static str,
    pub images: Vec<String>,
    pub manager: Option<&'static str>,
    pub manager_name: Option<String>,
    pub image_updater: bool,
    pub system: bool,
    pub changed_at: Option<DateTime<Utc>>,
    pub pods_unread: bool,
}

pub(crate) struct Failure {
    pub state: &'static str,
    pub reason: String,
    pub error: String,
}

pub(crate) enum Visit {
    Gone,
    Overtaken,
    Done {
        changed: Changed,
        failure: Option<String>,
    },
}

pub(crate) struct Herald {
    pub caller: Arc<dyn Caller>,
    pub principal: Principal,
    pub request_id: String,
}

#[derive(Default)]
pub(crate) struct Poller {
    attached: OnceLock<Arc<Attached>>,
    lanes: Lanes,
    sheets: Arc<Sheets>,
}

struct Attached {
    cipher: Arc<dyn SecretCipher>,
    settings: Arc<dyn SettingsSource>,
    clock: Arc<dyn Clock>,
    components: Arc<dyn Components>,
    turns: Turns,
}

impl Poller {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.attached.set(Arc::new(Attached {
            cipher: ctx.require::<dyn SecretCipher>()?,
            settings: ctx.require::<dyn SettingsSource>()?,
            clock: ctx.require::<dyn Clock>()?,
            components: ctx.require::<dyn Components>()?,
            turns: Turns::default(),
        }));
        Ok(())
    }

    pub(crate) fn sheets(&self) -> Arc<Sheets> {
        Arc::clone(&self.sheets)
    }

    pub(crate) async fn stop(&self) {
        self.sheets.stop().await;
        self.lanes.stop().await;
    }

    pub(crate) fn job(self: Arc<Self>) -> CronJob {
        CronJob::new(JOB, EVERY_MINUTE, move |run| {
            let poller = Arc::clone(&self);
            async move { poller.start(run).await }
        })
    }

    fn attached(&self) -> Result<&Arc<Attached>> {
        self.attached
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))
    }

    pub(crate) fn once(
        &self,
        db: Db,
        id: &str,
        herald: Herald,
    ) -> Result<std::result::Result<oneshot::Receiver<Result<Visit>>, Closed>> {
        let attached = Arc::clone(self.attached()?);
        Ok(self
            .lanes
            .hand(id, attached.once(db, id.to_owned(), herald)))
    }

    pub(crate) fn stage(&self, id: &str) -> Option<Stage> {
        self.lanes.stage(id)
    }

    async fn start(&self, run: JobRun) -> Result<()> {
        self.sheets.sweep();
        let attached = self.attached()?;
        if !attached.components.shown(JOB) {
            return Ok(());
        }
        let ids: Vec<String> = cluster::Entity::find()
            .select_only()
            .column(cluster::Column::Id)
            .filter(cluster::Column::CredentialSealed.is_not_null())
            .order_by_asc(cluster::Column::Id)
            .into_tuple()
            .all(&run.db())
            .await?;
        attached.turns.keep(&ids);
        for id in ids {
            let (attached, run, cluster) = (Arc::clone(attached), run.clone(), id.clone());
            self.lanes.start(&id, async move {
                if let Err(error) = attached.poll(&run, &cluster).await {
                    tracing::warn!(cluster, error = %error, "a cluster was not polled; the former rows stay");
                }
            });
        }
        Ok(())
    }
}

impl Herald {
    async fn tell(self, cluster: &str, changed: &Changed) {
        let options = CallerOptions {
            request_id: Some(self.request_id),
            task: None,
        };
        let told = self
            .caller
            .call(self.principal, POLLED, changed.told(), options)
            .await;
        if let Err(error) = told {
            tracing::warn!(cluster, error = %error, "the change of a cluster was not announced");
        }
    }
}

impl Attached {
    async fn poll(&self, run: &JobRun, id: &str) -> Result<()> {
        let visit = self.visit(&run.db(), id).await?;
        if let Visit::Done { changed, .. } = visit
            && changed.any()
        {
            run.invoke(POLLED, changed.told()).await?;
        }
        Ok(())
    }

    async fn once(self: Arc<Self>, db: Db, id: String, herald: Herald) -> Result<Visit> {
        let visit = self.visit(&db, &id).await?;
        if let Visit::Done { changed, .. } = &visit
            && changed.any()
        {
            herald.tell(&id, changed).await;
        }
        Ok(visit)
    }

    async fn visit(&self, db: &Db, id: &str) -> Result<Visit> {
        let Some(row) = cluster::Entity::find_by_id(id).one(db).await? else {
            return Ok(Visit::Gone);
        };
        let now = self.clock.now();
        let until = Instant::now() + PER_CLUSTER;
        let is_due = self.turns.is_due(&row, now);
        let outcome = match Granted::stored(&row) {
            Ok(granted) => {
                let panel = address::panel(self.settings.as_ref(), db).await?;
                let opening = access::client(&row, self.cipher.as_ref(), panel.as_ref());
                match timeout_at(until, opening).await {
                    Ok(Ok(client)) => read(&client, &granted, &row.id, now, until, is_due).await,
                    Ok(Err(refused)) => Err(unopened(refused)),
                    Err(_) => Err(failed(&Error::Timeout { sent: false })),
                }
            }
            Err(refused) => Err(unopened(refused)),
        };
        let is_asked = is_due && outcome.is_ok();
        let failure = outcome.as_ref().err().map(|failure| failure.reason.clone());
        let written = store::write(db, &row, outcome, now).await?;
        if is_asked && written.is_some() {
            self.turns.took(&row, now);
        }
        Ok(match written {
            Some(changed) => Visit::Done { changed, failure },
            None => Visit::Overtaken,
        })
    }
}

async fn within<T>(
    until: Instant,
    call: impl Future<Output = std::result::Result<T, Error>>,
) -> std::result::Result<T, Error> {
    timeout_at(until, call)
        .await
        .unwrap_or(Err(Error::Timeout { sent: true }))
}

fn unopened(refused: Refused) -> Failure {
    Failure {
        state: if refused == Refused::Address(Fault::Unresolved) {
            "silent"
        } else {
            "error"
        },
        reason: refused.key().to_owned(),
        error: refused.key().to_owned(),
    }
}

fn failed(error: &Error) -> Failure {
    let (state, text) = match error.cause() {
        Error::Unreachable { text, .. } => ("silent", text.as_str()),
        Error::Timeout { .. } => ("silent", ""),
        Error::Unauthorized { text } | Error::Forbidden { text, .. } => ("refused", text.as_str()),
        Error::Certificate(CertificateFault::ClientRefused) => ("refused", ""),
        Error::Certificate(_) | Error::TooLarge | Error::Unsent(_) => ("error", ""),
        Error::NotFound { text }
        | Error::Conflict { text }
        | Error::Invalid { text, .. }
        | Error::Broken { text, .. } => ("error", text.as_str()),
    };
    let reason = probe::reason(error);
    Failure {
        state,
        error: if text.is_empty() {
            reason.clone()
        } else {
            format!("{reason}: {text}")
        },
        reason,
    }
}

async fn read(
    client: &Client,
    granted: &Granted,
    cluster: &str,
    now: DateTime<Utc>,
    until: Instant,
    is_due: bool,
) -> std::result::Result<Reading, Failure> {
    let version = within(until, client.version())
        .await
        .map_err(|error| failed(&error))?;
    let kinds = async {
        if is_due {
            absent::ask(client, cluster, until).await
        } else {
            None
        }
    };
    let (reading, kinds) = tokio::join!(
        gathered(client, granted, cluster, version.text, now, until),
        kinds,
    );
    Ok(Reading { kinds, ..reading })
}

async fn gathered(
    client: &Client,
    granted: &Granted,
    cluster: &str,
    version: String,
    now: DateTime<Utc>,
    until: Instant,
) -> Reading {
    let narrowed = match &granted.scope {
        Scope::Named(names) => Some(names),
        Scope::All | Scope::Except(_) => None,
    };
    let permitted = granted.permitted();
    let view_only = permitted != Scope::All;
    let listed = Kind::ALL.map(|kind| list(client, kind, narrowed, view_only, until));
    let (nodes, usage, applications, listed) = tokio::join!(
        within(until, client.nodes()),
        within(until, client.node_usage()),
        within(until, client.applications(&permitted)),
        join_all(listed),
    );
    let applications_read = applications.is_ok();
    let applications = applications
        .inspect_err(|error| tracing::warn!(cluster, error = %error, "the Argo CD applications were not read"))
        .ok()
        .flatten()
        .unwrap_or_default();
    let nodes = nodes
        .inspect_err(|error| tracing::warn!(cluster, error = %error, "the nodes were not read"))
        .ok()
        .map(|nodes| counted(&nodes));
    let usage = usage
        .inspect_err(|error| tracing::warn!(cluster, error = %error, "the load was not read"))
        .ok()
        .flatten()
        .and_then(|usage| used(&usage));
    let mut complete = BTreeSet::new();
    let mut workloads = Vec::new();
    let mut left = MAX_OBJECTS;
    let mut crowded_out = Vec::new();
    for (kind, (found, read)) in Kind::ALL.into_iter().zip(listed) {
        let Some(rest) = left.checked_sub(found.len()) else {
            crowded_out.push(kind.as_str());
            continue;
        };
        left = rest;
        workloads.extend(found);
        complete.extend(read);
    }
    if !crowded_out.is_empty() {
        let kinds = crowded_out.join(", ");
        tracing::warn!(cluster, kinds, "these kinds do not fit into one poll");
    }
    let asked: Vec<_> = workloads
        .into_iter()
        .filter(|workload| {
            Namespace::parse(&workload.namespace).is_ok() && Name::parse(&workload.name).is_ok()
        })
        .map(|workload| judged(client, workload, now, until))
        .collect();
    let outcomes: Vec<_> = stream::iter(asked)
        .buffer_unordered(PODS_AT_ONCE)
        .collect()
        .await;
    let mut unread = outcomes.iter().filter_map(|(_, _, error)| error.as_ref());
    if let Some(error) = unread.next() {
        let workloads = unread.count() + 1;
        tracing::warn!(cluster, workloads, error = %error, "the pods of some workloads were not read");
    }
    let workloads: Vec<Found> = outcomes
        .into_iter()
        .map(|(workload, status, error)| found(workload, status, error.is_some(), &applications))
        .collect();
    Reading {
        version,
        nodes,
        usage,
        workloads,
        complete,
        applications_read,
        kinds: None,
    }
}

async fn list(
    client: &Client,
    kind: Kind,
    narrowed: Option<&BTreeSet<Namespace>>,
    view_only: bool,
    until: Instant,
) -> (Vec<Workload>, Vec<Place>) {
    if !(view_only && narrowed.is_some()) {
        match within(until, client.workloads(kind, &Scope::All)).await {
            Ok(found) => return (found, vec![(kind.as_str(), None)]),
            Err(Error::Forbidden { .. }) if narrowed.is_some() => {}
            Err(error) => {
                tracing::warn!(kind = kind.as_str(), error = %error, "a kind of workloads was not read");
                return (Vec::new(), Vec::new());
            }
        }
    }
    let mut found = Vec::new();
    let mut complete = Vec::new();
    for namespace in narrowed.into_iter().flatten() {
        let scope = Scope::Named(BTreeSet::from([namespace.clone()]));
        match within(until, client.workloads(kind, &scope)).await {
            Ok(listed) => {
                found.extend(listed);
                complete.push((kind.as_str(), Some(namespace.as_str().to_owned())));
            }
            Err(error) => {
                tracing::warn!(kind = kind.as_str(), namespace = %namespace, error = %error, "a kind of workloads was not read");
            }
        }
    }
    (found, complete)
}

async fn judged(
    client: &Client,
    workload: Workload,
    now: DateTime<Utc>,
    until: Instant,
) -> (Workload, Status, Option<Error>) {
    let status = status::of(&workload, &[], now);
    let by_pods = matches!(
        workload.kind,
        Kind::Deployment | Kind::StatefulSet | Kind::DaemonSet
    );
    if status != Status::Progress || !by_pods {
        return (workload, status, None);
    }
    let (Ok(namespace), Ok(name)) = (
        Namespace::parse(&workload.namespace),
        Name::parse(&workload.name),
    ) else {
        return (workload, status, None);
    };
    match within(until, client.pods(workload.kind, &namespace, &name)).await {
        Ok(pods) => {
            let status = status::of(&workload, &pods, now);
            (workload, status, None)
        }
        Err(error) => (workload, status, Some(error)),
    }
}

fn found(
    workload: Workload,
    status: Status,
    pods_unread: bool,
    applications: &[Application],
) -> Found {
    let owner = ownership::of(&workload, applications);
    Found {
        system: is_system(&workload.namespace),
        kind: workload.kind.as_str(),
        uid: plain(&workload.uid),
        ready: workload.ready,
        wanted: workload.wanted,
        status: status.key(),
        images: workload.images.iter().map(|image| plain(image)).collect(),
        manager: owner.as_ref().map(|owner| owner.tool.manager()),
        manager_name: owner.map(|owner| plain(&owner.name)),
        image_updater: workload.image_updater,
        changed_at: workload.changed_at,
        pods_unread,
        namespace: workload.namespace,
        name: workload.name,
    }
}

pub(crate) fn is_system(namespace: &str) -> bool {
    namespace.starts_with(SYSTEM_PREFIX)
}

fn plain(text: &str) -> String {
    text.chars().filter(|sign| !sign.is_control()).collect()
}

fn counted(nodes: &[Node]) -> Nodes {
    let number = |count: usize| i32::try_from(count).unwrap_or(i32::MAX);
    Nodes {
        total: number(nodes.len()),
        ready: number(nodes.iter().filter(|node| node.ready).count()),
        cpu: nodes
            .iter()
            .filter_map(|node| node.cpu)
            .reduce(|sum, cpu| sum + cpu)
            .map(|cpu| cpu as f32),
        memory: nodes
            .iter()
            .filter_map(|node| node.memory)
            .reduce(i64::saturating_add),
    }
}

fn used(usage: &[NodeUsage]) -> Option<Usage> {
    (!usage.is_empty()).then(|| Usage {
        cpu: usage.iter().map(|node| node.cpu).sum::<f64>() as f32,
        memory: usage
            .iter()
            .fold(0_i64, |sum, node| sum.saturating_add(node.memory)),
    })
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterPolled")]
struct Polled {
    cluster: bool,
    workloads: bool,
}

pub(crate) fn polled() -> FunctionDef {
    function::<Polled, Polled>(POLLED)
        .kind(keel::types::Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Polled>| async move {
            let &Polled { cluster, workloads } = call.params();
            if cluster {
                call.emit(POLLED, &json!({}))?;
            }
            if workloads {
                call.emit(WORKLOADS_CHANGED, &json!({}))?;
            }
            Ok(Polled { cluster, workloads })
        })
}
