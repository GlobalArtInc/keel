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
    CertificateFault, Client, Error, Kind, Name, Namespace, NamespaceEntry, Node, NodeUsage, Scope,
    Workload,
};
use keel_system::cron::api::{CronJob, JobRun, JobRunExt};

use crate::absent::{self, Turns};
use crate::access::{self, Granted, Refused};
use crate::address::{self, Fault};
use crate::lanes::{Closed, Lanes, Stage};
use crate::object_place::is_wide;
use crate::snapshots::Sheets;
use crate::store::Changed;
use crate::{cluster, probe, store};

pub(crate) const JOB: &str = "kube.cluster.poll";
const POLLED: &str = "kube.cluster.polled";
const WORKLOADS_CHANGED: &str = "kube.workload.polled";
const EVERY_MINUTE: &str = "* * * * *";
pub(crate) const NOT_STARTED: &str = "kube.cluster.error.detached";
const PODS_AT_ONCE: usize = 4;
pub(crate) const PLACES_AT_ONCE: usize = 4;
const MAX_OBJECTS: usize = 20_000;
const PER_CLUSTER: Duration = Duration::from_secs(45);
const SYSTEM_PREFIX: &str = "kube-";

pub(crate) type Place = (&'static str, Option<String>);

pub(crate) struct Counted {
    pub total: Option<i32>,
    pub read: Option<i32>,
}

pub(crate) struct Reading {
    pub version: String,
    pub nodes: Option<Nodes>,
    pub usage: Option<Usage>,
    pub namespaces: Option<Counted>,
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
        Error::Certificate(_)
        | Error::TooLarge
        | Error::NoWebSocket(_)
        | Error::Closed
        | Error::Unsent(_) => ("error", ""),
        Error::NotFound { text }
        | Error::Conflict { text }
        | Error::Exists { text }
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
    let permitted = granted.permitted();
    let way = Way::of(granted);
    let listed = Kind::ALL.map(|kind| list(client, kind, &way, until));
    let (nodes, usage, namespaces, applications, listed) = tokio::join!(
        within(until, client.nodes()),
        within(until, client.node_usage()),
        within(until, client.namespaces()),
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
    let namespaces = match namespaces {
        Ok(found) => Some(Counted::of(&way.reading, Some(&found))),
        Err(error) => {
            tracing::warn!(cluster, error = %error, "the namespaces were not counted");
            matches!(error.cause(), Error::Forbidden { .. })
                .then(|| Counted::of(&way.reading, None))
        }
    };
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
        namespaces,
        workloads,
        complete,
        applications_read,
        kinds: None,
    }
}

impl Counted {
    fn of(reading: &Scope, found: Option<&[NamespaceEntry]>) -> Self {
        let is_read = |entry: &&NamespaceEntry| {
            Namespace::parse(&entry.name).is_ok_and(|name| reading.covers(&name))
        };
        Self {
            total: found.map(|found| number(found.len())),
            read: match (found, reading) {
                (Some(found), _) => Some(number(found.iter().filter(is_read).count())),
                (None, Scope::Named(names)) => Some(number(names.len())),
                (None, Scope::All | Scope::Except(_)) => None,
            },
        }
    }
}

pub(crate) struct Way {
    reading: Scope,
    whole: Option<Scope>,
    places: BTreeSet<Namespace>,
}

impl Way {
    pub(crate) fn of(granted: &Granted) -> Self {
        let reading = granted.reading();
        let whole = match &reading {
            Scope::All | Scope::Except(_) => Some(reading.clone()),
            Scope::Named(_) => is_wide(&granted.permitted(), &reading).then_some(Scope::All),
        };
        let places = match (&whole, &granted.scope) {
            (None, _) => reading.clone(),
            (Some(_), Scope::Named(_)) => granted.placed(),
            (Some(_), Scope::All | Scope::Except(_)) => Scope::Named(BTreeSet::new()),
        };
        Self {
            places: match places {
                Scope::Named(names) => names,
                Scope::All | Scope::Except(_) => BTreeSet::new(),
            },
            reading,
            whole,
        }
    }

    fn holds(&self, workload: &Workload) -> bool {
        Namespace::parse(&workload.namespace).is_ok_and(|home| self.reading.covers(&home))
    }

    fn whole_of(&self, kind: Kind) -> Vec<Place> {
        match &self.reading {
            Scope::All | Scope::Except(_) => vec![(kind.as_str(), None)],
            Scope::Named(names) => names.iter().map(|name| alone(kind, name)).collect(),
        }
    }
}

fn alone(kind: Kind, namespace: &Namespace) -> Place {
    (kind.as_str(), Some(namespace.as_str().to_owned()))
}

pub(crate) async fn list(
    client: &Client,
    kind: Kind,
    way: &Way,
    until: Instant,
) -> (Vec<Workload>, Vec<Place>) {
    if let Some(whole) = &way.whole {
        match within(until, client.workloads(kind, whole)).await {
            Ok(mut found) => {
                found.retain(|workload| way.holds(workload));
                return (found, way.whole_of(kind));
            }
            Err(Error::Forbidden { .. }) if !way.places.is_empty() => {}
            Err(error) => {
                tracing::warn!(kind = kind.as_str(), error = %error, "a kind of workloads was not read");
                return (Vec::new(), Vec::new());
            }
        }
    }
    let mut found = Vec::new();
    let mut complete = Vec::new();
    let asked: Vec<_> = way
        .places
        .iter()
        .map(|namespace| async move {
            let scope = Scope::Named(BTreeSet::from([namespace.clone()]));
            let read = within(until, client.workloads(kind, &scope)).await;
            (namespace, read)
        })
        .collect();
    let mut asked = stream::iter(asked).buffer_unordered(PLACES_AT_ONCE);
    while let Some((namespace, read)) = asked.next().await {
        match read {
            Ok(listed) => {
                found.extend(listed.into_iter().filter(|workload| way.holds(workload)));
                complete.push(alone(kind, namespace));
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

fn number(count: usize) -> i32 {
    i32::try_from(count).unwrap_or(i32::MAX)
}

fn counted(nodes: &[Node]) -> Nodes {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn named(names: &[String]) -> BTreeSet<Namespace> {
        let named = |name: &String| Namespace::parse(name).expect("a namespace");
        names.iter().map(named).collect()
    }

    #[test]
    fn a_poll_asks_for_all_at_once_or_for_each_namespace_by_what_it_may_and_should_read() {
        let texts = |names: &[&str]| -> Vec<String> {
            names.iter().map(|name| (*name).to_owned()).collect()
        };
        let none: &[String] = &[];
        let many: Vec<String> = (0..21).map(|place| format!("n{place}")).collect();
        let shop = texts(&["shop"]);
        let both = texts(&["bank", "shop"]);
        let hidden = Scope::Except(named(&texts(&["bank"])));
        let except = Some(json!({ "mode": "except", "namespaces": ["bank"] }));
        let only = |names: &[String]| Some(json!({ "mode": "only", "namespaces": names }));
        for (access, namespaces, reads, whole, places) in [
            ("view", None, None, Some(Scope::All), none),
            ("view", None, except.clone(), Some(hidden.clone()), none),
            ("view", None, only(&shop), None, &shop[..]),
            ("view", None, only(&many[..20]), None, &many[..20]),
            ("view", None, only(&many), Some(Scope::All), none),
            ("view", Some(&both), except.clone(), None, &shop[..]),
            ("view", Some(&shop), only(&both[..1]), None, none),
            ("work", Some(&both), None, Some(Scope::All), &both[..]),
            ("work", Some(&both), except, Some(hidden), &shop[..]),
        ] {
            let row = cluster::Model {
                namespaces: namespaces.map(|names| json!(names)),
                reads,
                ..cluster::sample(access)
            };
            let way = Way::of(&Granted::stored(&row).expect("the rights"));
            let asked = (way.whole, way.places);
            assert_eq!(asked, (whole, named(places)), "{access} {:?}", row.reads);
        }
    }
}
