use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::tokio::sync::{Semaphore, watch};
use keel::sdk::tokio::task::JoinSet;
use keel::sdk::tokio::time::{Instant, timeout_at};
use keel_kube_client::catalog::Entry;
use keel_kube_client::{Cell, Error, Namespace, ObjectName, Scope};

use crate::object_place::Refusal;
use crate::{cluster, probe, snapshot};

pub(crate) const ROWS: usize = 20_000;
const LOAD: Duration = Duration::from_secs(15);
const MARGIN: u32 = 15;
const SHORTEST: Duration = Duration::from_secs(5);
const LONGEST: Duration = Duration::from_secs(30);
const WEIGHT: usize = 48 << 20;
const HEAVIEST: usize = 24 << 20;
const AT_ONCE: usize = 8;
const PER_CLUSTER: usize = 2;

pub(crate) type Loaded = Result<Arc<Sheet>, Refusal>;
type Gathered = Result<Arc<Sheet>, Unread>;
type Tell = Arc<watch::Sender<Option<Gathered>>>;
type Told = watch::Receiver<Option<Gathered>>;

#[derive(Clone)]
pub(crate) struct Line {
    pub kind: &'static Entry,
    pub uid: String,
    pub name: String,
    pub object: Option<ObjectName>,
    pub namespace: Option<Namespace>,
    pub created_at: Option<DateTime<Utc>>,
    pub cells: Vec<Option<Cell>>,
    pub pause_unread: bool,
}

#[derive(Clone)]
pub(crate) struct CustomLine {
    pub uid: String,
    pub name: String,
    pub object: Option<ObjectName>,
    pub namespace: Option<Namespace>,
    pub created_at: Option<DateTime<Utc>>,
    pub cells: Vec<Option<Cell>>,
}

#[derive(Clone, Default)]
pub(crate) struct Drawn {
    pub columns: Vec<PageColumn>,
    pub lines: Vec<CustomLine>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Missed {
    pub kind: &'static str,
    pub refusal: Refusal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unread {
    pub refusal: Refusal,
    pub missed: Vec<Missed>,
}

impl Unread {
    pub(crate) fn of(&self, kind: &Entry) -> Option<&Refusal> {
        let own = self.missed.iter().find(|one| one.kind == kind.kind);
        own.map(|one| &one.refusal)
    }
}

impl From<Refusal> for Unread {
    fn from(refusal: Refusal) -> Self {
        Self {
            refusal,
            missed: Vec::new(),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Gap {
    pub cut: bool,
    pub closed: BTreeSet<Namespace>,
}

pub(crate) struct Sheet {
    pub lines: Vec<Line>,
    pub drawn: Drawn,
    pub cut: bool,
    pub missed: Vec<Missed>,
    pub closed: BTreeSet<Namespace>,
    gaps: BTreeMap<&'static str, Gap>,
    weight: usize,
}

fn counted(lines: &[Line]) -> BTreeMap<&'static str, usize> {
    let mut counted = BTreeMap::new();
    for line in lines {
        *counted.entry(line.kind.kind).or_default() += 1;
    }
    counted
}

fn worded(cells: &[Option<Cell>]) -> usize {
    cells
        .iter()
        .map(|cell| match cell {
            Some(Cell::Text(text)) => text.capacity(),
            _ => 0,
        })
        .sum()
}

fn fitted<T>(items: &mut Vec<T>, weight: &mut usize, of: impl Fn(&T) -> usize) -> bool {
    let over = items.iter().position(|item| {
        let next = *weight + of(item);
        let is_over = next > HEAVIEST;
        if !is_over {
            *weight = next;
        }
        is_over
    });
    if let Some(fits) = over {
        items.truncate(fits);
    }
    items.shrink_to_fit();
    over.is_some()
}

impl CustomLine {
    fn weight(&self) -> usize {
        size_of::<Self>()
            + self.cells.capacity() * size_of::<Option<Cell>>()
            + worded(&self.cells)
            + self.uid.capacity()
            + self.name.capacity()
            + self.object.as_ref().map_or(0, |name| name.as_str().len())
            + self
                .namespace
                .as_ref()
                .map_or(0, |namespace| namespace.as_str().len())
    }
}

impl Line {
    fn weight(&self) -> usize {
        size_of::<Self>()
            + self.cells.capacity() * size_of::<Option<Cell>>()
            + worded(&self.cells)
            + self.uid.capacity()
            + self.name.capacity()
            + self.object.as_ref().map_or(0, |name| name.as_str().len())
            + self
                .namespace
                .as_ref()
                .map_or(0, |namespace| namespace.as_str().len())
    }
}

impl Sheet {
    pub(crate) fn new(mut lines: Vec<Line>, cut: bool, missed: Vec<Missed>) -> Self {
        let mut weight = size_of::<Self>();
        let is_over = fitted(&mut lines, &mut weight, Line::weight);
        Self {
            lines,
            drawn: Drawn::default(),
            cut: cut || is_over,
            missed,
            closed: BTreeSet::new(),
            gaps: BTreeMap::new(),
            weight,
        }
    }

    pub(crate) fn gathered(
        lines: Vec<Line>,
        mut gaps: BTreeMap<&'static str, Gap>,
        missed: Vec<Missed>,
    ) -> Self {
        let cut = gaps.values().any(|gap| gap.cut);
        let closed: Vec<_> = gaps.values().flat_map(|gap| gap.closed.clone()).collect();
        let sent = counted(&lines);
        let sheet = Self::new(lines, cut, missed).without(closed);
        let kept = counted(&sheet.lines);
        for (kind, count) in sent {
            if kept.get(kind) != Some(&count) {
                gaps.entry(kind).or_default().cut = true;
            }
        }
        Self { gaps, ..sheet }
    }

    pub(crate) fn drawn(mut drawn: Drawn, cut: bool) -> Self {
        let of =
            |column: &PageColumn| size_of::<PageColumn>() + column.key.len() + column.label.len();
        let mut weight = size_of::<Self>() + drawn.columns.iter().map(of).sum::<usize>();
        let is_over = fitted(&mut drawn.lines, &mut weight, CustomLine::weight);
        Self {
            drawn,
            cut: cut || is_over,
            weight,
            ..Self::new(Vec::new(), false, Vec::new())
        }
    }

    pub(crate) fn without(mut self, closed: impl IntoIterator<Item = Namespace>) -> Self {
        self.closed.extend(closed);
        self
    }

    pub(crate) fn filled(&self, place: usize, cell: impl Fn(&Line) -> Option<Cell>) -> Self {
        let filled = |line: &Line| {
            let mut line = line.clone();
            let found = cell(&line);
            if let Some(empty) = line.cells.get_mut(place) {
                *empty = found;
            }
            line
        };
        Self {
            lines: self.lines.iter().map(filled).collect(),
            drawn: self.drawn.clone(),
            cut: self.cut,
            missed: self.missed.clone(),
            closed: self.closed.clone(),
            gaps: self.gaps.clone(),
            weight: self.weight,
        }
    }

    pub(crate) fn only(&self, kind: &Entry) -> Self {
        let lines = self.lines.iter().filter(|line| line.kind.id == kind.id);
        let missed = self.missed.iter().filter(|one| one.kind == kind.kind);
        let gap = self.gaps.get(kind.kind).cloned().unwrap_or_default();
        Self {
            lines: lines.cloned().collect(),
            drawn: self.drawn.clone(),
            cut: gap.cut,
            missed: missed.cloned().collect(),
            closed: gap.closed.clone(),
            gaps: BTreeMap::from([(kind.kind, gap)]),
            weight: self.weight,
        }
    }

    pub(crate) fn is_whole(&self) -> bool {
        !self.cut && self.is_complete()
    }

    fn is_complete(&self) -> bool {
        self.missed.is_empty()
            && self.closed.is_empty()
            && !self.lines.iter().any(|line| line.pause_unread)
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Key {
    cluster: String,
    print: [u8; 32],
    section: &'static str,
    reads: Vec<(Cow<'static, str>, Scope)>,
}

impl Key {
    pub(crate) fn new<'s>(
        row: &cluster::Model,
        section: &'static str,
        reads: impl Iterator<Item = (impl Into<Cow<'static, str>>, &'s Scope)>,
    ) -> Self {
        Self {
            cluster: row.id.clone(),
            print: snapshot::print(row),
            section,
            reads: reads
                .map(|(kind, scope)| (kind.into(), scope.clone()))
                .collect(),
        }
    }
}

enum Held {
    Loading {
        ticket: u64,
        tell: Tell,
    },
    Ready {
        sheet: Arc<Sheet>,
        since: Instant,
        until: Instant,
    },
}

enum Joined {
    Ready(Arc<Sheet>),
    Waiting(Told),
    First {
        ticket: u64,
        tell: Tell,
        told: Told,
        lane: Arc<Semaphore>,
    },
}

#[derive(Default)]
struct Shelf {
    held: BTreeMap<Key, Held>,
    lanes: BTreeMap<String, Arc<Semaphore>>,
    tickets: u64,
}

impl Shelf {
    fn fresh(&self, key: &Key, now: Instant) -> Option<Arc<Sheet>> {
        match self.held.get(key)? {
            Held::Ready { sheet, until, .. } if now < *until => Some(Arc::clone(sheet)),
            Held::Ready { .. } | Held::Loading { .. } => None,
        }
    }

    fn join(&mut self, key: &Key, now: Instant) -> Joined {
        if let Some(sheet) = self.fresh(key, now) {
            return Joined::Ready(sheet);
        }
        if let Some(Held::Loading { tell, .. }) = self.held.get(key) {
            return Joined::Waiting(tell.subscribe());
        }
        self.tickets += 1;
        let ticket = self.tickets;
        let (tell, told) = watch::channel(None);
        let tell = Arc::new(tell);
        self.held.insert(
            key.clone(),
            Held::Loading {
                ticket,
                tell: Arc::clone(&tell),
            },
        );
        let lane = self
            .lanes
            .entry(key.cluster.clone())
            .or_insert_with(|| Arc::new(Semaphore::new(PER_CLUSTER)));
        Joined::First {
            ticket,
            tell,
            told,
            lane: Arc::clone(lane),
        }
    }

    fn keep(&mut self, key: &Key, ticket: u64, sheet: &Arc<Sheet>, took: Duration, now: Instant) {
        if !self.leave(key, ticket) {
            return;
        }
        self.sweep(now);
        let lives = if sheet.is_complete() {
            (took * 4).clamp(SHORTEST, LONGEST)
        } else {
            SHORTEST
        };
        self.held.insert(
            key.clone(),
            Held::Ready {
                sheet: Arc::clone(sheet),
                since: now,
                until: now + lives,
            },
        );
        while self.weight() > WEIGHT {
            let Some(oldest) = self.oldest() else {
                break;
            };
            self.held.remove(&oldest);
        }
    }

    fn leave(&mut self, key: &Key, ticket: u64) -> bool {
        let own = matches!(
            self.held.get(key),
            Some(Held::Loading { ticket: taken, .. }) if *taken == ticket
        );
        if own {
            self.held.remove(key);
        }
        own
    }

    fn forget(&mut self, cluster: &str, kind: &str) {
        self.held.retain(|key, _| {
            key.cluster != cluster || key.reads.iter().all(|(read, _)| read != kind)
        });
    }

    fn sweep(&mut self, now: Instant) {
        self.held.retain(|_, held| match held {
            Held::Loading { .. } => true,
            Held::Ready { until, .. } => now < *until,
        });
        self.lanes.retain(|_, lane| Arc::strong_count(lane) > 1);
    }

    fn weight(&self) -> usize {
        self.held
            .values()
            .map(|held| match held {
                Held::Loading { .. } => 0,
                Held::Ready { sheet, .. } => sheet.weight,
            })
            .sum()
    }

    fn oldest(&self) -> Option<Key> {
        self.held
            .iter()
            .filter_map(|(key, held)| match held {
                Held::Loading { .. } => None,
                Held::Ready { since, .. } => Some((*since, key)),
            })
            .min()
            .map(|(_, key)| key.clone())
    }
}

struct Turn {
    shelf: Arc<Mutex<Shelf>>,
    key: Key,
    ticket: u64,
}

impl Turn {
    fn is_awaited(&self, tell: &Tell) -> bool {
        let mut shelf = locked(&self.shelf);
        let is_awaited = tell.receiver_count() > 0;
        if !is_awaited {
            shelf.leave(&self.key, self.ticket);
        }
        is_awaited
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        locked(&self.shelf).leave(&self.key, self.ticket);
    }
}

pub struct Sheets {
    shelf: Arc<Mutex<Shelf>>,
    slots: Arc<Semaphore>,
    tasks: Mutex<Option<JoinSet<()>>>,
    limit: Duration,
}

impl Default for Sheets {
    fn default() -> Self {
        Self {
            shelf: Arc::default(),
            slots: Arc::new(Semaphore::new(AT_ONCE)),
            tasks: Mutex::new(Some(JoinSet::new())),
            limit: LOAD,
        }
    }
}

impl Sheets {
    pub(crate) fn fresh(&self, key: &Key) -> Option<Arc<Sheet>> {
        locked(&self.shelf).fresh(key, Instant::now())
    }

    pub(crate) async fn read<F>(
        &self,
        key: Key,
        load: impl FnOnce(Instant) -> F + Send + 'static,
    ) -> Loaded
    where
        F: Future<Output = Result<Sheet, Refusal>> + Send + 'static,
    {
        let load = move |until: Instant| {
            let read = load(until);
            async move { read.await.map_err(Unread::from) }
        };
        let gathered = self.gather(key, load).await;
        gathered.map_err(|unread| unread.refusal)
    }

    pub(crate) async fn gather<F>(
        &self,
        key: Key,
        load: impl FnOnce(Instant) -> F + Send + 'static,
    ) -> Gathered
    where
        F: Future<Output = Result<Sheet, Unread>> + Send + 'static,
    {
        let joined = locked(&self.shelf).join(&key, Instant::now());
        let mut told = match joined {
            Joined::Ready(sheet) => return Ok(sheet),
            Joined::Waiting(told) => told,
            Joined::First {
                ticket,
                tell,
                told,
                lane,
            } => {
                let turn = Turn {
                    shelf: Arc::clone(&self.shelf),
                    key,
                    ticket,
                };
                self.start(turn, tell, lane, load);
                told
            }
        };
        let loaded = told
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|told| told.clone());
        loaded.unwrap_or_else(|| Err(unanswered().into()))
    }

    fn start<F>(
        &self,
        turn: Turn,
        tell: Tell,
        lane: Arc<Semaphore>,
        load: impl FnOnce(Instant) -> F + Send + 'static,
    ) where
        F: Future<Output = Result<Sheet, Unread>> + Send + 'static,
    {
        let mut tasks = locked(&self.tasks);
        let Some(tasks) = tasks.as_mut() else {
            return;
        };
        while let Some(ended) = tasks.try_join_next() {
            if let Err(error) = ended {
                tracing::error!(error = %error, "a section of a cluster was not read to its end");
            }
        }
        let slots = Arc::clone(&self.slots);
        let limit = self.limit;
        let latest = Instant::now() + limit;
        tasks.spawn(async move {
            let seat = timeout_at(latest, async {
                let lane = lane.acquire_owned().await.ok()?;
                let slot = slots.acquire_owned().await.ok()?;
                Some((lane, slot))
            })
            .await;
            let loaded = match seat {
                Ok(Some(_seat)) => {
                    if !turn.is_awaited(&tell) {
                        return;
                    }
                    let started = Instant::now();
                    let until = started + limit;
                    let read = timeout_at(until, load(until - limit / MARGIN)).await;
                    let loaded = read
                        .unwrap_or_else(|_| Err(unanswered().into()))
                        .map(Arc::new);
                    if let Ok(sheet) = &loaded {
                        let now = Instant::now();
                        locked(&turn.shelf).keep(&turn.key, turn.ticket, sheet, now - started, now);
                    }
                    loaded
                }
                Ok(None) => return,
                Err(_) => Err(unanswered().into()),
            };
            drop(turn);
            tell.send_replace(Some(loaded));
        });
    }

    pub fn forget(&self, cluster: &str, kind: &str) {
        locked(&self.shelf).forget(cluster, kind);
    }

    pub(crate) fn sweep(&self) {
        locked(&self.shelf).sweep(Instant::now());
    }

    pub(crate) async fn stop(&self) {
        let taken = locked(&self.tasks).take();
        if let Some(mut tasks) = taken {
            tasks.shutdown().await;
        }
    }
}

fn locked<T>(held: &Mutex<T>) -> MutexGuard<'_, T> {
    held.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn unanswered() -> Refusal {
    Refusal::Silent(probe::reason(&Error::Timeout { sent: true }))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use keel::sdk::futures::future::{join_all, pending};
    use keel::sdk::tokio;
    use keel::sdk::tokio::sync::Notify;
    use keel::sdk::tokio::time::{sleep, timeout};
    use keel_kube_client::catalog;

    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn key(cluster: &str, kinds: &'static [&'static str]) -> Key {
        let row = cluster::Model {
            id: cluster.to_owned(),
            ..cluster::sample("view")
        };
        let all = Scope::All;
        let reads = kinds.iter().map(|kind| (*kind, &all));
        Key::new(&row, "kube.config_map.list", reads)
    }

    fn line(name: &str) -> Line {
        Line {
            pause_unread: false,
            kind: catalog::by_id("config_map").expect("a kind"),
            uid: String::new(),
            name: name.to_owned(),
            object: None,
            namespace: None,
            created_at: None,
            cells: Vec::new(),
        }
    }

    fn sheet(name: &str) -> Sheet {
        Sheet::new(vec![line(name)], false, Vec::new())
    }

    fn heavy(bytes: usize) -> Arc<Sheet> {
        Arc::new(sheet(&"x".repeat(bytes)))
    }

    fn started(shelf: &mut Shelf, key: &Key, now: Instant) -> u64 {
        match shelf.join(key, now) {
            Joined::First { ticket, .. } => ticket,
            Joined::Ready(_) | Joined::Waiting(_) => panic!("the load has to be the first one"),
        }
    }

    #[test]
    fn a_change_of_the_connection_or_of_the_rights_takes_another_key() {
        let row = cluster::sample("view");
        let shop = BTreeSet::from([Namespace::parse("shop").expect("a namespace")]);
        let (named, except) = (Scope::Named(shop.clone()), Scope::Except(shop));
        let of = |row: &cluster::Model, scope: &Scope| {
            Key::new(row, "s", [("config_map", scope)].into_iter())
        };
        let own = of(&row, &Scope::All);
        assert!(own == of(&row.clone(), &Scope::All));
        assert!(own != of(&row, &named));
        assert!(own != of(&row, &except));
        assert!(of(&row, &named) != of(&row, &except));
        assert!(own != Key::new(&row, "s", [("ingress", &Scope::All)].into_iter()));
        let changes: [fn(&mut cluster::Model); 9] = [
            |row| row.id = "2".to_owned(),
            |row| row.server = "https://10.0.0.8:6443".to_owned(),
            |row| row.authority = "PEM".to_owned(),
            |row| row.credential_sealed = Some("sealed".to_owned()),
            |row| row.access = "work".to_owned(),
            |row| row.namespaces = Some(json!(["shop"])),
            |row| row.secrets = true,
            |row| row.terminal = true,
            |row| row.reads = Some(json!({ "mode": "except", "namespaces": ["shop"] })),
        ];
        for (place, change) in changes.into_iter().enumerate() {
            let mut changed = row.clone();
            change(&mut changed);
            assert!(own != of(&changed, &Scope::All), "{place}");
        }
    }

    #[test]
    fn a_snapshot_lives_four_times_its_load_within_the_bounds() {
        let own = key("1", &["config_map"]);
        let missed = vec![Missed {
            kind: "Ingress",
            refusal: Refusal::Outdated,
        }];
        let gone = Namespace::parse("gone").expect("a namespace");
        for (took, lives, missed, closed, pause_unread) in [
            (0, 5, Vec::new(), None, false),
            (2, 8, Vec::new(), None, false),
            (14, 30, Vec::new(), None, false),
            (14, 5, missed, None, false),
            (14, 5, Vec::new(), Some(gone), false),
            (14, 5, Vec::new(), None, true),
        ] {
            let line = Line {
                pause_unread,
                ..line("apps")
            };
            let sheet = Arc::new(Sheet::new(vec![line], false, missed).without(closed));
            let mut shelf = Shelf::default();
            let now = Instant::now();
            let ticket = started(&mut shelf, &own, now);
            shelf.keep(&own, ticket, &sheet, SECOND * took, now);
            assert!(shelf.fresh(&own, now + SECOND * (lives - 1)).is_some());
            assert!(shelf.fresh(&own, now + SECOND * lives).is_none());
            shelf.sweep(now + SECOND * lives);
            assert!(shelf.held.is_empty());
        }
    }

    #[test]
    fn the_oldest_snapshots_leave_when_the_room_is_over() {
        let mut shelf = Shelf::default();
        let now = Instant::now();
        let keys = ["1", "2", "3"].map(|cluster| key(cluster, &["config_map"]));
        for (place, own) in (0..).zip(&keys) {
            let now = now + Duration::from_millis(place);
            let ticket = started(&mut shelf, own, now);
            shelf.keep(own, ticket, &heavy(20 << 20), SECOND, now);
        }
        let held = keys
            .each_ref()
            .map(|own| shelf.fresh(own, now + SECOND).is_some());
        assert_eq!(held, [false, true, true]);
    }

    #[test]
    fn a_snapshot_that_is_too_heavy_is_cut_and_says_so() {
        let half = "x".repeat(HEAVIEST / 2);
        let light = Sheet::new(vec![line(&half)], false, Vec::new());
        assert_eq!((light.lines.len(), light.cut), (1, false));
        let heavy = Sheet::new(vec![line(&half), line(&half)], false, Vec::new());
        assert_eq!((heavy.lines.len(), heavy.cut), (1, true));
        assert_eq!(heavy.weight, light.weight);
    }

    #[test]
    fn what_was_cut_or_did_not_open_is_told_of_its_own_kind_alone() {
        let entry = |kind: &str| catalog::by_id(kind).expect("a kind");
        let of = |kind: &str, name: &str| Line {
            kind: entry(kind),
            ..line(name)
        };
        let told = |sheet: &Sheet| (sheet.lines.len(), sheet.cut, sheet.closed.len());
        let gap = Gap {
            cut: true,
            closed: Namespace::parse("shop").into_iter().collect(),
        };
        let both = vec![of("config_map", "one"), of("ingress", "two")];
        let gaps = BTreeMap::from([("ConfigMap", gap), ("Ingress", Gap::default())]);
        let sheet = Sheet::gathered(both, gaps, Vec::new());
        assert_eq!(told(&sheet), (2, true, 1));
        assert_eq!(told(&sheet.only(entry("config_map"))), (1, true, 1));
        assert_eq!(told(&sheet.only(entry("ingress"))), (1, false, 0));

        let half = "x".repeat(HEAVIEST / 2);
        let both = vec![of("config_map", &half), of("ingress", &half)];
        let heavy = Sheet::gathered(both, BTreeMap::new(), Vec::new());
        assert_eq!(told(&heavy), (1, true, 0));
        assert_eq!(told(&heavy.only(entry("config_map"))), (1, false, 0));
        assert_eq!(told(&heavy.only(entry("ingress"))), (0, true, 0));
    }

    #[test]
    fn an_own_action_drops_the_snapshots_of_the_kind_and_the_loads_begun_before_it() {
        let mut shelf = Shelf::default();
        let now = Instant::now();
        let (done, running) = (key("1", &["config_map"]), key("1", &["pod", "config_map"]));
        let (other, elsewhere) = (key("1", &["ingress"]), key("2", &["config_map"]));
        for own in [&done, &other, &elsewhere] {
            let ticket = started(&mut shelf, own, now);
            shelf.keep(own, ticket, &heavy(1), SECOND, now);
        }
        let late = started(&mut shelf, &running, now);

        shelf.forget("1", "config_map");

        assert!(shelf.fresh(&done, now).is_none());
        assert!(shelf.fresh(&other, now).is_some());
        assert!(shelf.fresh(&elsewhere, now).is_some());
        let next = started(&mut shelf, &running, now);
        shelf.keep(&running, late, &heavy(1), SECOND, now);
        assert!(shelf.fresh(&running, now).is_none());
        shelf.keep(&running, next, &heavy(1), SECOND, now);
        assert!(shelf.fresh(&running, now).is_some());
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn ten_viewers_share_one_load_and_the_first_may_leave() {
        let sheets = Sheets::default();
        let loads = Arc::new(AtomicUsize::new(0));
        let open = Arc::new(Notify::new());
        let read = || {
            let (loads, open) = (Arc::clone(&loads), Arc::clone(&open));
            sheets.read(key("1", &["config_map"]), move |_| async move {
                loads.fetch_add(1, Ordering::Relaxed);
                open.notified().await;
                Ok(sheet("settings"))
            })
        };
        assert!(timeout(SECOND / 20, read()).await.is_err());
        let (found, ()) = tokio::join!(join_all((0..10).map(|_| read())), async {
            sleep(SECOND / 20).await;
            open.notify_one();
        });
        assert_eq!(found.len(), 10);
        assert!(found.iter().all(Result::is_ok));
        assert_eq!(loads.load(Ordering::Relaxed), 1);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_refusal_is_told_to_everyone_who_waits_and_is_not_kept() {
        let sheets = Sheets::default();
        let refused = || {
            sheets.read(key("1", &["config_map"]), |_| async {
                Err(Refusal::Absent)
            })
        };
        let (one, other) = tokio::join!(refused(), refused());
        assert_eq!(one.err(), Some(Refusal::Absent));
        assert_eq!(other.err(), Some(Refusal::Absent));
        let read = sheets.read(key("1", &["config_map"]), |_| async {
            Ok(sheet("settings"))
        });
        assert!(read.await.is_ok());
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_cluster_runs_two_loads_and_the_panel_eight() {
        let sheets = Sheets::default();
        let running = Arc::new(AtomicUsize::new(0));
        let sections: [&'static [&'static str]; 3] = [&["config_map"], &["ingress"], &["pod"]];
        let mut counted = Vec::new();
        for clusters in [1, 5] {
            let all = (0..clusters).flat_map(|cluster| {
                sections.map(|kinds| {
                    let running = Arc::clone(&running);
                    sheets.read(key(&cluster.to_string(), kinds), move |_| async move {
                        running.fetch_add(1, Ordering::Relaxed);
                        pending().await
                    })
                })
            });
            assert!(timeout(SECOND / 10, join_all(all)).await.is_err());
            counted.push(running.load(Ordering::Relaxed));
        }
        assert_eq!(counted, [PER_CLUSTER, AT_ONCE]);
    }

    fn full(sheets: &Sheets, cluster: &str) -> Arc<Semaphore> {
        let lane = Arc::new(Semaphore::new(0));
        locked(&sheets.shelf)
            .lanes
            .insert(cluster.to_owned(), Arc::clone(&lane));
        lane
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_silent_cluster_and_a_turn_that_does_not_come_end_at_the_limit() {
        let sheets = Sheets {
            limit: SECOND / 10,
            ..Sheets::default()
        };
        let _lane = full(&sheets, "2");
        let both = async {
            tokio::join!(
                sheets.read(key("1", &["config_map"]), |_| pending()),
                sheets.read(key("2", &["config_map"]), |_| async { Ok(sheet("web")) }),
            )
        };
        let (silent, waiting) = timeout(SECOND * 5, both).await.expect("both answers");
        assert_eq!(silent.err(), Some(unanswered()));
        assert_eq!(waiting.err(), Some(unanswered()));
        assert!(locked(&sheets.shelf).held.is_empty());
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_load_has_its_whole_time_after_the_wait_for_its_turn() {
        let sheets = Sheets {
            limit: SECOND * 2,
            ..Sheets::default()
        };
        let lane = full(&sheets, "1");
        let left = Arc::new(Mutex::new(Duration::ZERO));
        let told = Arc::clone(&left);
        let read = sheets.read(key("1", &["config_map"]), move |until| async move {
            *locked(&told) = until - Instant::now();
            Ok(sheet("web"))
        });
        let (read, ()) = tokio::join!(read, async {
            sleep(SECOND).await;
            lane.add_permits(1);
        });
        assert!(read.is_ok());
        assert!(*locked(&left) > SECOND * 3 / 2, "{left:?}");
        assert_eq!(sheets.slots.available_permits(), AT_ONCE);
        assert_eq!(lane.available_permits(), 1);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_load_nobody_waits_for_is_not_begun() {
        let sheets = Sheets::default();
        let lane = full(&sheets, "1");
        let loads = Arc::new(AtomicUsize::new(0));
        let read = |kinds: &'static [&'static str]| {
            let loads = Arc::clone(&loads);
            sheets.read(key("1", kinds), move |_| async move {
                loads.fetch_add(1, Ordering::Relaxed);
                Ok(sheet("web"))
            })
        };
        assert!(timeout(SECOND / 20, read(&["config_map"])).await.is_err());
        lane.add_permits(1);
        assert!(read(&["ingress"]).await.is_ok());
        assert_eq!(loads.load(Ordering::Relaxed), 1);
        assert!(read(&["config_map"]).await.is_ok());
        assert_eq!(loads.load(Ordering::Relaxed), 2);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_load_that_is_stopped_or_breaks_leaves_nobody_waiting() {
        async fn broken() -> Result<Sheet, Refusal> {
            panic!("a broken load")
        }
        let sheets = Sheets::default();
        let read = sheets.read(key("1", &["config_map"]), |_| broken());
        assert_eq!(read.await.err(), Some(unanswered()));
        let (stopped, ()) =
            tokio::join!(sheets.read(key("1", &["ingress"]), |_| pending()), async {
                sleep(SECOND / 20).await;
                sheets.stop().await;
            });
        assert_eq!(stopped.err(), Some(unanswered()));
        let late = sheets.read(key("1", &["pod"]), |_| async { Ok(sheet("web")) });
        assert_eq!(late.await.err(), Some(unanswered()));
        assert!(locked(&sheets.shelf).held.is_empty());
    }
}
