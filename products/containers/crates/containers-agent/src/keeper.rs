use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::fs;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use keel_containers_engine::{ContainerAction, EngineEvent, Timeouts};
use keel_containers_rules::names::{Name, OperationId};
use keel_containers_rules::ports::Published;
use keel_containers_rules::spec::Restart;
use serde::{Deserialize, Serialize};

use crate::containers::{ContainerRecord, Number, Numbered, Want};
use crate::error::Error;
use crate::look::{Look, Watched};
use crate::operations::Failure;
use crate::refused::Refused;
use crate::server::Server;
use crate::steps::{Progress, is_driven};
use crate::store::Entry;
use crate::stored;

const FILE: &str = "watch.json";
const BOOT: &str = "proc/sys/kernel/random/boot_id";

const PASS: Duration = Duration::from_secs(30);
const AGAIN: Duration = Duration::from_secs(5);
const GAP: Duration = Duration::from_secs(1);
const PAUSES: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    PASS,
];
const REMEMBERED: Duration = Duration::from_secs(10 * 60);
const MANY_FALLS: usize = 5;
const ABANDONED: Duration = Duration::from_secs(60);
const STEPS_AT_ONCE: usize = 20;
const LISTENING: Timeouts = Timeouts::new(Duration::from_secs(10), Duration::from_secs(10 * 60));

#[derive(Clone, Copy, Debug)]
pub struct Moment {
    pub wall: SystemTime,
    pub passed: Duration,
}

pub type Clock = Box<dyn Fn() -> Moment + Send>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Problem {
    pub container: Option<Number>,
    pub failure: Failure,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Watch {
    boot: String,
    waiting: BTreeSet<Number>,
    problems: Vec<Problem>,
}

#[derive(Default)]
struct Life {
    is_up: bool,
    falls: VecDeque<Duration>,
    after: Duration,
    why: Option<Failure>,
}

pub struct Keeper {
    server: Arc<Server>,
    clock: Clock,
    watch: Watch,
    saved: Option<Watch>,
    lives: BTreeMap<Number, Life>,
    left: BTreeSet<OperationId>,
    quiet: BTreeMap<OperationId, (Option<Name>, Duration)>,
    rules_set: Duration,
    rules_failure: Option<Failure>,
}

impl fmt::Debug for Keeper {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Keeper")
            .field("watch", &self.watch)
            .finish_non_exhaustive()
    }
}

impl Life {
    fn forget_before(&mut self, now: Duration) {
        while let Some(oldest) = self.falls.front()
            && now.saturating_sub(*oldest) >= REMEMBERED
        {
            self.falls.pop_front();
        }
    }

    fn fell(&mut self, now: Duration, why: Failure) {
        self.is_up = false;
        self.falls.push_back(now);
        self.why = Some(why);
        let place = self.falls.len().min(PAUSES.len()) - 1;
        self.after = now + PAUSES[place];
    }

    fn problem(&self) -> Option<Failure> {
        self.why.clone().filter(|_| self.falls.len() >= MANY_FALLS)
    }
}

impl Keeper {
    pub fn begin(server: Arc<Server>, clock: Clock) -> Result<Self, Refused> {
        let now = clock();
        let rules_failure = told(server.set_rules()?);
        let boot = server.boot();
        let mut watch = server.watch().unwrap_or_else(|refused| {
            tracing::error!(%refused, "what the service knew is lost");
            Watch::default()
        });
        let mut left = BTreeSet::new();
        if boot.is_empty() || watch.boot != boot {
            if let Err(refused) = server.recover(now.wall) {
                tracing::error!(%refused, "the operations cut by the reboot are not closed");
            }
            left.extend(server.unfinished_changes()?);
            watch = Watch {
                boot,
                waiting: server.wanted_running()?,
                problems: Vec::new(),
            };
        }
        let mut keeper = Self {
            server,
            clock,
            watch,
            saved: None,
            lives: BTreeMap::new(),
            left,
            quiet: BTreeMap::new(),
            rules_set: now.passed,
            rules_failure,
        };
        keeper.save();
        Ok(keeper)
    }

    pub fn run(mut self) -> Refused {
        let (wake, woken) = mpsc::sync_channel(1);
        let server = Arc::clone(&self.server);
        let ears = thread::Builder::new()
            .name("engine-events".to_owned())
            .spawn(move || listen(&server, &wake));
        if let Err(error) = ears {
            return lost(&error.to_string());
        }
        loop {
            let next = self.pass().max(GAP);
            match woken.recv_timeout(next) {
                Ok(()) => thread::sleep(GAP),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return lost("the events of the engine are no longer read");
                }
            }
        }
    }

    pub fn pass(&mut self) -> Duration {
        let mut next = self.put_rules_back();
        next = next.min(self.go_on_with_changes());
        let refused = match self.raise_the_fallen() {
            Ok(soon) => {
                next = next.min(soon);
                None
            }
            Err(refused) => {
                tracing::warn!(%refused, "no container is started");
                (!refused.is_passing()).then(|| refused.failure())
            }
        };
        self.watch.problems = self
            .rules_failure
            .iter()
            .cloned()
            .chain(refused)
            .map(|failure| Problem {
                container: None,
                failure,
            })
            .collect();
        self.watch
            .problems
            .extend(self.lives.iter().filter_map(|(number, life)| {
                Some(Problem {
                    container: Some(*number),
                    failure: life.problem()?,
                })
            }));
        self.watch.problems.dedup();
        self.save();
        next
    }

    fn put_rules_back(&mut self) -> Duration {
        let now = self.passed();
        let age = now.saturating_sub(self.rules_set);
        if age < PASS {
            return PASS - age;
        }
        self.rules_set = now;
        self.rules_failure = told(self.server.set_rules().unwrap_or_else(Some));
        PASS
    }

    fn go_on_with_changes(&mut self) -> Duration {
        let unfinished = match self.server.unfinished_changes() {
            Ok(unfinished) => unfinished,
            Err(refused) => {
                tracing::error!(%refused, "the unfinished changes are not read");
                return PASS;
            }
        };
        self.quiet.retain(|op, _| unfinished.contains(op));
        self.left.retain(|op| unfinished.contains(op));
        unfinished
            .iter()
            .map(|op| self.go_on_with(op))
            .min()
            .unwrap_or(PASS)
    }

    fn go_on_with(&mut self, op: &OperationId) -> Duration {
        let operation = match self.server.store.operations().get(op) {
            Ok(Some(operation)) => operation,
            Ok(None) => return PASS,
            Err(error) => {
                tracing::error!(%op, %error, "a change is not read");
                return PASS;
            }
        };
        if is_driven(&operation) && !self.left.contains(op) {
            let now = self.passed();
            let seen = self
                .quiet
                .entry(op.clone())
                .or_insert_with(|| (operation.step.clone(), now));
            if seen.0 != operation.step {
                *seen = (operation.step, now);
            }
            let quiet = now.saturating_sub(seen.1);
            if quiet < ABANDONED {
                return AGAIN.min(ABANDONED - quiet);
            }
        }
        for _ in 0..STEPS_AT_ONCE {
            match self.server.advance(op, (self.clock)().wall) {
                Ok(Progress::Going { .. }) => {}
                Ok(Progress::Waiting { .. }) => return AGAIN,
                Ok(Progress::Finished(outcome)) => {
                    tracing::info!(%op, ?outcome, "a change is brought to its end");
                    return PASS;
                }
                Err(refused) if refused.is_passing() => {
                    tracing::warn!(%op, %refused, "a change waits");
                    return AGAIN;
                }
                Err(refused) => {
                    tracing::error!(%op, %refused, "a change does not go on");
                    return PASS;
                }
            }
        }
        AGAIN
    }

    fn raise_the_fallen(&mut self) -> Result<Duration, Refused> {
        let mut look = self.server.look()?;
        if let Some(broken) = look.broken.pop() {
            return Err(Error::from(broken).into());
        }
        self.settle(&look)?;
        let (due, ended, mut next) = self.due(&look);
        for number in ended {
            self.lay_down(number);
        }
        if due.is_empty() {
            return Ok(next);
        }
        match self.server.system.is_going_down(look.client.kind()) {
            Ok(false) => {}
            Ok(true) => return Ok(next),
            Err(message) => {
                tracing::warn!(
                    reason = message,
                    "it is not known whether the server is going down"
                );
            }
        }
        drop(look);
        for number in due {
            let (pause, is_passing) = self.raise(number);
            next = next.min(pause);
            if is_passing {
                break;
            }
        }
        Ok(next)
    }

    fn settle(&self, look: &Look) -> Result<(), Refused> {
        let unfinished = self.server.unfinished_changes()?;
        let is_over = |entry: &Numbered| {
            let pending = entry.container.pending.as_ref();
            pending.is_some_and(|pending| !unfinished.contains(&pending.operation))
        };
        if look.records.iter().any(is_over) {
            self.server.settle()?;
        }
        Ok(())
    }

    fn due(&mut self, look: &Look) -> (Vec<Number>, Vec<Number>, Duration) {
        let now = self.passed();
        let mut next = PASS;
        let (mut due, mut ended) = (Vec::new(), Vec::new());
        let mut kept = BTreeSet::new();
        for Numbered { number, container } in &look.records {
            if container.want != Want::Running {
                continue;
            }
            if container.pending.is_some() {
                kept.insert(*number);
                self.lives.entry(*number).or_default().is_up = false;
                continue;
            }
            let Some(found) = current_of(look, container) else {
                continue;
            };
            kept.insert(*number);
            let life = self.lives.entry(*number).or_default();
            life.forget_before(now);
            let state = &found.inspect.typed.state;
            if state.running {
                life.is_up = true;
                self.watch.waiting.remove(number);
                continue;
            }
            let restart = container.current.spec.restart;
            let is_waited_for = self.watch.waiting.contains(number);
            if restart == Restart::No && is_waited_for {
                ended.push(*number);
                continue;
            }
            let has_stopped = std::mem::take(&mut life.is_up);
            if !is_waited_for && !is_brought_back(restart, state.exit_code) {
                continue;
            }
            if has_stopped {
                tracing::warn!(container = %number, code = state.exit_code, "a container has stopped by itself");
                let failure = Refused::new("containers.failed.falls").with("code", state.exit_code);
                life.fell(now, failure.failure());
            }
            match life.after.checked_sub(now) {
                Some(left) if !left.is_zero() => next = next.min(left),
                _ => due.push(*number),
            }
        }
        self.lives.retain(|number, _| kept.contains(number));
        self.watch.waiting.retain(|number| kept.contains(number));
        (due, ended, next)
    }

    fn raise(&mut self, number: Number) -> (Duration, bool) {
        let raised = self.server.raise(number);
        let now = self.passed();
        let life = self.lives.entry(number).or_default();
        match raised {
            Ok(true) => {
                tracing::info!(container = %number, "a container is started");
                life.is_up = true;
                self.watch.waiting.remove(&number);
                (PASS, false)
            }
            Ok(false) => (PASS, false),
            Err(refused) if refused.is_passing() => {
                tracing::warn!(container = %number, %refused, "a container waits");
                (AGAIN, true)
            }
            Err(refused) => {
                tracing::error!(container = %number, %refused, "a container is not started");
                life.fell(now, refused.failure());
                (life.after.saturating_sub(now), false)
            }
        }
    }

    fn lay_down(&mut self, number: Number) {
        match self.server.lay_down(number) {
            Ok(()) => {
                tracing::info!(container = %number, "a container that is never restarted stays down after the reboot");
                self.watch.waiting.remove(&number);
            }
            Err(refused) => {
                tracing::error!(container = %number, %refused, "a container is not recorded as stopped");
            }
        }
    }

    fn save(&mut self) {
        if self.saved.as_ref() == Some(&self.watch) {
            return;
        }
        match self.server.save_watch(&self.watch) {
            Ok(()) => self.saved = Some(self.watch.clone()),
            Err(refused) => tracing::error!(%refused, "what the service knows is not kept"),
        }
    }

    fn passed(&self) -> Duration {
        (self.clock)().passed
    }
}

impl Moment {
    pub fn clock() -> Clock {
        let started = Instant::now();
        Box::new(move || Self {
            wall: SystemTime::now(),
            passed: started.elapsed(),
        })
    }
}

impl Server {
    pub fn problems(&self) -> Result<Vec<Problem>, Refused> {
        Ok(self.watch()?.problems)
    }

    fn set_rules(&self) -> Result<Option<Refused>, Refused> {
        let _guard = self.lock()?;
        let (mut every, mut unread): (Vec<Published>, _) = (Vec::new(), None);
        for entry in self.store.containers().list()? {
            match entry {
                Entry::Whole(numbered) => {
                    for made in numbered.container.all_made() {
                        every.extend(self.published(&made.spec.ports));
                    }
                }
                Entry::Broken(broken) => unread = Some(Refused::from(Error::from(broken))),
            }
        }
        every.sort();
        every.dedup();
        let failed =
            |message: String| Refused::new("containers.failed.port_rules").with("message", message);
        if unread.is_some() && self.system.has_guards().map_err(failed)? {
            return Ok(unread);
        }
        self.system.guard_ports(&every).map_err(failed)?;
        Ok(unread)
    }

    fn wanted_running(&self) -> Result<BTreeSet<Number>, Refused> {
        let entries = self.store.containers().list()?;
        Ok(entries
            .into_iter()
            .filter_map(|entry| match entry {
                Entry::Whole(one) => (one.container.want == Want::Running).then_some(one.number),
                Entry::Broken(_) => None,
            })
            .collect())
    }

    fn lay_down(&self, number: Number) -> Result<(), Refused> {
        let held = self.hold()?;
        let mut records = held.look.records.iter();
        let Some(entry) = records.find(|entry| entry.number == number) else {
            return Ok(());
        };
        let is_down = |container: &ContainerRecord| {
            container.pending.is_none()
                && current_of(&held.look, container).is_some_and(|found| !found.is_running())
        };
        if entry.container.want == Want::Running && is_down(&entry.container) {
            let mut record = entry.container.clone();
            record.want = Want::Stopped;
            let containers = self.store.containers();
            containers.save(&held.guard, number, &record)?;
        }
        Ok(())
    }

    fn raise(&self, number: Number) -> Result<bool, Refused> {
        let held = self.hold()?;
        let mut records = held.look.records.iter();
        let entry = records.find(|entry| entry.number == number);
        let Some(container) = entry
            .map(|entry| &entry.container)
            .filter(|container| container.want == Want::Running && container.pending.is_none())
            .and_then(|container| current_of(&held.look, container))
        else {
            return Ok(false);
        };
        self.start_checked(&held, container)?;
        Ok(true)
    }

    fn boot(&self) -> String {
        let path = self.paths.base.join(BOOT);
        match fs::read_to_string(&path) {
            Ok(boot) => boot.trim().to_owned(),
            Err(error) => {
                tracing::error!(path = %path.display(), %error, "every start of the service is taken for a reboot");
                String::new()
            }
        }
    }

    fn watch(&self) -> Result<Watch, Refused> {
        Ok(stored::load(&self.store.root, FILE)?.unwrap_or_default())
    }

    fn save_watch(&self, watch: &Watch) -> Result<(), Refused> {
        let _guard = self.lock()?;
        Ok(stored::save(&self.store.root, FILE, watch)?)
    }
}

fn current_of<'a>(look: &'a Look, container: &ContainerRecord) -> Option<&'a Watched> {
    look.find(container.current.bound.as_ref()?.id.as_str())
}

fn is_brought_back(restart: Restart, code: i64) -> bool {
    match restart {
        Restart::Always => true,
        Restart::OnFailure => code != 0,
        Restart::No => false,
    }
}

fn told(refused: Option<Refused>) -> Option<Failure> {
    let refused = refused?;
    tracing::error!(%refused, "the rules of the ports are not whole");
    Some(refused.failure())
}

fn lost(message: &str) -> Refused {
    Refused::new("containers.failed.state").with("message", message)
}

fn listen(server: &Server, wake: &SyncSender<()>) {
    let mut said = String::new();
    loop {
        let mut is_needed = true;
        let heard = server
            .connect()
            .and_then(|engine| {
                let mut hear = |event| {
                    is_needed = !matters(&event)
                        || !matches!(wake.try_send(()), Err(TrySendError::Disconnected(())));
                    match is_needed {
                        true => ControlFlow::Continue(()),
                        false => ControlFlow::Break(()),
                    }
                };
                Ok(engine.events(LISTENING, None, &mut hear)?)
            })
            .map(|ending| format!("{ending:?}"))
            .unwrap_or_else(|refused| refused.to_string());
        if !is_needed {
            return;
        }
        if heard != said {
            tracing::info!(
                reason = heard,
                "the events of the engine are asked for again"
            );
            said = heard;
        }
        thread::sleep(GAP);
    }
}

fn matters(event: &EngineEvent) -> bool {
    match event {
        EngineEvent::Opened | EngineEvent::Skipped => true,
        EngineEvent::Container(event) => event.action == ContainerAction::Die,
    }
}
