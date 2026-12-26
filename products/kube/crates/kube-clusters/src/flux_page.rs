use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::future::join_all;
use keel::sdk::system::Texts;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::catalog::{self, Entry, KINDS};
use keel_kube_client::{
    Cell, Client, Error, FluxObject, FluxObjects, FluxState, Namespace, ObjectKind, Scope,
};

use crate::api::Stored;
use crate::kinds::SECTIONS;
use crate::object_list::READ;
use crate::object_place::{Gate, ObjectAddress, Refusal};
use crate::probe;
use crate::served::ServedKinds;
use crate::showing::{LONGEST, NamespacesView, Showing};
use crate::snapshots::{Key, Line, Loaded, Missed, ROWS, Sheet, Sheets};
use crate::workload_page::within;

const OVERVIEW: &str = "kube.flux.overview";
const PATH: &str = "kube/resources/flux/overview";
const ABSENT: &str = "kube.flux.absent";
pub(crate) const CLOSED: &str = "kube.cluster.error.forbidden";
pub(crate) const TOOLKIT: &str = ".toolkit.fluxcd.io";
const COUNTS: &str = "counts";
const FAILURE: &str = "failure";
const PAUSE: &str = "pause";
const CHANGE: &str = "change";
const ROLES: [&str; 4] = [COUNTS, FAILURE, PAUSE, CHANGE];
const FAILURES_CAP: usize = 50;
const SUSPENDED_CAP: usize = 50;
const LATEST_CAP: usize = 10;
const FAILED_PLACE: usize = 2;

type Step = (&'static Entry, Scope);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeFluxPick")]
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
    rename = "KubeFlux",
    rename_all = "camelCase"
)]
struct Shown {
    cluster: ClusterView,
    refusal: Option<RefusalView>,
    namespaces: NamespacesView,
    counts: Vec<CountView>,
    failures: Vec<FailureView>,
    failed: usize,
    elsewhere: usize,
    suspended: Vec<SuspendedView>,
    latest: Vec<LatestView>,
    applied_unknown: bool,
    denied: Vec<&'static str>,
    unread: Vec<&'static str>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeFluxCluster")]
struct ClusterView {
    id: String,
    name: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeFluxRefusal")]
struct RefusalView {
    reason: &'static str,
    title: String,
    text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeFluxFamily",
    rename_all = "snake_case"
)]
enum Family {
    Kustomization,
    HelmRelease,
    Source,
    Image,
    Notification,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeFluxCount")]
struct CountView {
    kind: Family,
    total: usize,
    ready: usize,
    failed: usize,
    progressing: usize,
    suspended: usize,
    screen: Option<&'static str>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeFluxFailure")]
struct FailureView {
    kind: &'static str,
    name: String,
    namespace: String,
    object: Option<String>,
    reason: Option<String>,
    message: Option<String>,
    revision: Option<String>,
    since: Option<DateTime<Utc>>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeFluxSuspended")]
struct SuspendedView {
    kind: &'static str,
    name: String,
    namespace: String,
    object: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeFluxLatest",
    rename_all = "camelCase"
)]
struct LatestView {
    kind: &'static str,
    name: String,
    namespace: String,
    object: Option<String>,
    revision: String,
    applied_at: DateTime<Utc>,
}

#[derive(Clone)]
pub(crate) struct Flux {
    stored: Arc<Stored>,
    sheets: Arc<Sheets>,
}

pub(crate) fn register(r: &mut Registrar, flux: Flux) {
    r.function(overview(flux)).menu(
        MenuNode::new(PATH, OVERVIEW)
            .label("kube.menu.overview")
            .order(10),
    );
}

fn overview(flux: Flux) -> FunctionDef {
    function::<Pick, Shown>(OVERVIEW)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("cluster")
        .unowned()
        .handler(move |call: Call<Pick>| {
            let flux = flux.clone();
            async move {
                let cluster = call.params().cluster;
                let showing = Showing::of_param(call.params().namespaces.as_deref())?;
                let gate = Gate::read(call.db(), cluster).await?;
                let mut shown = Shown::empty(&gate, &showing);
                match flux.sheet(call.db(), &gate).await? {
                    Ok(sheet) => shown.fill(cluster, &sheet, &showing),
                    Err(refusal) => {
                        let texts = call.require::<dyn Texts>()?;
                        let lang = call.principal().lang.as_str();
                        shown.refusal = Some(RefusalView::of(&refusal, texts.as_ref(), lang));
                    }
                }
                Ok(shown)
            }
        })
}

fn kinds() -> impl Iterator<Item = &'static Entry> {
    KINDS.iter().filter(|entry| Family::of(entry).is_some())
}

impl Family {
    const ALL: [Self; 5] = [
        Self::Kustomization,
        Self::HelmRelease,
        Self::Source,
        Self::Image,
        Self::Notification,
    ];

    fn of(entry: &Entry) -> Option<Self> {
        match entry.group.strip_suffix(TOOLKIT)? {
            "kustomize" => Some(Self::Kustomization),
            "helm" => Some(Self::HelmRelease),
            "source" => Some(Self::Source),
            "image" => Some(Self::Image),
            "notification" => Some(Self::Notification),
            _ => None,
        }
    }

    fn applies(self) -> bool {
        matches!(self, Self::Kustomization | Self::HelmRelease)
    }

    fn screen(self) -> Option<&'static str> {
        SECTIONS
            .iter()
            .find(|section| {
                let mut kinds = section.kinds.iter().filter_map(|id| catalog::by_id(id));
                kinds.any(|entry| Self::of(entry) == Some(self))
            })
            .map(|section| section.function)
    }
}

impl Flux {
    pub(crate) fn new(stored: Arc<Stored>, sheets: Arc<Sheets>) -> Self {
        Self { stored, sheets }
    }

    async fn sheet(&self, db: &Db, gate: &Gate) -> Result<Loaded> {
        let mut steps: Vec<Step> = Vec::new();
        for entry in kinds() {
            match gate.list(entry, &BTreeSet::new()) {
                Ok(scope) => steps.push((entry, scope)),
                Err(refusal) => return Ok(Err(refusal)),
            }
        }
        let reads = steps.iter().map(|(entry, scope)| (entry.id, scope));
        let key = Key::new(gate.row(), OVERVIEW, reads);
        if let Some(sheet) = self.sheets.fresh(&key) {
            return Ok(Ok(sheet));
        }
        let opening = self.stored.opening(db, gate.row().clone()).await?;
        let gate = gate.clone();
        let load = move |until: Instant| async move {
            let client = opening.client().await?;
            gathered(&client, &gate, &steps, until).await
        };
        Ok(self.sheets.read(key, load).await)
    }
}

async fn gathered(
    client: &Client,
    gate: &Gate,
    steps: &[Step],
    until: Instant,
) -> Result<Sheet, Refusal> {
    let served = ServedKinds::default();
    let parts: Vec<_> = steps
        .iter()
        .map(|(entry, scope)| part(client, gate, entry, scope, &served, until))
        .collect();
    let (mut lines, mut missed) = (Vec::new(), Vec::new());
    for ((entry, _), read) in steps.iter().zip(join_all(parts).await) {
        let refusal = match read {
            Ok(found) => {
                lines.extend(summed(entry, &found.objects));
                if found.cut {
                    Some(Refusal::Silent(probe::reason(&Error::TooLarge)))
                } else {
                    let is_closed = !found.closed.is_empty();
                    is_closed.then(|| Refusal::Silent(CLOSED.to_owned()))
                }
            }
            Err(refusal) => Some(refusal),
        };
        missed.extend(refusal.map(|refusal| Missed {
            kind: entry.kind,
            refusal,
        }));
    }
    missed.retain(|one| one.refusal != Refusal::Absent);
    if lines.is_empty() {
        let first = missed.into_iter().next();
        return Err(first.map_or(Refusal::Absent, |one| one.refusal));
    }
    lines.sort_by(|one: &Line, other| {
        role(one)
            .cmp(&role(other))
            .then_with(|| ordered(one, other))
    });
    Ok(Sheet::new(lines, false, missed))
}

async fn part(
    client: &Client,
    gate: &Gate,
    entry: &'static Entry,
    wanted: &Scope,
    served: &ServedKinds,
    until: Instant,
) -> Result<FluxObjects, Refusal> {
    let scope = gate.way(entry, wanted)?;
    match within(until, objects(client, entry, &scope)).await {
        Ok(mut found) => {
            let objects = &mut found.objects;
            objects.retain(|object| wanted.keeps(object.namespace.as_ref()));
            Ok(found)
        }
        Err(error) => Err(refused(client, gate, entry, served, until, &error).await),
    }
}

pub(crate) async fn refused(
    client: &Client,
    gate: &Gate,
    entry: &'static Entry,
    served: &ServedKinds,
    until: Instant,
    error: &Error,
) -> Refusal {
    let is_forbidden = matches!(error.cause(), Error::Forbidden { .. });
    if is_forbidden && !served.may_have(client, entry, until).await {
        return Refusal::Absent;
    }
    let refusal = gate.refusal(error);
    if refusal != Refusal::Absent {
        let cluster = gate.row().id.as_str();
        tracing::warn!(cluster, kind = entry.id, error = %error, "a kind of Flux was not read");
    }
    refusal
}

pub(crate) async fn objects(
    client: &Client,
    entry: &'static Entry,
    scope: &Scope,
) -> Result<FluxObjects, Error> {
    let mut read = Err(Error::NotFound {
        text: entry.kind.to_owned(),
    });
    for &version in entry.versions {
        let kind = ObjectKind::new(
            entry.group,
            version,
            entry.plural,
            entry.kind,
            entry.namespaced,
        );
        read = client.flux_objects(&kind, scope, ROWS).await;
        if !matches!(read, Err(Error::NotFound { .. })) {
            break;
        }
    }
    read
}

fn summed(entry: &'static Entry, objects: &[FluxObject]) -> Vec<Line> {
    let mut placed: BTreeMap<Option<&Namespace>, Vec<&FluxObject>> =
        BTreeMap::from([(None, Vec::new())]);
    for object in objects {
        let home = object.namespace.as_ref();
        placed.entry(home).or_default().push(object);
    }
    placed
        .into_iter()
        .flat_map(|(home, objects)| summed_in(entry, home, &objects))
        .collect()
}

fn summed_in(
    entry: &'static Entry,
    home: Option<&Namespace>,
    objects: &[&FluxObject],
) -> Vec<Line> {
    let in_state = |state: FluxState| {
        let objects = objects.iter().copied();
        objects.filter(move |object| object.state == state)
    };
    let count = |state| Some(Cell::Number(in_state(state).count() as f64));
    let mut lines = vec![Line {
        pause_unread: false,
        kind: entry,
        uid: String::new(),
        name: String::new(),
        object: None,
        namespace: home.cloned(),
        created_at: None,
        cells: vec![
            Some(Cell::Text(COUNTS.to_owned())),
            count(FluxState::Ready),
            count(FluxState::Failed),
            count(FluxState::Progressing),
            count(FluxState::Suspended),
            Some(Cell::Flag(
                objects.iter().any(|object| object.applied_unknown),
            )),
        ],
    }];
    lines.extend(newest(
        in_state(FluxState::Failed)
            .map(|object| {
                let said = [&object.revision, &object.reason, &object.message];
                noted(entry, FAILURE, object, object.since, &said)
            })
            .collect(),
        FAILURES_CAP,
    ));
    lines.extend(newest(
        in_state(FluxState::Suspended)
            .map(|object| noted(entry, PAUSE, object, None, &[]))
            .collect(),
        SUSPENDED_CAP,
    ));
    if Family::of(entry).is_some_and(Family::applies) {
        let changes = objects.iter().filter_map(|object| {
            let applied = object.applied.as_ref()?;
            let revision = Some(applied.revision.clone());
            Some(noted(entry, CHANGE, object, Some(applied.at), &[&revision]))
        });
        lines.extend(newest(changes.collect(), LATEST_CAP));
    }
    lines
}

fn noted(
    kind: &'static Entry,
    role: &str,
    object: &FluxObject,
    at: Option<DateTime<Utc>>,
    said: &[&Option<String>],
) -> Line {
    let said = said.iter().map(|text| (*text).clone().map(Cell::Text));
    Line {
        pause_unread: false,
        kind,
        uid: String::new(),
        name: object.name.clone(),
        object: object.object.clone(),
        namespace: object.namespace.clone(),
        created_at: at,
        cells: [Some(Cell::Text(role.to_owned()))]
            .into_iter()
            .chain(said)
            .collect(),
    }
}

fn newest(mut lines: Vec<Line>, cap: usize) -> Vec<Line> {
    lines.sort_by(ordered);
    lines.truncate(cap);
    lines
}

fn place(line: &Line) -> (Option<&Namespace>, &str, &str) {
    (line.namespace.as_ref(), &line.name, line.kind.kind)
}

fn ordered(one: &Line, other: &Line) -> Ordering {
    other
        .created_at
        .cmp(&one.created_at)
        .then_with(|| place(one).cmp(&place(other)))
}

fn role(line: &Line) -> Option<usize> {
    let Some(Cell::Text(own)) = line.cell(0) else {
        return None;
    };
    ROLES.iter().position(|role| role == own)
}

fn text(line: &Line, place: usize) -> Option<String> {
    match line.cell(place)? {
        Cell::Text(text) => Some(text.clone()),
        Cell::Number(_) | Cell::Flag(_) => None,
    }
}

fn number(line: &Line, place: usize) -> usize {
    match line.cell(place) {
        Some(Cell::Number(number)) => *number as usize,
        Some(Cell::Text(_) | Cell::Flag(_)) | None => 0,
    }
}

fn noted_as<'s>(sheet: &'s Sheet, role: &str) -> Vec<&'s Line> {
    let is_own = |line: &&Line| matches!(line.cell(0), Some(Cell::Text(own)) if own == role);
    let mut lines: Vec<&Line> = sheet.lines.iter().filter(is_own).collect();
    lines.sort_by(|one, other| ordered(one, other));
    lines
}

fn is_shown(line: &Line, showing: &Showing) -> bool {
    let home = line.namespace.as_ref();
    home.is_none_or(|home| showing.shows(home.as_str()))
}

fn address(cluster: Id, line: &Line) -> Option<String> {
    let name = line.object.clone()?;
    ObjectAddress::of(cluster, line.kind, line.namespace.clone(), name)
        .map(|address| address.to_string())
}

fn home(line: &Line) -> String {
    let namespace = line.namespace.as_ref().map(Namespace::as_str);
    namespace.unwrap_or_default().to_owned()
}

impl RefusalView {
    fn of(refusal: &Refusal, texts: &dyn Texts, lang: &str) -> Self {
        let [title, text] = match refusal {
            Refusal::Absent => ["title", "text"].map(|part| {
                let key = format!("{ABSENT}.{part}");
                texts.text(lang, &key, &json!({})).unwrap_or(key)
            }),
            _ => refusal.words(texts, lang),
        };
        Self {
            reason: refusal.reason(),
            title,
            text,
        }
    }
}

impl CountView {
    fn of(family: Family, lines: &[&Line], showing: &Showing) -> Option<Self> {
        let own: Vec<_> = lines
            .iter()
            .filter(|line| Family::of(line.kind) == Some(family))
            .collect();
        if own.is_empty() {
            return None;
        }
        let shown = || own.iter().filter(|line| is_shown(line, showing));
        let sum = |place| shown().map(|line| number(line, place)).sum::<usize>();
        let [ready, failed, progressing, suspended] = [1, FAILED_PLACE, 3, 4].map(sum);
        Some(Self {
            kind: family,
            total: ready + failed + progressing + suspended,
            ready,
            failed,
            progressing,
            suspended,
            screen: family.screen(),
        })
    }
}

impl Shown {
    fn empty(gate: &Gate, showing: &Showing) -> Self {
        let row = gate.row();
        Self {
            cluster: ClusterView {
                id: row.id.clone(),
                name: row.name.clone(),
            },
            refusal: None,
            namespaces: NamespacesView::of(row, showing),
            counts: Vec::new(),
            failures: Vec::new(),
            failed: 0,
            elsewhere: 0,
            suspended: Vec::new(),
            latest: Vec::new(),
            applied_unknown: false,
            denied: Vec::new(),
            unread: Vec::new(),
        }
    }

    fn fill(&mut self, cluster: Id, sheet: &Sheet, showing: &Showing) {
        let counted = noted_as(sheet, COUNTS);
        self.counts = Family::ALL
            .into_iter()
            .filter_map(|family| CountView::of(family, &counted, showing))
            .collect();
        let failed = |is_shown: bool| {
            counted
                .iter()
                .filter(|line| showing.shows_problem(line.namespace.as_ref()) == is_shown)
                .map(|line| number(line, FAILED_PLACE))
                .sum::<usize>()
        };
        self.failed = failed(true);
        self.elsewhere = failed(false);
        self.applied_unknown = counted
            .iter()
            .filter(|line| is_shown(line, showing))
            .any(|line| matches!(line.cell(5), Some(Cell::Flag(true))));
        self.failures = noted_as(sheet, FAILURE)
            .into_iter()
            .filter(|line| showing.shows_problem(line.namespace.as_ref()))
            .take(FAILURES_CAP)
            .map(|line| FailureView {
                kind: line.kind.kind,
                name: line.name.clone(),
                namespace: home(line),
                object: address(cluster, line),
                revision: text(line, 1),
                reason: text(line, 2),
                message: text(line, 3),
                since: line.created_at,
            })
            .collect();
        self.suspended = noted_as(sheet, PAUSE)
            .into_iter()
            .filter(|line| is_shown(line, showing))
            .take(SUSPENDED_CAP)
            .map(|line| SuspendedView {
                kind: line.kind.kind,
                name: line.name.clone(),
                namespace: home(line),
                object: address(cluster, line),
            })
            .collect();
        self.latest = noted_as(sheet, CHANGE)
            .into_iter()
            .filter(|line| is_shown(line, showing))
            .filter_map(|line| {
                Some(LatestView {
                    kind: line.kind.kind,
                    name: line.name.clone(),
                    namespace: home(line),
                    object: address(cluster, line),
                    revision: text(line, 1)?,
                    applied_at: line.created_at?,
                })
            })
            .take(LATEST_CAP)
            .collect();
        for missed in &sheet.missed {
            match missed.refusal {
                Refusal::Silent(_) => self.unread.push(missed.kind),
                _ => self.denied.push(missed.kind),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_of_the_toolkit_in_the_catalogue_is_counted_and_lies_in_a_namespace() {
        for entry in KINDS {
            let is_of_flux = entry.group.ends_with(TOOLKIT);
            assert_eq!(Family::of(entry).is_some(), is_of_flux, "{entry:?}");
            assert!(!is_of_flux || entry.namespaced, "{entry:?}");
        }
    }

    #[test]
    fn a_kind_keeps_the_newest_failures_and_counts_all_of_them() {
        let entry = catalog::by_id("git_repository").expect("a kind of the catalogue");
        let failed = |number: i64| FluxObject {
            name: format!("source-{number}"),
            object: None,
            namespace: None,
            state: FluxState::Failed,
            reason: None,
            message: None,
            since: DateTime::from_timestamp(number, 0),
            revision: None,
            applied: None,
            applied_unknown: false,
        };
        let objects: Vec<FluxObject> = (0..60).map(failed).collect();
        let sheet = Sheet::new(summed(entry, &objects), false, Vec::new());
        let count = CountView::of(
            Family::Source,
            &noted_as(&sheet, COUNTS),
            &Showing::Ordinary,
        )
        .expect("a count");
        assert_eq!((count.total, count.failed), (60, 60));
        let failures = noted_as(&sheet, FAILURE);
        assert_eq!(failures.len(), FAILURES_CAP);
        assert_eq!(failures[0].name, "source-59");
    }
}
