use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::system::Texts;
use keel::sdk::tokio;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::catalog;
use keel_kube_client::{Cell, Error, Namespace, ObjectKind, Scaler, ScalerState};

use crate::api::CLUSTER_PARAM;
use crate::cluster;
use crate::kinds::{OwnColumn, SECTIONS};
use crate::object_list::{Asked, Cells, Lines, Own, Picked, READ, Reader, Reads};
use crate::object_page::RefusalView;
use crate::object_place::{Gate, ObjectAddress, Refusal};
use crate::pending_pods;
use crate::served::ServedKinds;
use crate::showing::{LONGEST, NamespacesView, Showing};
use crate::snapshots::{Line, Loaded, Sheet};

pub(crate) const ENTITY: &str = "kube.autoscaling";
const OVERVIEW: &str = "kube.autoscaling.overview";
const ATTENTION_CAP: usize = 50;
const PENDING_CAP: usize = 20;
const NAMING: Duration = Duration::from_secs(5);
const STATE: usize = 0;
const TEXT: usize = 1;
const TARGET: usize = 2;
const CURRENT: usize = 3;
const MAX: usize = 4;
const MADE_BY: usize = 5;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "AutoscalingOverviewPick")]
struct Pick {
    cluster: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = LONGEST))]
    namespaces: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "AutoscalingOverview")]
struct Shown {
    cluster: ClusterView,
    refusal: Option<RefusalView>,
    namespaces: NamespacesView,
    counts: Vec<CountView>,
    attention: Vec<AttentionView>,
    elsewhere: usize,
    pending: PendingView,
    denied: Vec<Part>,
    unread: Vec<Part>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "AutoscalingCluster")]
struct ClusterView {
    id: String,
    name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "AutoscalingKind",
    rename_all = "snake_case"
)]
enum ScalerKind {
    Horizontal,
    Vertical,
    ScaledObject,
    ScaledJob,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "AutoscalingPart",
    rename_all = "snake_case"
)]
enum Part {
    Horizontal,
    Vertical,
    ScaledObject,
    ScaledJob,
    Pods,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "AutoscalingCount")]
struct CountView {
    kind: ScalerKind,
    total: usize,
    limited: usize,
    broken: usize,
    paused: usize,
    screen: Option<&'static str>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "AutoscalingAttention")]
struct AttentionView {
    kind: ScalerKind,
    name: String,
    namespace: String,
    object: Option<String>,
    target: String,
    state: &'static str,
    text: Option<String>,
    current: Option<i64>,
    max: Option<i64>,
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "AutoscalingPending")]
struct PendingView {
    total: usize,
    unscheduled: usize,
    elsewhere: usize,
    rows: Vec<PendingRow>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "AutoscalingPendingPod")]
struct PendingRow {
    name: String,
    namespace: String,
    object: Option<String>,
    reason: String,
    message: Option<String>,
    cpu: Option<f64>,
    memory: Option<i64>,
    since: DateTime<Utc>,
}

struct Scalers;

pub(crate) fn register(r: &mut Registrar, reader: Reader) {
    r.function(overview(reader)).menu(
        MenuNode::new("kube/resources/autoscaling/overview", OVERVIEW)
            .label("kube.menu.overview")
            .order(10),
    );
}

fn overview(reader: Reader) -> FunctionDef {
    function::<Pick, Shown>(OVERVIEW)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key(CLUSTER_PARAM)
        .unowned()
        .handler(move |call: Call<Pick>| {
            let reader = reader.clone();
            async move {
                let cluster = call.params().cluster;
                let showing = Showing::of_param(call.params().namespaces.as_deref())?;
                let gate = Gate::read(call.db(), cluster).await?;
                let everywhere = Picked::default();
                let read = |reads: Reads| {
                    let sheet = reader.sheet(call.db(), &gate, reads, &everywhere);
                    async move { Ok::<Loaded, KeelError>(sheet.await?.map(|found| found.sheet)) }
                };
                let (horizontal, vertical, objects, jobs, pending) = tokio::try_join!(
                    read(ScalerKind::Horizontal.reads()),
                    read(ScalerKind::Vertical.reads()),
                    read(ScalerKind::ScaledObject.reads()),
                    read(ScalerKind::ScaledJob.reads()),
                    read(pending_pods::READS),
                )?;
                let mut scalers = [
                    (ScalerKind::Horizontal, horizontal),
                    (ScalerKind::Vertical, vertical),
                    (ScalerKind::ScaledObject, objects),
                    (ScalerKind::ScaledJob, jobs),
                ];
                drop_unserved(&reader, call.db(), &gate, &mut scalers).await?;
                let mut shown = Shown::of(cluster, gate.row(), &showing, &scalers, &pending);
                if let Some(refusal) = closed(&scalers, &pending) {
                    let texts = call.require::<dyn Texts>()?;
                    let lang = call.principal().lang.as_str();
                    shown.refusal = Some(RefusalView::of(refusal, texts.as_ref(), lang));
                }
                Ok(shown)
            }
        })
}

fn is_denied(loaded: &Loaded) -> bool {
    matches!(loaded, Err(Refusal::Outdated | Refusal::Foreign { .. }))
}

async fn drop_unserved(
    reader: &Reader,
    db: &Db,
    gate: &Gate,
    scalers: &mut [(ScalerKind, Loaded)],
) -> Result<()> {
    if !scalers.iter().any(|(_, loaded)| is_denied(loaded)) {
        return Ok(());
    }
    let until = Instant::now() + NAMING;
    let client = match reader.client(db, gate, until).await? {
        Ok(client) => client,
        Err(refusal) => {
            tracing::warn!(
                cluster = gate.row().id.as_str(),
                reason = refusal.reason(),
                "the kinds of a cluster were not asked for"
            );
            return Ok(());
        }
    };
    let served = ServedKinds::default();
    for (kind, loaded) in scalers {
        let entry = kind.kinds().iter().find_map(|id| catalog::by_id(id));
        if let Some(entry) = entry.filter(|_| is_denied(loaded))
            && !served.may_have(&client, entry, until).await
        {
            *loaded = Err(Refusal::Absent);
        }
    }
    Ok(())
}

fn closed<'l>(scalers: &'l [(ScalerKind, Loaded)], pending: &'l Loaded) -> Option<&'l Refusal> {
    let refusals = scalers
        .iter()
        .map(|(_, loaded)| loaded)
        .chain([pending])
        .map(|loaded| loaded.as_ref().err())
        .collect::<Option<Vec<_>>>()?;
    refusals
        .iter()
        .find(|refusal| ***refusal != Refusal::Absent)
        .or(refusals.first())
        .copied()
}

impl ScalerKind {
    fn kinds(self) -> &'static [&'static str] {
        match self {
            Self::Horizontal => &["autoscaler"],
            Self::Vertical => &["vertical_autoscaler"],
            Self::ScaledObject => &["scaled_object"],
            Self::ScaledJob => &["scaled_job"],
        }
    }

    fn reads(self) -> Reads {
        Reads {
            section: OVERVIEW,
            kinds: self.kinds(),
            columns: &[],
            own: match self {
                Self::Vertical => None,
                Self::Horizontal | Self::ScaledObject | Self::ScaledJob => Some(&Scalers),
            },
        }
    }

    fn screen(self) -> Option<&'static str> {
        SECTIONS
            .iter()
            .find(|section| section.kinds == self.kinds())
            .map(|section| section.function)
    }
}

impl From<ScalerKind> for Part {
    fn from(kind: ScalerKind) -> Self {
        match kind {
            ScalerKind::Horizontal => Self::Horizontal,
            ScalerKind::Vertical => Self::Vertical,
            ScalerKind::ScaledObject => Self::ScaledObject,
            ScalerKind::ScaledJob => Self::ScaledJob,
        }
    }
}

#[async_trait]
impl Own for Scalers {
    async fn lines(&self, asked: Asked<'_>) -> Result<Lines, Error> {
        let entry = asked.entry;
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
            read = asked.client.scalers(&kind, asked.scope, asked.rows).await;
            if !matches!(read, Err(Error::NotFound { .. })) {
                break;
            }
        }
        let found = read?;
        let lines = found
            .scalers
            .into_iter()
            .map(|scaler| Line {
                pause_unread: false,
                kind: entry,
                cells: cells(&scaler),
                uid: scaler.uid,
                name: scaler.name,
                object: scaler.object,
                namespace: scaler.namespace,
                created_at: scaler.created_at,
            })
            .collect();
        Ok(Lines {
            lines,
            cut: found.cut,
            closed: found.closed,
        })
    }

    fn column(&self, _: &OwnColumn) -> Option<Column> {
        None
    }

    fn search(&self) -> &'static [&'static str] {
        &[]
    }

    fn dress(&self, _: &mut Cells, _: &dyn Texts, _: &str) {}
}

fn cells(scaler: &Scaler) -> Vec<Option<Cell>> {
    let text = |text: &str| Cell::Text(text.to_owned());
    let number = |number: i64| Cell::Number(number as f64);
    vec![
        scaler.state.map(|state| text(state.key())),
        scaler.text.as_deref().map(text),
        Some(text(&scaler.target)),
        scaler.current.map(number),
        scaler.max.map(number),
        scaler.made_by.as_ref().map(|name| text(name.as_str())),
    ]
}

fn text(line: &Line, place: usize) -> Option<&str> {
    match line.cell(place)? {
        Cell::Text(text) => Some(text),
        Cell::Number(_) | Cell::Flag(_) => None,
    }
}

fn number(line: &Line, place: usize) -> Option<i64> {
    match line.cell(place)? {
        Cell::Number(number) => Some(*number as i64),
        Cell::Text(_) | Cell::Flag(_) => None,
    }
}

fn state(line: &Line) -> Option<ScalerState> {
    let key = text(line, STATE)?;
    ScalerState::ALL
        .into_iter()
        .find(|state| state.key() == key)
}

fn object(cluster: Id, line: &Line) -> Option<String> {
    let name = line.object.clone()?;
    let address = ObjectAddress::of(cluster, line.kind, line.namespace.clone(), name)?;
    Some(address.to_string())
}

fn namespace(line: &Line) -> String {
    let namespace = line.namespace.as_ref();
    namespace.map_or_else(String::new, ToString::to_string)
}

type Place<'l> = (&'l Namespace, &'l str);

struct Scaling<'l> {
    kind: ScalerKind,
    line: &'l Line,
    state: Option<ScalerState>,
    text: Option<&'l str>,
    current: Option<i64>,
    max: Option<i64>,
}

fn lines(scalers: &[(ScalerKind, Loaded)], of: ScalerKind) -> impl Iterator<Item = &Line> {
    scalers
        .iter()
        .filter(move |(kind, _)| *kind == of)
        .filter_map(|(_, loaded)| loaded.as_ref().ok())
        .flat_map(|sheet| &sheet.lines)
}

fn place(line: &Line) -> Option<Place<'_>> {
    Some((line.namespace.as_ref()?, line.object.as_ref()?.as_str()))
}

fn maker(line: &Line) -> Option<Place<'_>> {
    Some((line.namespace.as_ref()?, text(line, MADE_BY)?))
}

impl<'l> Scaling<'l> {
    fn all(scalers: &'l [(ScalerKind, Loaded)]) -> Vec<Self> {
        let objects: BTreeSet<Place<'l>> = lines(scalers, ScalerKind::ScaledObject)
            .filter_map(place)
            .collect();
        let (made, plain): (Vec<&Line>, Vec<&Line>) = lines(scalers, ScalerKind::Horizontal)
            .partition(|line| maker(line).is_some_and(|maker| objects.contains(&maker)));
        let made: BTreeMap<Place<'l>, &'l Line> = made
            .into_iter()
            .filter_map(|line| Some((maker(line)?, line)))
            .collect();
        let mut found: Vec<Self> = plain
            .into_iter()
            .map(|line| Self::of(ScalerKind::Horizontal, line))
            .collect();
        for kind in [ScalerKind::Vertical, ScalerKind::ScaledJob] {
            found.extend(lines(scalers, kind).map(|line| Self::of(kind, line)));
        }
        found.extend(lines(scalers, ScalerKind::ScaledObject).map(|line| {
            let own = Self::of(ScalerKind::ScaledObject, line);
            match place(line).and_then(|place| made.get(&place).copied()) {
                Some(horizontal) => own.through(horizontal),
                None => own,
            }
        }));
        found
    }

    fn of(kind: ScalerKind, line: &'l Line) -> Self {
        Self {
            kind,
            line,
            state: state(line),
            text: text(line, TEXT),
            current: number(line, CURRENT),
            max: number(line, MAX),
        }
    }

    fn through(self, horizontal: &'l Line) -> Self {
        let made = Self::of(self.kind, horizontal);
        let theirs = made.state.filter(|state| *state != ScalerState::Paused);
        let (state, text) = match (self.state, theirs) {
            (None, Some(state)) => (Some(state), made.text),
            _ => (self.state, self.text),
        };
        Self {
            state,
            text,
            current: made.current,
            max: made.max.or(self.max),
            ..self
        }
    }

    fn view(&self, cluster: Id) -> Option<AttentionView> {
        Some(AttentionView {
            kind: self.kind,
            name: self.line.name.clone(),
            namespace: namespace(self.line),
            object: object(cluster, self.line),
            target: text(self.line, TARGET).unwrap_or_default().to_owned(),
            state: self.state?.key(),
            text: self.text.map(str::to_owned),
            current: self.current,
            max: self.max,
        })
    }
}

impl CountView {
    fn of(kind: ScalerKind, scalings: &[Scaling<'_>], showing: &Showing) -> Self {
        let own = || {
            scalings.iter().filter(move |scaling| {
                let home = scaling.line.namespace.as_ref();
                scaling.kind == kind && home.is_none_or(|home| showing.shows(home.as_str()))
            })
        };
        let count =
            |state: ScalerState| own().filter(|scaling| scaling.state == Some(state)).count();
        Self {
            kind,
            total: own().count(),
            limited: count(ScalerState::Limited),
            broken: count(ScalerState::Broken),
            paused: count(ScalerState::Paused),
            screen: kind.screen(),
        }
    }
}

impl PendingView {
    fn of(cluster: Id, sheet: &Sheet, showing: &Showing) -> Self {
        let is_shown = |line: &&Line| showing.shows_problem(line.namespace.as_ref());
        let pods = || {
            let shown = sheet.lines.iter().filter(is_shown);
            shown.map(|line| (line, pending_pods::Shown::of(line)))
        };
        let total = pods().count();
        let mut waiting: Vec<_> = pods()
            .filter_map(|(line, pod)| Some((line.created_at?, line, pod)))
            .collect();
        waiting.sort_by(|(one, first, _), (other, second, _)| {
            (one, &first.namespace, &first.name).cmp(&(other, &second.namespace, &second.name))
        });
        Self {
            total,
            unscheduled: pods().filter(|(_, pod)| pod.is_unscheduled).count(),
            elsewhere: sheet.lines.len() - total,
            rows: waiting
                .into_iter()
                .take(PENDING_CAP)
                .map(|(since, line, pod)| PendingRow {
                    name: line.name.clone(),
                    namespace: namespace(line),
                    object: object(cluster, line),
                    reason: pod.reason.to_owned(),
                    message: pod.message.map(str::to_owned),
                    cpu: pod.cpu,
                    memory: pod.memory.map(|bytes| bytes.round() as i64),
                    since,
                })
                .collect(),
        }
    }
}

impl Shown {
    fn of(
        cluster: Id,
        row: &cluster::Model,
        showing: &Showing,
        scalers: &[(ScalerKind, Loaded)],
        pending: &Loaded,
    ) -> Self {
        let mut shown = Self {
            cluster: ClusterView {
                id: cluster.to_string(),
                name: row.name.clone(),
            },
            refusal: None,
            namespaces: NamespacesView::of(row, showing),
            counts: Vec::new(),
            attention: Vec::new(),
            elsewhere: 0,
            pending: PendingView::default(),
            denied: Vec::new(),
            unread: Vec::new(),
        };
        let (mut scalings, others): (Vec<_>, Vec<_>) = Scaling::all(scalers)
            .into_iter()
            .partition(|scaling| showing.shows_problem(scaling.line.namespace.as_ref()));
        shown.elsewhere = others
            .iter()
            .filter(|scaling| scaling.state.is_some())
            .count();
        for (kind, loaded) in scalers {
            shown.note((*kind).into(), loaded);
            if loaded.is_ok() {
                shown.counts.push(CountView::of(*kind, &scalings, showing));
            }
        }
        shown.note(Part::Pods, pending);
        scalings.sort_by(|one, other| {
            (one.state, one.kind, &one.line.namespace, &one.line.name).cmp(&(
                other.state,
                other.kind,
                &other.line.namespace,
                &other.line.name,
            ))
        });
        shown.attention = scalings
            .iter()
            .filter_map(|scaling| scaling.view(cluster))
            .take(ATTENTION_CAP)
            .collect();
        if let Ok(sheet) = pending {
            shown.pending = PendingView::of(cluster, sheet, showing);
        }
        shown
    }

    fn note(&mut self, part: Part, loaded: &Loaded) {
        match loaded {
            Ok(sheet) if !sheet.cut && sheet.closed.is_empty() => {}
            Err(Refusal::Absent) if part != Part::Pods => {}
            Ok(_) | Err(Refusal::Absent | Refusal::Silent(_)) => self.unread.push(part),
            Err(_) => self.denied.push(part),
        }
    }
}

#[cfg(test)]
mod tests {
    use keel_kube_client::{ObjectName, Wait, WaitState};

    use super::*;

    const NOW: &str = "2026-12-25T17:00:00Z";
    const HORIZONTAL: &str = "autoscaler";

    fn line(kind: &str, name: &str, cells: Vec<Option<Cell>>) -> Line {
        Line {
            pause_unread: false,
            kind: catalog::by_id(kind).expect("a kind"),
            uid: "u".to_owned(),
            name: name.to_owned(),
            object: ObjectName::parse(name).ok(),
            namespace: Namespace::parse("shop").ok(),
            created_at: NOW.parse().ok(),
            cells,
        }
    }

    fn scaler(
        name: &str,
        made_by: Option<&str>,
        state: Option<ScalerState>,
        current: Option<i64>,
    ) -> Line {
        let scaler = Scaler {
            uid: String::new(),
            name: String::new(),
            object: None,
            namespace: None,
            created_at: None,
            made_by: made_by.and_then(|name| ObjectName::parse(name).ok()),
            target: "Deployment web".to_owned(),
            state,
            text: state.map(|state| format!("{name} is {}", state.key())),
            current,
            max: Some(5),
        };
        line(HORIZONTAL, name, cells(&scaler))
    }

    fn pod(name: &str, state: WaitState) -> Line {
        let wait = Wait {
            state,
            reason: "Unschedulable".to_owned(),
            text: None,
            cpu: Some(0.25),
            memory: None,
        };
        line("pod", name, pending_pods::cells(wait, None))
    }

    fn sheet(lines: Vec<Line>) -> Loaded {
        Ok(Arc::new(Sheet::new(lines, false, Vec::new())))
    }

    fn scalers(horizontal: Loaded, objects: Loaded) -> [(ScalerKind, Loaded); 4] {
        [
            (ScalerKind::Horizontal, horizontal),
            (ScalerKind::Vertical, Err(Refusal::Absent)),
            (ScalerKind::ScaledObject, objects),
            (ScalerKind::ScaledJob, Err(Refusal::Absent)),
        ]
    }

    fn shown(scalers: &[(ScalerKind, Loaded)], pending: &Loaded) -> Shown {
        let row = cluster::sample("view");
        Shown::of(
            Id::ROOT_ACCOUNT,
            &row,
            &Showing::Everything,
            scalers,
            pending,
        )
    }

    fn counted(shown: &Shown) -> Vec<(ScalerKind, [usize; 4])> {
        shown
            .counts
            .iter()
            .map(|own| (own.kind, [own.total, own.limited, own.broken, own.paused]))
            .collect()
    }

    #[test]
    fn an_autoscaler_made_for_a_scaled_object_is_counted_there_and_speaks_for_it() {
        let horizontal = || {
            sheet(vec![
                scaler("own", None, Some(ScalerState::Paused), Some(0)),
                scaler("stray", Some("gone"), Some(ScalerState::Limited), Some(5)),
                scaler("hpa-api", Some("api"), Some(ScalerState::Broken), Some(2)),
                scaler("hpa-idle", Some("idle"), Some(ScalerState::Paused), Some(0)),
                scaler("hpa-lost", Some("lost"), None, Some(3)),
            ])
        };
        let objects = sheet(vec![
            scaler("api", None, None, None),
            scaler("idle", None, None, None),
            scaler("lost", None, Some(ScalerState::Broken), None),
            scaler("still", None, Some(ScalerState::Paused), None),
        ]);
        let page = shown(&scalers(horizontal(), objects), &sheet(Vec::new()));
        assert_eq!(
            counted(&page),
            [
                (ScalerKind::Horizontal, [2, 1, 0, 1]),
                (ScalerKind::ScaledObject, [4, 0, 2, 1]),
            ]
        );
        let attention: Vec<_> = page
            .attention
            .iter()
            .map(|own| {
                (
                    own.name.as_str(),
                    own.state,
                    own.text.as_deref(),
                    own.current,
                )
            })
            .collect();
        assert_eq!(
            attention,
            [
                ("api", "broken", Some("hpa-api is broken"), Some(2)),
                ("lost", "broken", Some("lost is broken"), Some(3)),
                ("stray", "limited", Some("stray is limited"), Some(5)),
                ("own", "paused", Some("own is paused"), Some(0)),
                ("still", "paused", Some("still is paused"), None),
            ]
        );

        let alone = shown(
            &scalers(horizontal(), Err(Refusal::Absent)),
            &sheet(Vec::new()),
        );
        assert_eq!(counted(&alone), [(ScalerKind::Horizontal, [5, 1, 1, 2])]);
        assert!(alone.denied.is_empty() && alone.unread.is_empty());
    }

    #[test]
    fn a_part_that_was_not_read_leaves_the_others_and_says_why() {
        let silent = || Err(Refusal::Silent("kube.cluster.error.timeout".to_owned()));
        let read = scalers(sheet(vec![scaler("own", None, None, Some(1))]), silent());
        let page = shown(&read, &Err(Refusal::Outdated));
        assert_eq!(counted(&page), [(ScalerKind::Horizontal, [1, 0, 0, 0])]);
        assert_eq!(page.denied, [Part::Pods]);
        assert_eq!(page.unread, [Part::ScaledObject]);
        assert_eq!(closed(&read, &Err(Refusal::Outdated)), None);

        let cut = Ok(Arc::new(Sheet::new(
            vec![pod("web", WaitState::Waiting)],
            true,
            Vec::new(),
        )));
        let page = shown(&read, &cut);
        assert_eq!(page.pending.total, 1);
        assert_eq!(page.unread, [Part::ScaledObject, Part::Pods]);

        let refused = scalers(Err(Refusal::Absent), silent());
        let pending = Err(Refusal::Outdated);
        let told = closed(&refused, &pending).map(Refusal::reason);
        assert_eq!(told, Some("silent"));
    }

    #[test]
    fn fifty_scalers_and_the_twenty_oldest_pods_are_shown_and_all_are_counted() {
        let broken: Vec<Line> = (0..60)
            .map(|number| {
                scaler(
                    &format!("s-{number:02}"),
                    None,
                    Some(ScalerState::Broken),
                    None,
                )
            })
            .collect();
        let pods: Vec<Line> = (0..30)
            .map(|number| {
                let state = if number < 25 {
                    WaitState::Unscheduled
                } else {
                    WaitState::Image
                };
                Line {
                    pause_unread: false,
                    created_at: format!("2026-12-25T17:{:02}:00Z", 59 - number).parse().ok(),
                    ..pod(&format!("p-{number:02}"), state)
                }
            })
            .collect();
        let page = shown(&scalers(sheet(broken), Err(Refusal::Absent)), &sheet(pods));
        assert_eq!(counted(&page), [(ScalerKind::Horizontal, [60, 0, 60, 0])]);
        assert_eq!(page.attention.len(), ATTENTION_CAP);
        let pending = &page.pending;
        assert_eq!((pending.total, pending.unscheduled), (30, 25));
        assert_eq!(pending.rows.len(), PENDING_CAP);
        assert_eq!(pending.rows[0].name, "p-29");
        let object = format!("{}/pod/shop/p-29", Id::ROOT_ACCOUNT);
        assert_eq!(pending.rows[0].object, Some(object));
        assert_eq!(
            (pending.rows[0].cpu, pending.rows[0].memory),
            (Some(0.25), None)
        );
    }
}
