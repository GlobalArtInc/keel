use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::fs;
use std::io;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use keel_containers_engine::{ContainerAction, EngineEvent, Timeouts};
use keel_containers_rules::ports::Published;
use keel_containers_rules::spec::Restart;
use serde::{Deserialize, Serialize};

use crate::containers::{ContainerRecord, Number, Numbered, Want};
use crate::driver::{Driver, Told};
use crate::error::Error;
use crate::look::{Look, Watched};
use crate::operations::Failure;
use crate::refused::Refused;
use crate::server::{ENGINE_STOPPED, Held, Server};
use crate::store::Entry;
use crate::stored;

const FILE: &str = "watch.json";
const BOOT: &str = "proc/sys/kernel/random/boot_id";

pub(crate) const PASS: Duration = Duration::from_secs(30);
pub(crate) const AGAIN: Duration = Duration::from_secs(5);
const GAP: Duration = Duration::from_secs(1);
const RISING: Duration = Duration::from_secs(2 * 60);
const PAUSES: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    PASS,
];
const REMEMBERED: Duration = Duration::from_secs(10 * 60);
pub(crate) const MANY_FALLS: usize = 5;
const LISTENING: Timeouts = Timeouts::new(Duration::from_secs(10), Duration::from_secs(10 * 60));

#[derive(Clone, Copy, Debug)]
pub struct Moment {
    pub wall: SystemTime,
    pub passed: Duration,
}

pub type Clock = Arc<dyn Fn() -> Moment + Send + Sync>;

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
    rebooted: Option<String>,
    told: Arc<Told>,
    lives: BTreeMap<Number, Life>,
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
        self.after = now + pause_after(self.falls.len());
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
        let rebooted = (boot.is_empty() || watch.boot != boot).then_some(boot);
        if rebooted.is_some() {
            watch = Watch {
                boot: String::new(),
                waiting: server.wanted_running()?,
                problems: Vec::new(),
            };
        }
        let mut keeper = Self {
            server,
            clock,
            watch,
            saved: None,
            rebooted,
            told: Arc::default(),
            lives: BTreeMap::new(),
            rules_set: now.passed,
            rules_failure,
        };
        if let Some(failure) = keeper.recover() {
            keeper.watch.problems.push(of_the_server(failure));
        }
        keeper.save();
        Ok(keeper)
    }

    pub fn driver(&self) -> Driver {
        let (server, clock) = (Arc::clone(&self.server), Arc::clone(&self.clock));
        Driver::new(server, clock, Arc::clone(&self.told))
    }

    pub fn run(mut self) -> Refused {
        let (wake, woken) = mpsc::sync_channel(1);
        let server = Arc::clone(&self.server);
        let mut driver = self.driver();
        let ears = beside("engine-events", move || listen(&server, &wake));
        let hands = beside("engine-changes", move || {
            loop {
                thread::sleep(driver.round().max(GAP));
            }
        });
        let hands = match ears.and(hands) {
            Ok(hands) => hands,
            Err(error) => return lost(&error.to_string()),
        };
        loop {
            if hands.is_finished() {
                return lost("the changes are no longer carried on");
            }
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
        let unrecovered = self.recover();
        let mut next = self.put_rules_back();
        let raised = match self.server.engine_is_on() {
            Ok(()) => self.raise_the_fallen(),
            Err(refused) => {
                self.lives.values_mut().for_each(|life| life.is_up = false);
                Err(refused)
            }
        };
        let refused = match raised {
            Ok(soon) => {
                next = next.min(soon);
                None
            }
            Err(refused) => {
                if is_rising(&refused, self.passed()) {
                    tracing::info!(%refused, "no container is started yet, the engine is still coming up");
                } else {
                    tracing::warn!(%refused, "no container is started");
                }
                (!refused.is_passing()).then(|| refused.failure())
            }
        };
        let rules_failure = self.rules_failure.clone();
        let moved = self.server.site_users_moved();
        let moved = moved.map(|refused| refused.failure());
        let failures = unrecovered.into_iter().chain(rules_failure);
        let failures = failures.chain(refused).chain(moved);
        self.watch.problems = failures.map(of_the_server).collect();
        self.watch.problems.extend(self.told.stuck());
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

    fn recover(&mut self) -> Option<Failure> {
        let boot = self.rebooted.clone();
        if let Some(boot) = boot {
            if let Err(refused) = self.server.recover((self.clock)().wall) {
                tracing::error!(%refused, "the operations cut by the reboot are not closed");
                return Some(refused.failure());
            }
            self.watch.boot = boot;
            self.rebooted = None;
        }
        self.told.may_drive();
        None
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

    fn raise_the_fallen(&mut self) -> Result<Duration, Refused> {
        let mut look = self.whole_look()?;
        let closed = self
            .server
            .close_left_restarts(&look, (self.clock)().wall)?;
        self.watch.waiting.extend(closed);
        if self.has_leftovers(&look)? {
            self.server.settle()?;
            look = self.whole_look()?;
        }
        let engine = look.client.kind();
        let is_closed = self.server.engine_is_closed(&look);
        let (due, ended, mut next) = self.due(&look);
        let mut kept = Some(look);
        for number in ended {
            self.lay_down(&mut kept, number);
        }
        is_closed?;
        if due.is_empty() {
            return Ok(next);
        }
        match self.server.is_going_down(engine) {
            Ok(false) => {}
            Ok(true) => return Ok(next),
            Err(refused) => {
                tracing::warn!(%refused, "it is not known whether the server is going down");
            }
        }
        for number in due {
            let (pause, is_over) = self.raise(&mut kept, number);
            next = next.min(pause);
            if is_over {
                break;
            }
        }
        Ok(next)
    }

    fn whole_look(&self) -> Result<Look, Refused> {
        let mut look = self.server.look()?;
        match look.broken.pop() {
            Some(broken) => Err(Error::from(broken).into()),
            None => Ok(look),
        }
    }

    fn has_leftovers(&self, look: &Look) -> Result<bool, Refused> {
        let operations = self.server.store.operations();
        for entry in &look.records {
            if let Some(pending) = &entry.container.pending
                && operations
                    .get(&pending.operation)?
                    .is_none_or(|operation| operation.outcome.is_some())
            {
                return Ok(true);
            }
        }
        Ok(false)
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

    fn raise(&mut self, kept: &mut Option<Look>, number: Number) -> (Duration, bool) {
        let raised = self.server.raise(kept, number);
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
            Err(refused) if refused.is_passing() && self.server.is_out_of_reach(&refused) => {
                tracing::warn!(container = %number, %refused, "every container waits");
                (AGAIN, true)
            }
            Err(refused) => {
                tracing::error!(container = %number, %refused, "a container is not started");
                life.fell(now, refused.failure());
                (life.after.saturating_sub(now), false)
            }
        }
    }

    fn lay_down(&mut self, kept: &mut Option<Look>, number: Number) {
        match self.server.lay_down(kept, number) {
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
        Arc::new(move || Self {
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
                        every.extend(&made.published);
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

    fn hold_one(&self, kept: &mut Option<Look>, number: Number) -> Result<Held<'_>, Refused> {
        let guard = self.lock()?;
        let records = self.store.containers().whole()?;
        let Some(mut look) = kept.take().filter(|look| look.records == records) else {
            return self.held(guard);
        };
        let entry = records.iter().find(|entry| entry.number == number);
        if let Some(bound) = entry.and_then(|entry| entry.container.current.bound.as_ref()) {
            self.look_again(&mut look, bound.id.as_str())?;
        }
        Ok(Held { guard, look })
    }

    fn lay_down(&self, kept: &mut Option<Look>, number: Number) -> Result<(), Refused> {
        let Held { guard, mut look } = self.hold_one(kept, number)?;
        let is_down = |container: &ContainerRecord| {
            container.want == Want::Running
                && container.pending.is_none()
                && current_of(&look, container).is_some_and(|found| !found.is_running())
        };
        let place = look
            .records
            .iter()
            .position(|entry| entry.number == number && is_down(&entry.container));
        if let Some(entry) = place.and_then(|place| look.records.get_mut(place)) {
            entry.container.want = Want::Stopped;
            let containers = self.store.containers();
            containers.save(&guard, number, &entry.container)?;
        }
        *kept = Some(look);
        Ok(())
    }

    fn raise(&self, kept: &mut Option<Look>, number: Number) -> Result<bool, Refused> {
        let held = self.hold_one(kept, number)?;
        let entry = held
            .look
            .records
            .iter()
            .find(|entry| entry.number == number);
        let raised = entry
            .map(|entry| &entry.container)
            .filter(|container| container.want == Want::Running && container.pending.is_none())
            .and_then(|container| current_of(&held.look, container))
            .map(|container| self.start_checked(&held, container));
        *kept = Some(held.look);
        raised.transpose().map(|started| started.is_some())
    }

    fn is_out_of_reach(&self, refused: &Refused) -> bool {
        refused.is_busy() || self.connect().is_err()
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

pub(crate) fn pause_after(failures: usize) -> Duration {
    let place = failures.clamp(1, PAUSES.len()) - 1;
    PAUSES[place]
}

pub(crate) fn is_rising(refused: &Refused, passed: Duration) -> bool {
    passed < RISING && refused.key() == ENGINE_STOPPED
}

fn of_the_server(failure: Failure) -> Problem {
    Problem {
        container: None,
        failure,
    }
}

fn beside(name: &str, work: impl FnOnce() + Send + 'static) -> io::Result<JoinHandle<()>> {
    thread::Builder::new().name(name.to_owned()).spawn(work)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_engine_is_no_alarm_only_in_the_first_two_minutes() {
        let stopped = Refused::new(ENGINE_STOPPED);
        assert!(is_rising(&stopped, Duration::ZERO));
        assert!(is_rising(&stopped, RISING - Duration::from_secs(1)));
        assert!(!is_rising(&stopped, RISING));
        let absent = Refused::new("containers.failed.no_engine");
        assert!(!is_rising(&absent, Duration::ZERO));
    }
}
