use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::iter::once;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::Texts;
use keel::sdk::tokio;
use keel::sdk::tokio::time::{Instant, timeout, timeout_at};
use keel::types::{Filter, FilterOp, FilterValue};
use keel_kube_client::catalog::{self, Entry};
use keel_kube_client::{
    Cell, Client, Error, FluxObjects, FluxState, Namespace, ObjectKind, ObjectName, Row, Scope,
    Shape, Table, TableQuery, quantity, shown_address, shown_host,
};

use crate::api::{CLUSTER_PARAM, NAMESPACES_PARAM, Stored};
use crate::custom_list::HEADING;
use crate::flux_page::{self, TOOLKIT};
use crate::kinds::{OwnColumn, Section};
use crate::object_actions::{DELETE, DELETED, PREVIEW};
use crate::object_create::button_of;
use crate::object_page::GET;
use crate::object_place::{Gate, KIND_PARAM, ObjectAddress, ObjectRow, Refusal, foreign_kind};
use crate::search;
use crate::showing::Showing;
use crate::snapshots::{Gap, Key, Line, Missed, ROWS, Sheet, Sheets, Unread, unanswered};
use crate::standing::{Course, Standing};
use crate::workload_page::within;
use crate::{namespace_facts, namespaces};

pub(crate) const READ: &str = "kube.object.read";
const CUT: &str = "kube.object.cut";
const CUT_WIDE: &str = "kube.object.cut_wide";
pub(crate) const SYSTEM: &str = "kube.object.system";
pub(crate) const ANYWHERE: &str = "kube.object.anywhere";
const MISSED: &str = "kube.object.missed";
const CLOSED: &str = "kube.object.closed";
const CLOSED_NAMED: usize = 5;
const UNREAD: &str = "kube.object.pauses_unread";
const NAME: &str = "name";
const NAMESPACE: &str = "namespace";
const KIND: &str = "kind";
const CREATED_AT: &str = "createdAt";
const STATUS: &str = "status";
const OPEN: &str = "open";
const REMOVE: &str = "delete";
const SECRET: &str = "secret";
const NOTHING: [&str; 3] = ["<none>", "<unset>", "N/A"];
const WHOLE_NUMBERS: f64 = 9_007_199_254_740_992.0;
const BESIDE: Duration = Duration::from_secs(1);
const PAUSES: Duration = Duration::from_secs(2);
const PAUSED: &str = "Paused";
pub(crate) const OPENED: [(&str, &str); 2] =
    [("id", "$object"), (CLUSTER_PARAM, "$screen.params.cluster")];

#[derive(Clone, Copy)]
pub(crate) struct Reads {
    pub section: &'static str,
    pub kinds: &'static [&'static str],
    pub columns: &'static [OwnColumn],
    pub own: Option<&'static dyn Own>,
}

#[derive(Clone, Copy)]
pub(crate) struct Asked<'r> {
    pub client: &'r Client,
    pub cluster: &'r str,
    pub entry: &'static Entry,
    pub scope: &'r Scope,
    pub wanted: &'r Scope,
    pub permitted: &'r Scope,
    pub reading: &'r Scope,
    pub secrets: Option<&'r Scope>,
    pub rows: usize,
    pub until: Instant,
}

#[derive(Default)]
pub(crate) struct Lines {
    pub lines: Vec<Line>,
    pub cut: bool,
    pub closed: Vec<Namespace>,
}

pub(crate) type Cells = BTreeMap<&'static str, Value>;

#[derive(Clone, Copy)]
pub(crate) struct Around<'r> {
    pub db: &'r Db,
    pub gate: &'r Gate,
    pub reader: &'r Reader,
}

pub(crate) struct Tally {
    pub place: usize,
    pub counts: BTreeMap<String, usize>,
    pub among: Scope,
}

impl Tally {
    fn of(&self, line: &Line) -> Option<Cell> {
        let own = Namespace::parse(&line.name).ok();
        let count = self.counts.get(&line.name).copied().unwrap_or_default();
        self.among
            .keeps(own.as_ref())
            .then_some(Cell::Number(count as f64))
    }
}

#[async_trait]
pub(crate) trait Own: Send + Sync {
    async fn lines(&self, asked: Asked<'_>) -> Result<Lines, Error>;

    fn keeps(&self, asked: Asked<'_>, line: &Line) -> bool {
        is_kept(asked, line)
    }

    fn is_shown(&self, line: &Line, names: &BTreeSet<Namespace>) -> bool {
        is_shown(line, names)
    }

    fn column(&self, own: &OwnColumn) -> Option<Column>;

    fn search(&self) -> &'static [&'static str];

    fn state<'l>(&self, own: &OwnColumn, place: usize, line: &'l Line) -> Option<&'l str> {
        (own.key == STATUS)
            .then(|| line.text(Field::Own(place)))
            .flatten()
    }

    fn code<'l>(&self, _: &'l Line) -> Option<&'l str> {
        None
    }

    fn shown(&self, _: &Line, _: &dyn Texts, _: &str) -> Option<String> {
        None
    }

    fn sort(&self) -> (&'static str, SortDir) {
        (NAME, SortDir::Asc)
    }

    fn dress(&self, cells: &mut Cells, texts: &dyn Texts, lang: &str);

    fn footer(&self, _: &[(usize, &Line)], _: &dyn Texts, _: &str) -> Option<String> {
        None
    }

    fn cut(&self, is_wide: bool) -> &'static str {
        cut(is_wide)
    }

    async fn tally(&self, _: Around<'_>) -> Result<Option<Tally>> {
        Ok(None)
    }

    fn function(&self, section: &'static Section, reader: Reader) -> FunctionDef {
        list(section, reader)
    }
}

#[derive(Clone)]
pub(crate) struct Reader {
    pub stored: Arc<Stored>,
    pub sheets: Arc<Sheets>,
}

type Step = (&'static Entry, Scope);
type Part = Result<Lines, Refusal>;

#[derive(Default)]
pub(crate) struct Picked {
    pub names: BTreeSet<Namespace>,
    by_filter: bool,
}

impl Picked {
    pub(crate) fn of(showing: &Showing, filters: &[Filter]) -> Result<Option<Self>> {
        let asked = asked(filters)?;
        let by_filter = !asked.is_empty();
        let names = match showing.names() {
            None => asked,
            Some(shown) if by_filter => {
                let both: BTreeSet<_> = asked.intersection(shown).cloned().collect();
                if both.is_empty() {
                    return Ok(None);
                }
                both
            }
            Some(shown) => shown.clone(),
        };
        Ok(Some(Self { names, by_filter }))
    }
}

struct Steps {
    open: Vec<Step>,
    closed: Vec<Missed>,
}

impl Steps {
    fn of(gate: &Gate, kinds: &[&'static str], picked: &Picked) -> Self {
        let entries: Vec<_> = entries(kinds).collect();
        let only_placed = picked.by_filter && entries.iter().any(|entry| entry.namespaced);
        let (mut open, mut closed) = (Vec::new(), Vec::new());
        for entry in entries {
            if only_placed && !entry.namespaced {
                continue;
            }
            match gate.list(entry, &picked.names) {
                Ok(scope) => open.push((entry, scope)),
                Err(refusal) => closed.push(Missed {
                    kind: entry.kind,
                    refusal,
                }),
            }
        }
        Self { open, closed }
    }

    fn whole(kinds: &[&'static str]) -> Self {
        Self {
            open: entries(kinds).map(|entry| (entry, Scope::All)).collect(),
            closed: Vec::new(),
        }
    }

    fn key(&self, gate: &Gate, section: &'static str) -> Key {
        let reads = self.open.iter().map(|(entry, scope)| (entry.id, scope));
        Key::new(gate.row(), section, reads)
    }
}

pub(crate) fn cut(is_wide: bool) -> &'static str {
    if is_wide { CUT_WIDE } else { CUT }
}

fn entries(kinds: &[&'static str]) -> impl Iterator<Item = &'static Entry> {
    kinds.iter().filter_map(|kind| catalog::by_id(kind))
}

pub(crate) struct Found {
    pub sheet: Arc<Sheet>,
    missed: Vec<Missed>,
}

impl Found {
    fn of(sheet: Arc<Sheet>, closed: Vec<Missed>) -> Self {
        let missed = closed
            .into_iter()
            .chain(sheet.missed.iter().cloned())
            .collect();
        Self { sheet, missed }
    }

    fn only(self, kind: Option<&Entry>) -> Self {
        let Some(kind) = kind else {
            return self;
        };
        let mut missed = self.missed;
        missed.retain(|one| one.kind == kind.kind);
        Self {
            sheet: Arc::new(self.sheet.only(kind)),
            missed,
        }
    }
}

impl Reader {
    pub(crate) fn new(stored: Arc<Stored>, sheets: Arc<Sheets>) -> Self {
        Self { stored, sheets }
    }

    pub(crate) async fn client(
        &self,
        db: &Db,
        gate: &Gate,
        until: Instant,
    ) -> Result<Result<Client, Refusal>> {
        let opening = self.stored.opening(db, gate.row().clone()).await?;
        Ok(match timeout_at(until, opening.client()).await {
            Ok(client) => client.map_err(Refusal::from),
            Err(_) => Err(unanswered()),
        })
    }

    pub(crate) async fn sheet(
        &self,
        db: &Db,
        gate: &Gate,
        reads: Reads,
        picked: &Picked,
    ) -> Result<Result<Found, Refusal>> {
        let found = self.section(db, gate, reads, picked).await?;
        Ok(found.map_err(|unread| unread.refusal))
    }

    async fn section(
        &self,
        db: &Db,
        gate: &Gate,
        reads: Reads,
        picked: &Picked,
    ) -> Result<Result<Found, Unread>> {
        let own = Steps::of(gate, reads.kinds, picked);
        if own.open.is_empty() {
            return Ok(Err(none_read(own.closed)));
        }
        if !picked.names.is_empty() {
            let whole = Steps::of(gate, reads.kinds, &Picked::default());
            if let Some(sheet) = self.sheets.fresh(&whole.key(gate, reads.section))
                && sheet.is_whole()
            {
                return Ok(Ok(Found::of(sheet, own.closed)));
            }
        }
        self.load(db, gate, reads, own).await
    }

    pub(crate) async fn whole(
        &self,
        db: &Db,
        gate: &Gate,
        reads: Reads,
    ) -> Result<Result<Found, Refusal>> {
        match gate.permitted() {
            Ok(Scope::All) => {
                let found = self.load(db, gate, reads, Steps::whole(reads.kinds));
                Ok(found.await?.map_err(|unread| unread.refusal))
            }
            Ok(Scope::Named(_) | Scope::Except(_)) => Ok(Err(Refusal::Outside)),
            Err(refusal) => Ok(Err(refusal)),
        }
    }

    async fn load(
        &self,
        db: &Db,
        gate: &Gate,
        reads: Reads,
        own: Steps,
    ) -> Result<Result<Found, Unread>> {
        let key = own.key(gate, reads.section);
        if let Some(sheet) = self.sheets.fresh(&key) {
            return Ok(Ok(Found::of(sheet, own.closed)));
        }
        let Steps { open, closed } = own;
        let asked: Vec<&'static str> = open.iter().map(|(entry, _)| entry.kind).collect();
        let opening = self.stored.opening(db, gate.row().clone()).await?;
        let gate = gate.clone();
        let load = move |until: Instant| async move {
            let client = opening.client().await.map_err(Refusal::from)?;
            let read = |step, rows| part(&client, &gate, step, rows, reads, until);
            gathered(open, until, read).await
        };
        Ok(match self.sheets.gather(key, load).await {
            Ok(sheet) => Ok(Found::of(sheet, closed)),
            Err(Unread { refusal, missed }) => {
                let others = closed.iter().map(|one| one.refusal.clone());
                let told = closing(once(refusal.clone()).chain(others));
                let missed = if missed.is_empty() {
                    let same = |kind| Missed {
                        kind,
                        refusal: refusal.clone(),
                    };
                    asked.into_iter().map(same).collect()
                } else {
                    missed
                };
                Err(Unread {
                    refusal: told,
                    missed: closed.into_iter().chain(missed).collect(),
                })
            }
        })
    }
}

fn none_read(missed: Vec<Missed>) -> Unread {
    Unread {
        refusal: closing(missed.iter().map(|one| one.refusal.clone())),
        missed,
    }
}

fn closing(refusals: impl IntoIterator<Item = Refusal>) -> Refusal {
    refusals
        .into_iter()
        .find(|refusal| *refusal != Refusal::Absent)
        .unwrap_or(Refusal::Absent)
}

async fn gathered<F>(
    steps: Vec<Step>,
    until: Instant,
    read: impl Fn(Step, usize) -> F,
) -> Result<Sheet, Unread>
where
    F: Future<Output = Part>,
{
    let (mut lines, mut gaps, mut missed) = (Vec::new(), BTreeMap::new(), Vec::new());
    let all = steps.len();
    for (step, left) in steps.into_iter().zip((1..=all as u32).rev()) {
        let kind = step.0.kind;
        let share = until.saturating_duration_since(Instant::now()) / left;
        let rows = ROWS.saturating_sub(lines.len());
        match timeout(share, read(step, rows)).await {
            Ok(Ok(found)) => {
                lines.extend(found.lines);
                let gap = Gap {
                    cut: found.cut,
                    closed: found.closed.into_iter().collect(),
                };
                gaps.insert(kind, gap);
            }
            Ok(Err(refusal)) => missed.push(Missed { kind, refusal }),
            Err(_) => missed.push(Missed {
                kind,
                refusal: unanswered(),
            }),
        }
    }
    if missed.len() == all {
        return Err(none_read(missed));
    }
    missed.retain(|one| one.refusal != Refusal::Absent);
    Ok(Sheet::gathered(lines, gaps, missed))
}

async fn part(
    client: &Client,
    gate: &Gate,
    (entry, wanted): Step,
    rows: usize,
    reads: Reads,
    until: Instant,
) -> Part {
    let cluster = gate.row().id.as_str();
    let scope = gate.way(entry, &wanted)?;
    let (permitted, reading) = (gate.permitted()?, gate.reading()?);
    let secrets =
        catalog::by_id(SECRET).and_then(|secret| gate.list(secret, &BTreeSet::new()).ok());
    let asked = Asked {
        client,
        cluster,
        entry,
        scope: &scope,
        wanted: &wanted,
        permitted: &permitted,
        reading: &reading,
        secrets: secrets.as_ref(),
        rows,
        until: until - BESIDE,
    };
    let read = match reads.own {
        Some(own) => own.lines(asked).await,
        None => tabled(asked, reads.columns).await,
    };
    let mut found = read.map_err(|error| {
        let refusal = gate.refusal(&error);
        if refusal != Refusal::Absent {
            tracing::warn!(cluster, section = reads.section, kind = entry.id, error = %error, "a kind of a section of a cluster was not read");
        }
        refusal
    })?;
    for line in &mut found.lines {
        line.close(reads.columns, &reading);
    }
    found.lines.retain(|line| match reads.own {
        Some(own) => own.keeps(asked, line),
        None => is_kept(asked, line),
    });
    if !found.closed.is_empty() {
        let names = named(&found.closed);
        tracing::warn!(cluster, section = reads.section, kind = entry.id, namespaces = %names, "some namespaces of a cluster did not open");
    }
    Ok(found)
}

fn is_kept(asked: Asked<'_>, line: &Line) -> bool {
    if asked.entry.id == namespace_facts::NAMESPACE {
        let own = Namespace::parse(&line.name).ok();
        return asked.wanted.keeps(own.as_ref());
    }
    asked.wanted.keeps(line.namespace.as_ref())
}

fn is_shown(line: &Line, names: &BTreeSet<Namespace>) -> bool {
    line.namespace
        .as_ref()
        .map_or(!line.kind.namespaced, |namespace| names.contains(namespace))
}

async fn tabled(asked: Asked<'_>, columns: &[OwnColumn]) -> Result<Lines, Error> {
    let (table, courses) = tokio::try_join!(table(asked), async {
        Ok::<_, Error>(courses(asked, columns).await)
    })?;
    let place = |name: &str| table.columns.iter().position(|sent| sent.name == name);
    let places: Vec<Option<usize>> = columns
        .iter()
        .map(|own| place(own.from).or_else(|| place(own.other?)))
        .collect();
    let printed = place(PAUSED);
    let course = |row: &Row| {
        let told = printed.and_then(|place| fitting(Shape::Flag, row.cells.get(place)?.as_ref()?));
        if told == Some(Cell::Flag(true)) {
            Course::Paused
        } else {
            courses.one(row.namespace.as_ref(), row.object.as_ref())
        }
    };
    let lines = table
        .rows
        .into_iter()
        .map(|row| {
            let course = course(&row);
            Line::of(asked.entry, row, columns, &places, course)
        })
        .collect();
    Ok(Lines {
        lines,
        cut: table.cut,
        closed: table.closed,
    })
}

struct Courses {
    read: BTreeMap<(Option<Namespace>, ObjectName), Course>,
    others: Course,
}

impl Courses {
    fn all(others: Course) -> Self {
        Self {
            read: BTreeMap::new(),
            others,
        }
    }

    fn of(found: FluxObjects) -> Self {
        let read = found.objects.into_iter().filter_map(|own| {
            let course = match own.state {
                FluxState::Suspended => Course::Paused,
                FluxState::Progressing => Course::Progressing,
                FluxState::Ready | FluxState::Failed => Course::Steady,
            };
            Some(((own.namespace, own.object?), course))
        });
        Self {
            read: read.collect(),
            others: if found.cut || !found.closed.is_empty() {
                Course::Unread
            } else {
                Course::Steady
            },
        }
    }

    fn one(&self, namespace: Option<&Namespace>, name: Option<&ObjectName>) -> Course {
        name.and_then(|name| self.read.get(&(namespace.cloned(), name.clone())))
            .copied()
            .unwrap_or(self.others)
    }
}

async fn courses(asked: Asked<'_>, columns: &[OwnColumn]) -> Courses {
    let Asked {
        client,
        cluster,
        entry,
        scope,
        ..
    } = asked;
    let is_told = columns
        .iter()
        .any(|own| own.standing.is_some_and(Standing::pauses));
    if !is_told || !entry.group.ends_with(TOOLKIT) {
        return Courses::all(Course::Steady);
    }
    let until = asked.until.min(Instant::now() + PAUSES);
    match within(until, flux_page::objects(client, entry, scope)).await {
        Ok(found) => Courses::of(found),
        Err(Error::NotFound { .. }) => Courses::all(Course::Unread),
        Err(error) => {
            tracing::warn!(cluster, kind = entry.id, error = %error, "what is suspended in Flux was not read");
            Courses::all(Course::Unread)
        }
    }
}

pub(crate) async fn table(asked: Asked<'_>) -> Result<Table, Error> {
    let Asked {
        client,
        entry,
        scope,
        rows,
        ..
    } = asked;
    let query = TableQuery { rows, labels: &[] };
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
        read = client.table(&kind, scope, query).await;
        if !matches!(read, Err(Error::NotFound { .. })) {
            break;
        }
    }
    read
}

pub(crate) fn fitting(shape: Shape, cell: &Cell) -> Option<Cell> {
    match (shape, cell) {
        (Shape::Number, Cell::Number(_)) | (Shape::Flag, Cell::Flag(_)) => Some(cell.clone()),
        (_, Cell::Text(text)) if NOTHING.contains(&text.as_str()) => None,
        (Shape::Number, Cell::Text(text)) => {
            let number: u32 = text.parse().ok()?;
            Some(Cell::Number(f64::from(number)))
        }
        (Shape::Flag, Cell::Text(text)) => {
            let flag = text.to_ascii_lowercase().parse().ok()?;
            Some(Cell::Flag(flag))
        }
        (Shape::Words, Cell::Text(text)) => joined(text).map(Cell::Text),
        (Shape::Address, Cell::Text(text)) if text.contains("://") => {
            shown_address(text).map(Cell::Text)
        }
        (Shape::Address, Cell::Text(text)) => shown_host(text).map(Cell::Text),
        (Shape::Text | Shape::Size, Cell::Text(_)) => Some(cell.clone()),
        (Shape::Text | Shape::Size, Cell::Number(number)) => Some(Cell::Text(number.to_string())),
        (Shape::Text, Cell::Flag(flag)) => Some(Cell::Text(flag.to_string())),
        (_, _) => None,
    }
}

fn joined(text: &str) -> Option<String> {
    let words = serde_json::from_str::<Vec<String>>(text)
        .map_or_else(|_| text.to_owned(), |words| words.join(", "));
    (!words.is_empty()).then_some(words)
}

fn holds_text(shape: Shape) -> bool {
    match shape {
        Shape::Text | Shape::Words | Shape::Address | Shape::Size => true,
        Shape::Number | Shape::Flag => false,
    }
}

pub(crate) fn shown(cell: &Cell) -> Value {
    match cell {
        Cell::Number(number) if number.fract() == 0.0 && number.abs() < WHOLE_NUMBERS => {
            json!(*number as i64)
        }
        Cell::Number(number) => json!(number),
        Cell::Flag(flag) => json!(flag),
        Cell::Text(text) => json!(text),
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Field {
    Name,
    Namespace,
    Kind,
    CreatedAt,
    Own(usize),
}

impl Field {
    pub(crate) fn of(key: &str, columns: &[OwnColumn]) -> Option<Self> {
        match key {
            NAME => Some(Self::Name),
            NAMESPACE => Some(Self::Namespace),
            KIND => Some(Self::Kind),
            CREATED_AT => Some(Self::CreatedAt),
            key => columns.iter().position(|own| own.key == key).map(Self::Own),
        }
    }
}

pub(crate) enum Rank {
    Number(f64),
    Text(String),
}

impl Rank {
    fn order(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Number(one), Self::Number(other)) => one.total_cmp(other),
            (Self::Text(one), Self::Text(other)) => one.cmp(other),
            (Self::Number(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Number(_)) => Ordering::Greater,
        }
    }
}

pub(crate) fn ranked(one: Option<&Rank>, other: Option<&Rank>, down: bool) -> Ordering {
    match (one, other) {
        (Some(one), Some(other)) if down => other.order(one),
        (Some(one), Some(other)) => one.order(other),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

impl Line {
    fn of(
        kind: &'static Entry,
        row: Row,
        columns: &[OwnColumn],
        places: &[Option<usize>],
        course: Course,
    ) -> Self {
        Self {
            kind,
            pause_unread: course == Course::Unread,
            cells: columns
                .iter()
                .zip(places)
                .map(|(own, place)| {
                    let printed = place.and_then(|place| row.cells.get(place));
                    match own.standing {
                        Some(standing) => standing.of(printed, course),
                        None => fitting(own.shape, printed?.as_ref()?),
                    }
                })
                .collect(),
            uid: row.uid,
            name: row.name,
            object: row.object,
            namespace: row.namespace,
            created_at: row.created_at,
        }
    }

    fn close(&mut self, columns: &[OwnColumn], reading: &Scope) {
        for (cell, own) in self.cells.iter_mut().zip(columns) {
            if own.is_placed
                && let Some(Cell::Text(text)) = cell
                && !reading.keeps(home(text).as_ref())
            {
                *cell = None;
            }
        }
    }

    pub(crate) fn cell(&self, place: usize) -> Option<&Cell> {
        self.cells.get(place)?.as_ref()
    }

    fn text(&self, field: Field) -> Option<&str> {
        match field {
            Field::Name => Some(&self.name),
            Field::Namespace => self.namespace.as_ref().map(Namespace::as_str),
            Field::Kind => Some(self.kind.kind),
            Field::CreatedAt => None,
            Field::Own(place) => match self.cell(place)? {
                Cell::Text(text) => Some(text),
                Cell::Number(_) | Cell::Flag(_) => None,
            },
        }
    }

    fn rank(&self, field: Field, columns: &[OwnColumn]) -> Option<Rank> {
        if let Field::Own(place) = field
            && let Some(Shape::Size) = columns.get(place).map(|own| own.shape)
        {
            return quantity::parse(self.text(field)?).map(Rank::Number);
        }
        if let Some(text) = self.text(field) {
            return Some(Rank::Text(text.to_lowercase()));
        }
        match field {
            Field::CreatedAt => self
                .created_at
                .map(|at| Rank::Number(at.timestamp_millis() as f64)),
            Field::Own(place) => match self.cell(place)? {
                Cell::Number(number) => Some(Rank::Number(*number)),
                Cell::Flag(flag) => Some(Rank::Number(f64::from(u8::from(*flag)))),
                Cell::Text(_) => None,
            },
            Field::Name | Field::Namespace | Field::Kind => None,
        }
    }

    fn place(&self) -> (&str, Option<&Namespace>, &str) {
        (&self.name, self.namespace.as_ref(), &self.uid)
    }
}

impl Sheet {
    fn among(&self, chosen: Option<&Scope>) -> usize {
        let is_chosen = |line: &&Line| match (chosen, &line.namespace) {
            (Some(chosen), Some(namespace)) => chosen.covers(namespace),
            (None, _) | (_, None) => true,
        };
        self.lines.iter().filter(is_chosen).count()
    }
}

fn home(text: &str) -> Option<Namespace> {
    let (namespace, _) = text.split_once('/')?;
    Namespace::parse(namespace).ok()
}

pub(crate) struct Sieve<'q> {
    pub field: Field,
    values: Vec<&'q str>,
    keeps: bool,
}

impl<'q> Sieve<'q> {
    pub(crate) fn all(filters: &'q [Filter], columns: &[OwnColumn]) -> Result<Vec<Self>> {
        filters
            .iter()
            .enumerate()
            .map(|(index, filter)| Self::of(index, filter, columns))
            .collect()
    }

    fn of(index: usize, filter: &'q Filter, columns: &[OwnColumn]) -> Result<Self> {
        let refused = || {
            KeelError::validation("keel.error.list.not_filterable")
                .field(format!("filters[{index}].key"))
                .param("field", filter.key.clone())
        };
        let field = Field::of(&filter.key, columns)
            .filter(|field| match field {
                Field::Name | Field::Namespace | Field::Kind => true,
                Field::CreatedAt => false,
                Field::Own(place) => holds_text(columns[*place].shape),
            })
            .ok_or_else(refused)?;
        let keeps = match filter.op {
            FilterOp::Eq => true,
            FilterOp::Ne => false,
            FilterOp::Gt | FilterOp::Gte | FilterOp::Lt | FilterOp::Lte => return Err(refused()),
        };
        Ok(Self {
            field,
            values: values(filter).iter().map(String::as_str).collect(),
            keeps,
        })
    }

    fn passes(&self, line: &Line) -> bool {
        self.holds(line.text(self.field))
    }

    pub(crate) fn holds(&self, text: Option<&str>) -> bool {
        text.is_some_and(|text| self.values.contains(&text)) == self.keeps
    }
}

fn values(filter: &Filter) -> &[String] {
    match &filter.value {
        FilterValue::One(value) => std::slice::from_ref(value),
        FilterValue::Many(values) => values.as_slice(),
    }
}

fn asked(filters: &[Filter]) -> Result<BTreeSet<Namespace>> {
    let found = filters
        .iter()
        .enumerate()
        .find(|(_, filter)| filter.key == NAMESPACE && filter.op == FilterOp::Eq);
    let Some((index, filter)) = found else {
        return Ok(BTreeSet::new());
    };
    values(filter)
        .iter()
        .map(|value| {
            Namespace::parse(value).map_err(|_| {
                KeelError::validation("keel.error.list.filter_value")
                    .field(format!("filters[{index}].value"))
                    .param("value", value.clone())
            })
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Wording<'t> {
    entity: &'t str,
    own: Option<&'static dyn Own>,
    texts: &'t dyn Texts,
    lang: &'t str,
}

impl Wording<'_> {
    fn state<'l>(&self, own: &OwnColumn, place: usize, line: &'l Line) -> Option<&'l str> {
        match self.own {
            Some(list) => list.state(own, place, line),
            None => own.standing.and_then(|_| line.text(Field::Own(place))),
        }
    }

    fn code<'l>(&self, line: &'l Line) -> Option<&'l str> {
        self.own.and_then(|list| list.code(line))
    }

    fn shown(&self, line: &Line) -> Option<String> {
        self.own
            .and_then(|list| list.shown(line, self.texts, self.lang))
    }

    fn word(&self, column: &str, state: &str) -> String {
        search::word(self.texts, self.lang, self.entity, column, state)
    }
}

struct Search<'s> {
    needle: String,
    fields: Vec<Field>,
    columns: &'s [OwnColumn],
    wording: Wording<'s>,
    said: BTreeMap<(&'static str, &'s str), bool>,
}

impl<'s> Search<'s> {
    fn of(text: &str, keys: &[String], columns: &'s [OwnColumn], wording: Wording<'s>) -> Self {
        Self {
            needle: search::folded(text.trim()),
            fields: keys
                .iter()
                .filter_map(|key| Field::of(key, columns))
                .collect(),
            columns,
            wording,
            said: BTreeMap::new(),
        }
    }

    fn finds(&mut self, line: &'s Line) -> bool {
        let Self {
            needle,
            fields,
            columns,
            wording,
            said,
        } = self;
        let needle = needle.as_str();
        let holds = |text: &str| search::folded(text).contains(needle);
        needle.is_empty()
            || fields.iter().any(|field| {
                let state = match *field {
                    Field::Own(place) => {
                        let own = &columns[place];
                        wording
                            .state(own, place, line)
                            .map(|state| (own.key, state))
                    }
                    _ => None,
                };
                let Some((column, state)) = state else {
                    return line.text(*field).is_some_and(holds);
                };
                *said
                    .entry((column, state))
                    .or_insert_with(|| holds(state) || holds(&wording.word(column, state)))
                    || wording.code(line).is_some_and(holds)
                    || wording.shown(line).is_some_and(|text| holds(&text))
            })
    }
}

struct Chosen<'s> {
    lines: Vec<(usize, &'s Line)>,
    hidden: usize,
}

fn chosen<'s>(
    sheet: &'s Sheet,
    query: &ListQuery,
    search: &[String],
    columns: &'s [OwnColumn],
    showing: &Showing,
    wording: Wording<'s>,
) -> Result<Chosen<'s>> {
    let sieves = Sieve::all(&query.filters, columns)?;
    let hides_system =
        showing.hides_system() && !query.filters.iter().any(|filter| filter.key == NAMESPACE);
    let mut search = Search::of(&query.search, search, columns, wording);
    let is_hidden = |line: &Line| {
        hides_system
            && line
                .namespace
                .as_ref()
                .is_some_and(|namespace| !showing.shows(namespace.as_str()))
    };
    let is_left_out = |line: &Line| {
        showing.names().is_some_and(|names| match wording.own {
            Some(own) => !own.is_shown(line, names),
            None => !is_shown(line, names),
        })
    };
    let (field, down) = match &query.sort {
        None => (Field::Name, false),
        Some(sort) => {
            let field = Field::of(&sort.key, columns).ok_or_else(|| {
                KeelError::validation("keel.error.list.not_sortable")
                    .field("sort.key")
                    .param("field", sort.key.clone())
            })?;
            (field, sort.dir == SortDir::Desc)
        }
    };
    let mut hidden = 0;
    let mut found: Vec<(Option<Rank>, usize, &Line)> = Vec::new();
    for (place, line) in sheet.lines.iter().enumerate() {
        if is_left_out(line)
            || !search.finds(line)
            || !sieves.iter().all(|sieve| sieve.passes(line))
        {
            continue;
        }
        if is_hidden(line) {
            hidden += 1;
        } else {
            found.push((line.rank(field, columns), place, line));
        }
    }
    found.sort_by(|(one, _, line), (other, _, next)| {
        ranked(one.as_ref(), other.as_ref(), down).then_with(|| line.place().cmp(&next.place()))
    });
    let lines = found.into_iter().map(|(_, place, line)| (place, line));
    Ok(Chosen {
        lines: lines.collect(),
        hidden,
    })
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectRow",
    rename_all = "camelCase"
)]
pub(crate) struct Listed {
    pub id: String,
    pub object: Option<String>,
    pub name: String,
    pub namespace: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    #[serde(flatten)]
    pub cells: Cells,
}

impl Listed {
    fn of(cluster: Id, place: usize, line: &Line, columns: &'static [OwnColumn]) -> Self {
        let row = line.object.clone().and_then(|name| {
            let address = ObjectAddress::of(cluster, line.kind, line.namespace.clone(), name)?;
            ObjectRow::parse(&format!("{address}/{}", line.uid)).ok()
        });
        Self {
            id: row
                .as_ref()
                .map_or_else(|| format!("-/{place}"), ToString::to_string),
            object: row.map(|row| row.address.to_string()),
            name: line.name.clone(),
            namespace: line.namespace.as_ref().map(ToString::to_string),
            created_at: line.created_at,
            cells: columns
                .iter()
                .enumerate()
                .map(|(place, own)| (own.key, line.cell(place).map_or(Value::Null, shown)))
                .collect(),
        }
    }
}

pub(crate) struct Objects {
    pub section: &'static Section,
    pub reader: Reader,
}

fn chosen_entry(section: &Section, scope: &Map<String, Value>) -> Result<Option<&'static Entry>> {
    let given = scope
        .get(KIND_PARAM)
        .filter(|given| section.is_defined() && !given.is_null());
    let Some(given) = given else {
        return Ok(None);
    };
    let named = given.as_str().and_then(|text| text.split_once('.'));
    named
        .and_then(|named| entries(section.kinds).find(|entry| (entry.plural, entry.group) == named))
        .map(Some)
        .ok_or_else(foreign_kind)
}

#[async_trait]
impl ListSource for Objects {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let chosen = chosen_entry(self.section, &call.params().scope)?;
        let Some(entry) = chosen.filter(|_| self.section.is_mixed()) else {
            return self.page(call, spec, None).await;
        };
        let page = self.page(call, spec, Some(entry)).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let named = json!({ "kind": entry.kind, "group": entry.group });
        let heading = texts.text(lang, HEADING, &named);
        Ok(page.heading(heading.unwrap_or_else(|| HEADING.to_owned())))
    }
}

impl Objects {
    async fn page(
        &self,
        call: &Call<ListQuery>,
        spec: &ListSpec,
        only: Option<&'static Entry>,
    ) -> Result<Page<Listed>> {
        let kinds = || {
            let is_asked = move |entry: &&Entry| only.is_none_or(|one| one.id == entry.id);
            entries(self.section.kinds).filter(is_asked)
        };
        let query = call.params();
        let showing = if is_placed(self.section) {
            Showing::of_scope(&query.scope)?
        } else {
            Showing::default()
        };
        let picked = Picked::of(&showing, &query.filters)?;
        let columns = self.section.columns;
        let Some((cluster, gate)) = Gate::chosen(call.db(), &query.scope).await? else {
            return Ok(Page::new(Vec::new(), 0));
        };
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let placed = kinds().find(|entry| entry.namespaced);
        let shown = |is_empty| showing.told(&gate, placed?, is_empty, texts.as_ref(), lang);
        let Some(picked) = picked else {
            return Ok(Page::new(Vec::new(), 0).notes(shown(false)));
        };
        let own = self.section.own;
        let around = Around {
            db: call.db(),
            gate: &gate,
            reader: &self.reader,
        };
        let (read, tally) = tokio::try_join!(
            self.reader
                .section(call.db(), &gate, self.section.reads(), &picked),
            async {
                match own {
                    Some(own) => own.tally(around).await,
                    None => Ok(None),
                }
            },
        )?;
        let Found { sheet, missed } = match read {
            Ok(found) => found.only(only),
            Err(unread) => {
                let refusal = match only {
                    None => Some(unread.refusal),
                    Some(entry) => {
                        let closed = gate.list(entry, &picked.names).err();
                        closed.or_else(|| unread.of(entry).cloned())
                    }
                };
                let page = Page::new(Vec::new(), 0);
                return Ok(match refusal {
                    Some(refusal) => page.notice(refusal.notice(cluster, texts.as_ref(), lang)),
                    None => page,
                });
            }
        };
        let sheet = match tally {
            Some(tally) => Arc::new(sheet.filled(tally.place, |line| tally.of(line))),
            None => sheet,
        };
        let mut notes = unseen(&missed, texts.as_ref(), lang);
        notes.extend(unopened(&sheet, texts.as_ref(), lang));
        let wording = Wording {
            entity: self.section.entity(),
            own,
            texts: texts.as_ref(),
            lang,
        };
        let Chosen {
            lines: found,
            hidden,
        } = chosen(&sheet, query, &spec.search, columns, &showing, wording)?;
        let is_narrowed = !query.search.trim().is_empty() || !query.filters.is_empty();
        let is_empty = found.is_empty()
            && !is_narrowed
            && missed.is_empty()
            && !sheet.cut
            && sheet.closed.is_empty();
        let is_failed = missed.iter().any(|one| !one.refusal.is_chosen());
        let notice = missed
            .first()
            .filter(|_| is_failed && found.is_empty() && hidden == 0 && !is_narrowed)
            .map(|one| {
                let notice = one.refusal.notice(cluster, texts.as_ref(), lang);
                notice.text(std::mem::take(&mut notes).join(". "))
            });
        notes.extend(unread(&sheet.lines, texts.as_ref(), lang));
        let size = query.page_size as usize;
        let passed = (query.page as usize).saturating_sub(1).saturating_mul(size);
        let data = found
            .iter()
            .skip(passed)
            .take(size)
            .map(|(place, line)| {
                let mut row = Listed::of(cluster, *place, line, columns);
                if self.section.is_mixed() {
                    row.cells.insert(KIND, json!(line.kind.kind));
                }
                if let Some(own) = own {
                    own.dress(&mut row.cells, texts.as_ref(), lang);
                }
                row
            })
            .collect();
        let page = Page::new(data, found.len() as u64);
        let mut said: Vec<String> = own
            .and_then(|own| own.footer(&found, texts.as_ref(), lang))
            .into_iter()
            .collect();
        let left_out = [
            sheet.cut.then(|| {
                let spread = kinds().find_map(|entry| gate.spread(entry, &picked.names));
                let is_wide = spread.is_some();
                let key = own.map_or_else(|| cut(is_wide), |own| own.cut(is_wide));
                (key, json!({ "limit": sheet.among(spread.as_ref()) }))
            }),
            (hidden > 0).then(|| (SYSTEM, json!({ "count": hidden }))),
        ];
        let left_out = left_out.into_iter().flatten().map(|(key, params)| {
            texts
                .text(lang, key, &params)
                .unwrap_or_else(|| key.to_owned())
        });
        let left_out = left_out.chain(shown(is_empty));
        if found.is_empty() {
            notes.extend(left_out);
        } else {
            said.extend(left_out);
        }
        let page = page.notes(notes);
        let page = match notice {
            Some(notice) => page.notice(notice),
            None => page,
        };
        Ok(if said.is_empty() {
            page
        } else {
            page.footer(said.join(". "))
        })
    }
}

fn unseen(missed: &[Missed], texts: &dyn Texts, lang: &str) -> Vec<String> {
    let mut told: Vec<(Vec<&str>, &Refusal)> = Vec::new();
    for one in missed {
        match told.iter_mut().find(|(_, own)| **own == one.refusal) {
            Some((kinds, _)) => kinds.push(one.kind),
            None => told.push((vec![one.kind], &one.refusal)),
        }
    }
    told.into_iter()
        .map(|(kinds, refusal)| {
            let [_, text] = refusal.words(texts, lang);
            let params = json!({ "kind": kinds.join(", "), "text": text });
            texts
                .text(lang, MISSED, &params)
                .unwrap_or_else(|| MISSED.to_owned())
        })
        .collect()
}

pub(crate) fn unopened(sheet: &Sheet, texts: &dyn Texts, lang: &str) -> Option<String> {
    let names = named(&sheet.closed);
    (!names.is_empty()).then(|| {
        texts
            .text(lang, CLOSED, &json!({ "names": names }))
            .unwrap_or_else(|| CLOSED.to_owned())
    })
}

fn named<'n>(closed: impl IntoIterator<Item = &'n Namespace>) -> String {
    let closed: Vec<&str> = closed.into_iter().map(Namespace::as_str).collect();
    let shown = closed.len().min(CLOSED_NAMED);
    let names = closed[..shown].join(", ");
    match closed.len() - shown {
        0 => names,
        more => format!("{names} +{more}"),
    }
}

fn unread(lines: &[Line], texts: &dyn Texts, lang: &str) -> Option<String> {
    let mut kinds: Vec<&str> = Vec::new();
    for line in lines.iter().filter(|line| line.pause_unread) {
        if !kinds.contains(&line.kind.kind) {
            kinds.push(line.kind.kind);
        }
    }
    if kinds.is_empty() {
        return None;
    }
    let params = json!({ "kind": kinds.join(", ") });
    let told = texts.text(lang, UNREAD, &params);
    Some(told.unwrap_or_else(|| UNREAD.to_owned()))
}

fn is_placed(section: &Section) -> bool {
    entries(section.kinds).any(|entry| entry.namespaced)
}

pub(crate) fn plain(own: &OwnColumn) -> Column {
    if let Some(standing) = own.standing {
        let column = standing.column(own.key);
        return if own.is_beside {
            column.beside()
        } else {
            column
        };
    }
    let kind = match own.shape {
        Shape::Number => ColumnType::Number,
        Shape::Flag => ColumnType::Boolean,
        Shape::Text | Shape::Words | Shape::Address | Shape::Size => ColumnType::Text,
    };
    Column::new(own.key, kind).sortable()
}

pub(crate) fn list(section: &'static Section, reader: Reader) -> FunctionDef {
    listed(section, reader, READ, GET)
}

pub(crate) fn listed(
    section: &'static Section,
    reader: Reader,
    right: &str,
    page: &str,
) -> FunctionDef {
    let entity = section.entity();
    let entries = || section.kinds.iter().filter_map(|kind| catalog::by_id(kind));
    let namespace = is_placed(section).then_some(NAMESPACE);
    let narrowed = namespace.map(|_| NAMESPACES_PARAM);
    let kind = section.is_mixed().then_some(KIND);
    let chosen = section.is_defined().then_some(KIND_PARAM);
    let searched: Vec<&str> = match section.own {
        Some(own) => own.search().to_vec(),
        None => section
            .columns
            .iter()
            .filter(|own| holds_text(own.shape))
            .map(|own| own.key)
            .collect(),
    };
    let drawn = |column: &OwnColumn| match section.own {
        Some(own) => own.column(column),
        None => Some(plain(column)),
    };
    let (first, others): (Vec<&OwnColumn>, Vec<&OwnColumn>) =
        section.columns.iter().partition(|own| own.key == STATUS);
    let mut screen = List::new(&format!("{}.title", section.function))
        .continuous()
        .scope([CLUSTER_PARAM].into_iter().chain(narrowed).chain(chosen))
        .search(
            [NAME]
                .into_iter()
                .chain(namespace)
                .chain(kind)
                .chain(searched),
        )
        .column(
            Column::new(NAME, ColumnType::Link)
                .to(page, OPENED)
                .sortable()
                .primary(),
        );
    for column in first.into_iter().filter_map(drawn) {
        screen = screen.column(column);
    }
    if let Some(namespace) = namespace {
        screen = screen.column(
            Column::new(namespace, ColumnType::Text)
                .sortable()
                .filter_remote(namespaces::OPTIONS)
                .filter_unless(CLUSTER_PARAM)
                .pinned(ANYWHERE),
        );
    }
    if let Some(kind) = kind {
        screen = screen.column(
            Column::new(kind, ColumnType::Text)
                .sortable()
                .filter_options(entries().map(|entry| entry.kind)),
        );
    }
    for column in others.into_iter().filter_map(drawn) {
        screen = screen.column(column);
    }
    screen = screen
        .column(Column::new(CREATED_AT, ColumnType::Datetime).sortable())
        .action(
            Action::new(OPEN, ActionRole::Child)
                .screen(page)
                .params(OPENED)
                .icon("folder-open")
                .hidden_if("object == null")
                .default()
                .row_only(),
        );
    let is_deleted = section.kinds.iter().all(|kind| DELETED.contains(kind));
    screen = if is_deleted {
        screen
            .fixed_if("object == null")
            .action(
                Action::new(REMOVE, ActionRole::Delete)
                    .function(DELETE)
                    .hidden_if("object == null")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        from: Some(PREVIEW.to_owned()),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions([OPEN, REMOVE])
    } else {
        screen.row_actions([OPEN])
    };
    screen = button_of(section.kinds)
        .into_iter()
        .fold(screen, List::action);
    let (sorted, dir) = section.own.map_or((NAME, SortDir::Asc), |own| own.sort());
    function::<ListQuery, Page<Listed>>(section.function)
        .kind(Kind::List)
        .access(Level::Admin, right)
        .unowned()
        .ui(screen
            .aside(page, OPENED)
            .empty(&format!("{entity}.empty"), None)
            .invalidate_on(["kube.object.*", "kube.workload.*", "kube.cluster.*"]))
        .default_sort(sorted, dir)
        .source(Objects { section, reader })
}

#[cfg(test)]
mod tests {
    use keel::sdk::futures::future::pending;
    use keel::sdk::tokio;
    use keel_kube_client::FluxObject;

    use super::*;
    use crate::cluster;
    use crate::kinds::SECTIONS;

    const COLUMNS: &[OwnColumn] = &[
        OwnColumn {
            key: "keys",
            from: "Data",
            other: None,
            shape: Shape::Number,
            standing: None,
            is_placed: false,
            is_beside: false,
        },
        OwnColumn {
            key: "class",
            from: "Class",
            other: None,
            shape: Shape::Text,
            standing: None,
            is_placed: false,
            is_beside: false,
        },
    ];

    const WORDING: Wording<'static> = Wording {
        entity: "kube.config_map",
        own: None,
        texts: &Keys,
        lang: "en",
    };

    fn line(namespace: &str, name: &str, cells: [Option<Cell>; 2]) -> Line {
        Line {
            pause_unread: false,
            kind: catalog::by_id("config_map").expect("a kind"),
            uid: "u".to_owned(),
            name: name.to_owned(),
            object: ObjectName::parse(name).ok(),
            namespace: Namespace::parse(namespace).ok(),
            created_at: None,
            cells: cells
                .iter()
                .zip(COLUMNS)
                .map(|(cell, own)| fitting(own.shape, cell.as_ref()?))
                .collect(),
        }
    }

    fn number(number: f64) -> Option<Cell> {
        Some(Cell::Number(number))
    }

    fn text(text: &str) -> Option<Cell> {
        Some(Cell::Text(text.to_owned()))
    }

    fn sheet() -> Sheet {
        let lines = vec![
            line("shop", "Zeta", [number(10.0), text("nginx")]),
            line("shop", "alpha", [None, text("<none>")]),
            line("front", "alpha", [number(9.0), text("Traefik")]),
            line("kube-system", "ca", [number(1.0), number(2.0)]),
        ];
        Sheet::new(lines, false, Vec::new())
    }

    fn found(query: Value) -> Result<Vec<String>> {
        let query: ListQuery = keel::sdk::serde_json::from_value(query).expect("a query");
        let search = ["name", "namespace", "class"].map(str::to_owned);
        let sheet = sheet();
        let found = chosen(
            &sheet,
            &query,
            &search,
            COLUMNS,
            &Showing::Ordinary,
            WORDING,
        )?;
        Ok(found
            .lines
            .into_iter()
            .map(|(_, line)| format!("{}/{}", line.place().1.expect("a namespace"), line.name))
            .collect())
    }

    #[test]
    fn a_printed_word_becomes_what_its_column_holds_or_nothing() {
        let some = |text: &str| Some(Cell::Text(text.to_owned()));
        for (shape, printed, expected) in [
            (Shape::Flag, "True", Some(Cell::Flag(true))),
            (Shape::Flag, "false", Some(Cell::Flag(false))),
            (Shape::Flag, "Unknown", None),
            (Shape::Number, "2", number(2.0)),
            (Shape::Number, "<unset>", None),
            (Shape::Number, "2 of 3", None),
            (Shape::Text, "N/A", None),
            (Shape::Text, "50%", some("50%")),
            (
                Shape::Words,
                r#"["a.example.com","b.example.com"]"#,
                some("a.example.com, b.example.com"),
            ),
            (Shape::Words, "[]", None),
            (Shape::Words, r#"["cut.exam"#, some(r#"["cut.exam"#)),
            (
                Shape::Address,
                "https://robot:hunter2@git.example.com/apps",
                some("https://git.example.com/apps"),
            ),
            (Shape::Address, "file:///etc/passwd", None),
            (
                Shape::Address,
                "robot:hunter2@minio:9000",
                some("minio:9000"),
            ),
        ] {
            let cell = Cell::Text(printed.to_owned());
            assert_eq!(fitting(shape, &cell), expected, "{shape:?} {printed}");
        }
        assert_eq!(fitting(Shape::Address, &Cell::Number(1.0)), None);
    }

    #[test]
    fn rows_are_ordered_by_what_the_column_holds_and_the_empty_ones_come_last() {
        let sorted = |key: &str, dir: &str| {
            found(json!({ "sort": { "key": key, "dir": dir } })).expect("the rows")
        };
        assert_eq!(
            sorted("name", "asc"),
            ["front/alpha", "shop/alpha", "shop/Zeta"]
        );
        assert_eq!(
            sorted("keys", "asc"),
            ["front/alpha", "shop/Zeta", "shop/alpha"]
        );
        assert_eq!(
            sorted("keys", "desc"),
            ["shop/Zeta", "front/alpha", "shop/alpha"]
        );
        assert_eq!(
            sorted("class", "desc"),
            ["front/alpha", "shop/Zeta", "shop/alpha"]
        );
    }

    #[test]
    fn sizes_are_ordered_by_their_bytes_and_one_that_is_not_read_comes_last() {
        let columns = [OwnColumn {
            key: "capacity",
            from: "Capacity",
            other: None,
            shape: Shape::Size,
            standing: None,
            is_placed: false,
            is_beside: false,
        }];
        let sized = |size: &str| Line {
            pause_unread: false,
            cells: vec![fitting(Shape::Size, &Cell::Text(size.to_owned()))],
            ..line("shop", size, [None, None])
        };
        let lines = ["9Gi", "big", "10Gi", "500M", "1Ti"].map(sized);
        let sheet = Sheet::new(lines.into(), false, Vec::new());
        for (dir, expected) in [
            ("asc", ["500M", "9Gi", "10Gi", "1Ti", "big"]),
            ("desc", ["1Ti", "10Gi", "9Gi", "500M", "big"]),
        ] {
            let query = json!({ "sort": { "key": "capacity", "dir": dir } });
            let query: ListQuery = keel::sdk::serde_json::from_value(query).expect("a query");
            let found = chosen(&sheet, &query, &[], &columns, &Showing::Ordinary, WORDING)
                .expect("the rows");
            let names: Vec<&str> = found
                .lines
                .iter()
                .map(|(_, line)| line.name.as_str())
                .collect();
            assert_eq!(names, expected, "{dir}");
        }
    }

    #[test]
    fn a_filter_works_on_the_text_of_a_column_and_on_nothing_else() {
        let filtered = |filter: Value| found(json!({ "filters": [filter] }));
        let kept = filtered(json!({ "key": "class", "op": "ne", "value": ["nginx", "Traefik"] }));
        assert_eq!(kept.expect("the rows"), ["shop/alpha"]);
        let system = filtered(json!({ "key": "namespace", "value": "kube-system" }));
        assert_eq!(system.expect("the rows"), ["kube-system/ca"]);
        for filter in [
            json!({ "key": "keys", "value": "9" }),
            json!({ "key": "createdAt", "value": "2026-12-26" }),
            json!({ "key": "name", "op": "gt", "value": "a" }),
        ] {
            let refused = filtered(filter.clone()).expect_err("a refusal");
            assert_eq!(refused.key(), "keel.error.list.not_filterable", "{filter}");
        }
    }

    #[test]
    fn a_row_without_a_usable_name_is_shown_but_leads_nowhere() {
        let cluster = Id::ROOT_ACCOUNT;
        let mut hostile = line("shop", "a/b", [number(1.5), None]);
        hostile.uid = format!("{cluster}/config_map/shop/settings/u");
        let shown = json!(Listed::of(cluster, 7, &hostile, COLUMNS));
        assert_eq!(
            shown,
            json!({
                "id": "-/7", "object": null, "name": "a/b", "namespace": "shop",
                "createdAt": null, "keys": 1.5, "class": null,
            })
        );
        assert!(ObjectRow::parse("-/7").is_err());

        let usable = line("shop", "settings", [number(3.0), None]);
        let shown = json!(Listed::of(cluster, 0, &usable, COLUMNS));
        let object = format!("{cluster}/config_map/shop/settings");
        assert_eq!(shown["object"], json!(object));
        assert_eq!(shown["id"], json!(format!("{object}/u")));
        assert_eq!(shown["keys"], json!(3));
    }

    #[test]
    fn a_row_whose_uid_cannot_be_sent_back_leads_nowhere() {
        for uid in [String::new(), "u 1".to_owned(), "u".repeat(129)] {
            let mut nameless = line("shop", "settings", [None, None]);
            nameless.uid = uid;
            let shown = json!(Listed::of(Id::ROOT_ACCOUNT, 3, &nameless, COLUMNS));
            assert_eq!(
                (&shown["id"], &shown["object"], &shown["name"]),
                (&json!("-/3"), &Value::Null, &json!("settings"))
            );
        }
    }

    #[test]
    fn a_pause_that_a_cut_answer_did_not_reach_is_unknown() {
        let own = |name: &str, state: FluxState| FluxObject {
            name: name.to_owned(),
            object: ObjectName::parse(name).ok(),
            namespace: Namespace::parse("shop").ok(),
            state,
            reason: None,
            message: None,
            since: None,
            revision: None,
            applied: None,
            applied_unknown: false,
        };
        let gone = || vec![Namespace::parse("gone").expect("a namespace")];
        for (cut, closed, others) in [
            (false, Vec::new(), Course::Steady),
            (true, Vec::new(), Course::Unread),
            (false, gone(), Course::Unread),
        ] {
            let courses = Courses::of(FluxObjects {
                objects: vec![
                    own("held", FluxState::Suspended),
                    own("broken", FluxState::Failed),
                ],
                cut,
                closed,
            });
            let one = |namespace: &str, name: &str| {
                courses.one(
                    Namespace::parse(namespace).ok().as_ref(),
                    ObjectName::parse(name).ok().as_ref(),
                )
            };
            assert_eq!(one("shop", "held"), Course::Paused, "{cut}");
            assert_eq!(one("shop", "broken"), Course::Steady, "{cut}");
            assert_eq!(one("shop", "later"), others, "{cut}");
            assert_eq!(one("front", "held"), others, "{cut}");
        }
    }

    const ROLES: &[&str] = &["cluster_role", "role"];

    fn spaces(names: &[&str]) -> BTreeSet<Namespace> {
        let named = |name: &&str| Namespace::parse(name).expect("a namespace");
        names.iter().map(named).collect()
    }

    fn filtered(names: &[&str]) -> Picked {
        Picked {
            names: spaces(names),
            by_filter: true,
        }
    }

    struct Keys;

    impl Texts for Keys {
        fn text(&self, _: &str, key: &str, params: &Value) -> Option<String> {
            Some(format!("{key} {params}"))
        }
    }

    async fn roles(first: Option<Refusal>, second: Result<(), Refusal>) -> Result<Sheet, Refusal> {
        let whole = Gate::of(cluster::sample("view"));
        let steps = Steps::of(&whole, ROLES, &Picked::default()).open;
        let until = Instant::now() + Duration::from_millis(100);
        let read = |(entry, _): Step, _| {
            let (first, second) = (first.clone(), second.clone());
            async move {
                match first {
                    _ if entry.id == "role" => second.map(|()| Lines {
                        lines: vec![line("shop", "viewer", [None, None])],
                        ..Lines::default()
                    }),
                    Some(refusal) => Err(refusal),
                    None => pending().await,
                }
            }
        };
        let gathered = gathered(steps, until, read).await;
        gathered.map_err(|unread| unread.refusal)
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_section_of_two_kinds_shows_the_one_it_read_and_names_the_other() {
        let foreign = Refusal::Foreign {
            verb: "list",
            resource: "clusterroles".to_owned(),
            group: String::new(),
        };
        let named = |refusal: Refusal| Missed {
            kind: "ClusterRole",
            refusal,
        };
        for (first, missed) in [
            (Some(foreign.clone()), vec![named(foreign.clone())]),
            (Some(Refusal::Absent), Vec::new()),
            (None, vec![named(unanswered())]),
        ] {
            let sheet = roles(first, Ok(())).await.expect("the other kind");
            assert_eq!((sheet.lines.len(), &sheet.missed), (1, &missed));
        }
        for (first, second, told) in [
            (Refusal::Absent, foreign.clone(), foreign.clone()),
            (foreign.clone(), Refusal::Absent, foreign),
            (Refusal::Absent, Refusal::Absent, Refusal::Absent),
        ] {
            assert_eq!(roles(Some(first), Err(second)).await.err(), Some(told));
        }

        let gate = Gate::of(cluster::Model {
            namespaces: Some(json!(["shop"])),
            ..cluster::sample("view")
        });
        let steps = Steps::of(&gate, ROLES, &Picked::default());
        assert_eq!(steps.open.len(), 1);
        assert_eq!(steps.closed, [named(Refusal::Outside)]);
        assert_eq!(
            unseen(&steps.closed, &Keys, "en"),
            [
                "kube.object.missed {\"kind\":\"ClusterRole\",\"text\":\"kube.object.refusal.outside.text {}\"}"
            ]
        );
    }

    #[test]
    fn what_names_other_namespaces_is_closed_while_the_rest_of_its_section_is_read() {
        let narrow = Gate::of(cluster::Model {
            namespaces: Some(json!(["shop"])),
            ..cluster::sample("view")
        });
        let kinds = ["trigger_authentication", "cluster_trigger_authentication"];
        let steps = Steps::of(&narrow, &kinds, &Picked::default());
        let read: Vec<_> = steps.open.iter().map(|(entry, _)| entry.id).collect();
        assert_eq!(read, ["trigger_authentication"]);
        let closed = Missed {
            kind: "ClusterTriggerAuthentication",
            refusal: Refusal::Outside,
        };
        assert_eq!(steps.closed, [closed]);
    }

    #[test]
    fn no_section_reads_a_namespace_that_is_left_out() {
        let bank = filtered(&["bank"]);
        for (mode, name) in [("only", "shop"), ("except", "bank")] {
            let gate = Gate::of(cluster::Model {
                secrets: true,
                reads: Some(json!({ "mode": mode, "namespaces": [name] })),
                ..cluster::sample("full")
            });
            for section in SECTIONS {
                let placed = entries(section.kinds).filter(|entry| entry.namespaced);
                let closed: Vec<_> = placed.map(|entry| entry.kind).collect();
                if closed.is_empty() {
                    continue;
                }
                let steps = Steps::of(&gate, section.kinds, &bank);
                assert!(steps.open.is_empty(), "{}", section.function);
                let refused = steps.closed.into_iter();
                let refused: Vec<_> = refused.map(|one| (one.kind, one.refusal)).collect();
                let expected: Vec<_> = closed
                    .into_iter()
                    .map(|kind| (kind, Refusal::LeftOut))
                    .collect();
                assert_eq!(refused, expected, "{}", section.function);
            }
        }
    }

    #[test]
    fn namespaces_that_did_not_open_are_named_and_a_crowd_of_them_is_numbered() {
        let sheet = |count: usize| {
            let closed = (0..count).filter_map(|own| Namespace::parse(&format!("n{own}")).ok());
            sheet().without(closed)
        };
        for (count, expected) in [
            (0, None),
            (2, Some("n0, n1")),
            (7, Some("n0, n1, n2, n3, n4 +2")),
        ] {
            let told = expected.map(|names| format!("{CLOSED} {}", json!({ "names": names })));
            assert_eq!(unopened(&sheet(count), &Keys, "en"), told);
        }
        assert!(!sheet(1).is_whole());
    }

    #[test]
    fn a_kind_without_a_namespace_is_passed_over_while_namespaces_are_chosen() {
        let shop = filtered(&["shop"]);
        let whole = Gate::of(cluster::sample("view"));
        let narrow = Gate::of(cluster::Model {
            namespaces: Some(json!(["shop"])),
            ..cluster::sample("view")
        });
        for gate in [&whole, &narrow] {
            let steps = Steps::of(gate, ROLES, &shop);
            let read: Vec<_> = steps.open.iter().map(|(entry, _)| entry.id).collect();
            assert_eq!((read, steps.closed), (vec!["role"], Vec::new()));
        }
        let alone = Steps::of(&whole, &["cluster_role"], &shop);
        assert_eq!(alone.open.len(), 1);
    }

    #[test]
    fn a_choice_in_the_menu_narrows_the_rights_and_never_widens_them() {
        let narrow = Gate::of(cluster::Model {
            namespaces: Some(json!(["data", "shop"])),
            ..cluster::sample("view")
        });
        for (menu, expected) in [
            (&["bank", "shop"][..], Ok(spaces(&["shop"]))),
            (&["data", "shop"], Ok(spaces(&["data", "shop"]))),
            (&["bank"], Err(Refusal::Outside)),
        ] {
            let picked = Picked::of(&Showing::Named(spaces(menu)), &[]);
            let picked = picked.expect("no filter").expect("a choice");
            let mut steps = Steps::of(&narrow, &["role"], &picked);
            let found = match steps.open.pop() {
                Some((_, scope)) => Ok(scope),
                None => Err(steps.closed.remove(0).refusal),
            };
            assert_eq!(found, expected.map(Scope::Named), "{menu:?}");
        }
    }
}
