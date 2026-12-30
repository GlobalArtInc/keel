use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};

use crate::PRODUCT;
use crate::book::{Book, Entry};
use crate::crontabs::Crontabs;
use crate::duty::{Memory, Tended};
use crate::limits::Limits;
use crate::results::{Results, Taken};
use crate::runs::{Claim, Going, Named, cancel, forget, jobs_of};
use crate::store::{Kept, Store, is_name};
use crate::systemd::Systemd;
use crate::tasks::{List, Task};

const PUT: &str = "hosting.schedule.put";
const LOOK: &str = "hosting.schedule.look";
const RUN: &str = "hosting.schedule.run";
const STOP: &str = "hosting.schedule.stop";
const TAKE: &str = "hosting.schedule.take";
pub(crate) const START: &str = "hosting.schedule.start";
pub(crate) const SETTLE: &str = "hosting.schedule.settle";
pub(crate) const CLASS: &str = "schedule";
pub(crate) const ERROR_ARGS: &str = "host.error.args";
pub(crate) const ERROR_BUSY: &str = "host.error.busy";
pub(crate) const ERROR_CONFLICT: &str = "host.error.conflict";
pub(crate) const ERROR_IO: &str = "host.error.io";
pub(crate) const ERROR_NOT_FOUND: &str = "host.error.not_found";
pub(crate) const ERROR_POLICY: &str = "host.error.policy";
pub(crate) const ERROR_RUNNING: &str = "hosting.schedule.error.running";
pub(crate) const ERROR_UNAVAILABLE: &str = "host.error.unavailable";
const PAGE_ACCOUNTS: usize = 200;
const PAGE_TASKS: usize = 10_000;
const PROBLEMS_MAX: usize = 20;
const RESULTS: &str = "results";
const SLICE_ENDS_WITHIN: Duration = Duration::from_secs(12);

#[derive(Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Wanted {
    account: String,
    over: Option<String>,
    #[serde(default)]
    replace: bool,
    closed: bool,
    tasks: Vec<Task>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Put {
    fingerprint: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
struct Asked {
    #[serde(default)]
    after: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
struct Known {
    series: Option<Id>,
    after: u64,
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Page {
    accounts: Vec<Seen>,
    next: Option<String>,
    crontabs_unknown: Option<String>,
    round: Option<SeenRound>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct SeenRound {
    seconds_ago: u64,
    going: usize,
    waiting: usize,
    at_once: usize,
    problems: Vec<String>,
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Seen {
    account: String,
    uid: Option<u32>,
    fingerprint: Option<String>,
    closed: bool,
    tasks: Vec<SeenTask>,
    list_unknown: Option<String>,
    runs_unknown: Option<String>,
    crontab: Option<usize>,
    crontab_unknown: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct SeenTask {
    id: Id,
    fingerprint: String,
    next: Option<DateTime<Utc>>,
    next_unknown: Option<String>,
    run: Option<SeenRun>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct SeenRun {
    id: Id,
    state: Phase,
    planned_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    manual: bool,
    overlapped: u32,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
enum Phase {
    Waiting,
    Going,
    Ending,
}

pub(crate) struct Shared {
    clock: Box<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    accounts: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
    results: Arc<Mutex<()>>,
    pub(crate) is_prepared: Mutex<bool>,
    pub(crate) memory: Mutex<Memory>,
    pub(crate) tended: Mutex<Option<Tended>>,
}

pub(crate) struct Alone(Arc<Mutex<()>>);

#[derive(Clone)]
pub(crate) struct Server {
    pub(crate) base: PathBuf,
    pub(crate) shared: Arc<Shared>,
}

impl Alone {
    pub(crate) fn held(&self) -> MutexGuard<'_, ()> {
        held(&self.0)
    }
}

impl Server {
    pub(crate) fn new() -> Self {
        Self::at("/", Utc::now)
    }

    fn at(
        base: impl Into<PathBuf>,
        clock: impl Fn() -> DateTime<Utc> + Send + Sync + 'static,
    ) -> Self {
        Self {
            base: base.into(),
            shared: Arc::new(Shared {
                clock: Box::new(clock),
                accounts: Mutex::default(),
                results: Arc::default(),
                is_prepared: Mutex::default(),
                memory: Mutex::default(),
                tended: Mutex::default(),
            }),
        }
    }

    pub(crate) fn on(&self, scope: &dyn AgentScope) -> Self {
        self.under(scope.system_root())
    }

    fn under(&self, base: &Path) -> Self {
        Self {
            base: base.to_owned(),
            shared: self.shared.clone(),
        }
    }

    pub(crate) fn now(&self) -> DateTime<Utc> {
        (self.shared.clock)()
    }

    pub(crate) fn store(&self) -> Store {
        Store::at(&self.base)
    }

    pub(crate) fn results(&self) -> Results {
        Results::at(&self.base, self.shared.results.clone())
    }

    pub(crate) fn systemd(&self) -> Systemd {
        Systemd::at(&self.base)
    }

    pub(crate) fn alone(&self, account: &str) -> Result<Alone, AgentOpError> {
        if !is_name(account) {
            return Err(AgentOpError::new(
                ERROR_IO,
                "a schedule is kept by the name of an account, and this is none",
            ));
        }
        let mut accounts = held(&self.shared.accounts);
        let alone = accounts.entry(account.to_owned()).or_default();
        Ok(Alone(alone.clone()))
    }

    pub(crate) fn ops(&self) -> Vec<AgentOp> {
        let task = |named: &Named| named.task.to_string();
        let ops = [
            AgentOp::new(PUT, self.handler(|on, scope, args| on.put(scope, args))),
            AgentOp::read(LOOK, self.handler(|on, scope, args| on.look(scope, &args))),
            AgentOp::on_object(
                RUN,
                task,
                self.handler(|on, scope, args| on.run(scope, &args)),
            ),
            AgentOp::on_object(
                STOP,
                |going: &Going| going.task.to_string(),
                self.handler(|on, scope, args| on.stop(scope, &args)),
            ),
            AgentOp::on_object(
                START,
                |claim: &Claim| claim.task.to_string(),
                self.handler(|on, scope, args| on.start(scope, &args)),
            ),
            AgentOp::on_object(
                SETTLE,
                task,
                self.handler(|on, scope, args| on.settle(scope, &args)),
            ),
            AgentOp::on_object(
                TAKE,
                |_: &Known| RESULTS.to_owned(),
                self.handler(|on, _, args| on.take(&args)),
            ),
        ];
        ops.map(|op| op.policy(CLASS)).into()
    }

    fn handler<A, R, F>(
        &self,
        act: F,
    ) -> impl Fn(&dyn AgentScope, A) -> Result<R, AgentOpError> + Send + Sync + 'static + use<A, R, F>
    where
        A: 'static,
        R: 'static,
        F: Fn(&Self, &dyn AgentScope, A) -> Result<R, AgentOpError> + Send + Sync + 'static,
    {
        let server = self.clone();
        move |scope, args| act(&server.on(scope), scope, args)
    }

    pub(crate) fn leaving(&self) -> AgentLeaving {
        let (left, bare) = (self.clone(), self.clone());
        AgentLeaving::new(PRODUCT, move |scope, account| {
            left.on(scope).leave(Some(scope), account)
        })
        .policy(CLASS)
        .without_section(move |account| bare.leave(None, account))
    }

    fn leave(
        &self,
        scope: Option<&dyn AgentScope>,
        account: &AgentAccount,
    ) -> Result<(), AgentOpError> {
        let name = account.name();
        let alone = self.alone(name)?;
        let _alone = alone.held();
        let store = self.store();
        store.forget_list(name)?;
        let jobs = store.book(name).map_or_else(
            |error| {
                tracing::warn!(account = name, detail = error.detail(), "the runs of an account that leaves are not known, its slice is stopped all the same");
                Vec::new()
            },
            |book| jobs_of(&book),
        );
        if let Some(scope) = scope {
            jobs.iter().for_each(|job| cancel(scope, job));
        }
        if let Some(uid) = account.uid() {
            let systemd = self.systemd();
            systemd.kill_the_slice(uid)?;
            systemd.end_the_slice(uid, SLICE_ENDS_WITHIN)?;
        }
        if let Some(scope) = scope {
            jobs.iter().try_for_each(|job| forget(scope, job))?;
        }
        store.forget_book(name)?;
        self.results().forget(name)
    }

    fn put(&self, scope: &dyn AgentScope, args: Wanted) -> Result<Put, AgentOpError> {
        let refused = |why: String| AgentOpError::new(ERROR_ARGS, why);
        let limits = Limits::of(scope.policy())?;
        let alone = self.alone(&args.account)?;
        let _alone = alone.held();
        let account = scope.account(&args.account)?;
        let name = account.name();
        let (Some(uid), Some(home)) = (account.uid(), account.home()) else {
            return Err(AgentOpError::new(
                ERROR_NOT_FOUND,
                format!("the account {name} has no uid or no home"),
            ));
        };
        let list = List::of(args.closed, args.tasks).map_err(refused)?;
        let (store, now) = (self.store(), self.now());
        let (current, is_broken) = match store.read(name) {
            Ok(kept) => (kept.map(|kept| kept.list), false),
            Err(_) if args.replace => (None, true),
            Err(error) => return Err(error),
        };
        if current.as_ref().map(List::fingerprint) != args.over {
            let what = match current {
                Some(_) => "the list there is another one",
                None => "there is no list",
            };
            return Err(AgentOpError::new(
                ERROR_CONFLICT,
                format!("the schedule of {name} is not the one to be replaced: {what}"),
            ));
        }
        list.admitted(current.as_ref(), &limits, now)
            .map_err(refused)?;
        let is_ending = list.is_closed() || list.tasks().is_empty();
        let book = match store.book(name) {
            Err(error) if !args.replace && !is_ending => return Err(error),
            Err(_) if args.replace => {
                self.systemd().end_the_slice(uid, SLICE_ENDS_WITHIN)?;
                store.forget_book(name)?;
                Ok(Book::default())
            }
            book => book,
        };
        if is_broken {
            store.set_aside(name)?;
        }
        let kept = Kept {
            uid,
            home: home.to_owned(),
            list,
        };
        let (list, fingerprint) = if kept.list.tasks().is_empty() {
            store.remove(name)?;
            (None, None)
        } else {
            store.write(name, &kept)?;
            (Some(&kept.list), Some(kept.list.fingerprint()))
        };
        let followed = book.and_then(|book| self.follow(scope, name, book, list, now));
        if is_ending {
            self.systemd().begin_to_end_the_slice(uid)?;
        }
        followed.map(|()| Put { fingerprint })
    }

    fn follow(
        &self,
        scope: &dyn AgentScope,
        name: &str,
        mut book: Book,
        list: Option<&List>,
        now: DateTime<Utc>,
    ) -> Result<(), AgentOpError> {
        let before = book.clone();
        let dropped = book.follow(list, now);
        if book != before {
            self.store().keep(name, &book)?;
        }
        for run in book.runs().filter(|run| run.is_to_end()) {
            cancel(scope, &run.job());
        }
        self.tell_dropped(name, &dropped, now)
    }

    fn take(&self, known: &Known) -> Result<Taken, AgentOpError> {
        self.results().take(known.series, known.after)
    }

    fn look(&self, scope: &dyn AgentScope, asked: &Asked) -> Result<Page, AgentOpError> {
        Limits::of(scope.policy())?;
        let store = self.store();
        let mut names = store.names()?;
        let mut page = Page::default();
        let found = Crontabs::open(&self.base).and_then(|crontabs| {
            let named = crontabs.names()?;
            Ok((crontabs, named))
        });
        let crontabs = match found {
            Ok((crontabs, named)) => {
                names.extend(named);
                Some(crontabs)
            }
            Err(why) => {
                page.crontabs_unknown = Some(why);
                None
            }
        };
        page.round = held(&self.shared.tended).as_ref().map(SeenRound::of);
        let (now, mut looked, mut tasks, mut last) = (self.now(), 0, 0, None);
        for name in names {
            if asked.after.as_ref().is_some_and(|after| name <= *after) {
                continue;
            }
            if looked == PAGE_ACCOUNTS || tasks >= PAGE_TASKS {
                page.next = last;
                break;
            }
            looked += 1;
            let listed = match store.read(&name) {
                Ok(kept) => kept.map(|kept| Seen::of(&kept, store.book(&name), now)),
                Err(error) => Some(Seen {
                    list_unknown: Some(error.detail().to_owned()),
                    ..Seen::default()
                }),
            };
            let lines = crontabs.as_ref().map(|crontabs| crontabs.lines(&name));
            let seen = match listed {
                Some(seen) => Some(seen.counting(lines)),
                None if matches!(lines, None | Some(Ok(0))) => None,
                None => unlisted(scope, &name, lines),
            };
            if let Some(mut seen) = seen {
                tasks += seen.tasks.len();
                seen.account.clone_from(&name);
                page.accounts.push(seen);
            }
            last = Some(name);
        }
        Ok(page)
    }
}

impl Seen {
    fn of(kept: &Kept, book: Result<Book, AgentOpError>, now: DateTime<Utc>) -> Self {
        let is_closed = kept.list.is_closed();
        let (book, runs_unknown) = match book {
            Ok(book) => (book, None),
            Err(error) => (Book::default(), Some(error.detail().to_owned())),
        };
        let told = |task: &Task| {
            let entry = book.entry(task.id);
            let after = entry.map_or(now, |entry| entry.handled_at.max(now));
            let next = (task.enabled && !is_closed)
                .then(|| task.next(after))
                .transpose();
            SeenTask {
                id: task.id,
                fingerprint: task.fingerprint(),
                next_unknown: next.as_ref().err().map(ToString::to_string),
                next: next.unwrap_or_default(),
                run: entry.and_then(SeenRun::of),
            }
        };
        Self {
            uid: Some(kept.uid),
            fingerprint: Some(kept.list.fingerprint()),
            closed: is_closed,
            tasks: kept.list.tasks().iter().map(told).collect(),
            runs_unknown,
            ..Self::default()
        }
    }

    fn counting(mut self, lines: Option<Result<usize, String>>) -> Self {
        match lines {
            Some(Ok(lines)) => self.crontab = Some(lines),
            Some(Err(why)) => self.crontab_unknown = Some(why),
            None => {}
        }
        self
    }
}

impl SeenRun {
    fn of(entry: &Entry) -> Option<Self> {
        let going = entry.run.as_ref().map(|run| Self {
            id: run.id,
            state: if run.is_to_end() {
                Phase::Ending
            } else {
                Phase::Going
            },
            planned_at: run.planned_at,
            started_at: Some(run.started_at),
            manual: run.manual,
            overlapped: run.overlapped,
        });
        let waiting = entry.asked.map(|asked| Self {
            id: asked.run,
            state: Phase::Waiting,
            planned_at: asked.at,
            started_at: None,
            manual: true,
            overlapped: 0,
        });
        going.or(waiting)
    }
}

impl SeenRound {
    fn of(tended: &Tended) -> Self {
        Self {
            seconds_ago: tended.at.elapsed().as_secs(),
            going: tended.going,
            waiting: tended.waiting,
            at_once: tended.at_once,
            problems: tended.problems.iter().take(PROBLEMS_MAX).cloned().collect(),
        }
    }
}

pub(crate) fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn unlisted(
    scope: &dyn AgentScope,
    name: &str,
    lines: Option<Result<usize, String>>,
) -> Option<Seen> {
    let refused = match scope.account(name) {
        Ok(_) => return Some(Seen::default().counting(lines)),
        Err(error) if error.key() == ERROR_NOT_FOUND => return None,
        Err(error) if error.key() == ERROR_POLICY => match scope.has_account(name) {
            Ok(true) => error,
            Ok(false) => return None,
            Err(unknown) => unknown,
        },
        Err(error) => error,
    };
    let why = refused.detail().to_owned();
    Some(Seen::default().counting(Some(Err(why))))
}

#[cfg(test)]
pub(crate) mod tests;
