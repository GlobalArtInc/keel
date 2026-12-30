use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::time::{Duration, Instant};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};

use crate::PRODUCT;
use crate::book::{By, Entry};
use crate::limits::Limits;
use crate::ops::{CLASS, ERROR_BUSY, ERROR_CONFLICT, ERROR_NOT_FOUND, SETTLE, START, Server, held};
use crate::results::Ended;
use crate::runs::{Begun, Claim, Named, cancel, known};
use crate::when::{Due, Times};

const TICK: &str = "hosting.schedule.tick";
const PERIOD: Duration = Duration::from_secs(5);
const SWEEP_EVERY: Duration = Duration::from_secs(60);
const CATCH_UP: TimeDelta = TimeDelta::minutes(15);
const LAST_WORDS: TimeDelta = TimeDelta::seconds(1);
const WAIT_MAX: Duration = Duration::from_secs(600);
const AT_ONCE_OF_AN_ACCOUNT: usize = 2;
const BUSY_MAX: usize = 3;
const MISSED: &str = "missed";
const QUEUE: &str = "queue";

#[derive(Default)]
pub(crate) struct Memory {
    waits: BTreeMap<Id, Wait>,
    nexts: BTreeMap<Id, Next>,
    served: BTreeMap<String, u64>,
    turn: u64,
    swept: Option<Duration>,
    told: BTreeSet<String>,
}

#[derive(Clone, Copy)]
struct Wait {
    planned_at: DateTime<Utc>,
    since: Duration,
}

struct Next {
    by: By,
    after: DateTime<Utc>,
    at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub(crate) struct Tended {
    pub(crate) at: Instant,
    pub(crate) going: usize,
    pub(crate) waiting: usize,
    pub(crate) at_once: usize,
    pub(crate) problems: BTreeSet<String>,
}

struct Look<'a> {
    scope: &'a dyn AgentScope,
    account: &'a str,
    now: DateTime<Utc>,
    up: Duration,
    memory: &'a mut Memory,
    round: &'a mut Round,
    rows: Vec<Ended>,
}

#[derive(Default)]
struct Round {
    going: BTreeMap<String, usize>,
    ended: Vec<Named>,
    waiting: Vec<Claim>,
    problems: BTreeSet<String>,
}

impl Memory {
    fn due(
        &mut self,
        task: Id,
        by: &By,
        after: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Result<Option<Due>, String> {
        let known = self
            .nexts
            .get(&task)
            .filter(|next| next.by == *by && next.after == after);
        if known.is_some_and(|next| next.at > until) {
            return Ok(None);
        }
        let told = |unfit| format!("the task {task} has no next time: {unfit}");
        let times = Times::of(&by.schedule, &by.timezone).map_err(told)?;
        let due = times.due(after, until, CATCH_UP).map_err(told)?;
        if due.is_none() {
            let next = Next {
                by: by.clone(),
                after,
                at: times.after(after).map_err(told)?,
            };
            self.nexts.insert(task, next);
        }
        Ok(due)
    }

    fn waited(&mut self, task: Id, planned_at: DateTime<Utc>, up: Duration) -> Duration {
        let wait = self
            .waits
            .get(&task)
            .copied()
            .filter(|wait| wait.planned_at == planned_at)
            .unwrap_or(Wait {
                planned_at,
                since: up,
            });
        self.waits.insert(task, wait);
        up.saturating_sub(wait.since)
    }
}

impl Round {
    fn went(&mut self, account: &str) {
        *self.going.entry(account.to_owned()).or_default() += 1;
    }

    fn is_full(&self, account: &str) -> bool {
        self.going.get(account).copied().unwrap_or(0) >= AT_ONCE_OF_AN_ACCOUNT
    }

    fn all_going(&self) -> usize {
        self.going.values().sum()
    }

    fn tell(&mut self, error: &AgentOpError) {
        self.problems.insert(error.detail().to_owned());
    }
}

impl Look<'_> {
    fn run(&mut self, task: Id, entry: &mut Entry) {
        let Some(run) = &mut entry.run else {
            return;
        };
        self.round.went(self.account);
        let state = match known(self.scope.jobs().state(&run.job())) {
            Ok(state) => state,
            Err(error) => return self.round.tell(&error),
        };
        let is_going = state
            .as_ref()
            .is_some_and(|state| state.phase == JobPhase::Running);
        let ended_at = state.and_then(|state| state.ended_at);
        let until = if is_going {
            Some(self.now)
        } else {
            ended_at.map(|at| at.min(self.now))
        };
        if let (Some(by), Some(until)) = (&entry.by, until) {
            match self.memory.due(task, by, entry.handled_at, until) {
                Ok(Some(due)) => {
                    run.overlapped = run.overlapped.saturating_add(due.many);
                    entry.handled_at = due.last;
                }
                Ok(None) => {}
                Err(problem) => {
                    self.round.problems.insert(problem);
                }
            }
        }
        if is_going {
            if run.is_to_end() {
                cancel(self.scope, &run.job());
            }
            return;
        }
        let is_fresh =
            ended_at.is_some_and(|at| (TimeDelta::zero()..LAST_WORDS).contains(&(self.now - at)));
        if !is_fresh {
            self.round.ended.push(Named {
                account: self.account.to_owned(),
                task,
            });
        }
    }

    fn turn(&mut self, task: Id, entry: &mut Entry) {
        if let Some(asked) = entry.asked {
            if self.memory.waited(task, asked.at, self.up) < WAIT_MAX {
                return self.wait(task, asked.at);
            }
            entry.asked = None;
            let mut row = self.skipped(task, asked.at, 1, QUEUE);
            (row.run, row.manual) = (asked.run, true);
            return self.rows.push(row);
        }
        let Some(by) = &entry.by else {
            return;
        };
        let due = match self.memory.due(task, by, entry.handled_at, self.now) {
            Ok(Some(due)) => due,
            Ok(None) => return,
            Err(problem) => {
                self.round.problems.insert(problem);
                return;
            }
        };
        let waited_for = self.memory.waits.get(&task).map(|wait| wait.planned_at);
        let why = if waited_for.is_some() { QUEUE } else { MISSED };
        if waited_for != Some(due.last) && self.now - due.last > CATCH_UP {
            let row = self.skipped(task, due.last, due.many, why);
            entry.handled_at = due.last;
            return self.rows.push(row);
        }
        if let Some(before) = due.before {
            let row = self.skipped(task, before, due.many - 1, why);
            entry.handled_at = due.last - TimeDelta::seconds(1);
            self.rows.push(row);
        }
        if self.memory.waited(task, due.last, self.up) < WAIT_MAX {
            return self.wait(task, due.last);
        }
        let row = self.skipped(task, due.last, 1, QUEUE);
        entry.handled_at = due.last;
        self.rows.push(row);
    }

    fn wait(&mut self, task: Id, planned_at: DateTime<Utc>) {
        self.round.waiting.push(Claim {
            account: self.account.to_owned(),
            task,
            planned_at,
        });
    }

    fn skipped(&self, task: Id, planned_at: DateTime<Utc>, times: u32, why: &str) -> Ended {
        Ended {
            times,
            reason: Some(why.to_owned()),
            ..Ended::skipped(self.account, task, planned_at, self.now)
        }
    }
}

impl Server {
    pub(crate) fn duty(&self) -> AgentDuty {
        let server = self.clone();
        AgentDuty::every(PRODUCT, TICK, PERIOD, move |agent| {
            server.on(agent.scope()).tick(agent);
        })
        .policy(CLASS)
        .apart()
    }

    pub(crate) fn tick(&self, agent: &dyn AgentSelf) {
        let mut memory = held(&self.shared.memory);
        let mut round = Round::default();
        self.sweep(agent, &mut memory, &mut round);
        for name in self.names(&mut round) {
            if agent.stopping() {
                return;
            }
            if let Err(error) = self.look_at(agent, &name, &mut memory, &mut round) {
                round.tell(&error);
            }
        }
        let waiting: BTreeSet<Id> = round.waiting.iter().map(|claim| claim.task).collect();
        memory.waits.retain(|task, _| waiting.contains(task));
        self.settle_all(agent, &mut round);
        let at_once = match Limits::of(agent.scope().policy()) {
            Ok(limits) => limits.at_once(),
            Err(error) => {
                round.tell(&error);
                0
            }
        };
        start_some(agent, &mut memory, &mut round, at_once);
        if let Err(error) = self.results().trim() {
            round.tell(&error);
        }
        for problem in round.problems.difference(&memory.told) {
            tracing::warn!(problem, "the tasks of the accounts do not all run");
        }
        memory.told.clone_from(&round.problems);
        *held(&self.shared.tended) = Some(Tended {
            at: Instant::now(),
            going: round.all_going(),
            waiting: round.waiting.len(),
            at_once,
            problems: round.problems,
        });
    }

    fn sweep(&self, agent: &dyn AgentSelf, memory: &mut Memory, round: &mut Round) {
        let up = agent.uptime();
        let is_early = |swept: Duration| up.saturating_sub(swept) < SWEEP_EVERY;
        if memory.swept.is_some_and(is_early) {
            return;
        }
        memory.swept = Some(up);
        memory.nexts.clear();
        for name in self.names(round) {
            if agent.stopping() {
                return;
            }
            let account = match self.alone(&name) {
                Ok(account) => account,
                Err(error) => {
                    round.tell(&error);
                    continue;
                }
            };
            let _alone = account.held();
            match agent.scope().account(&name) {
                Err(error) if error.key() == ERROR_NOT_FOUND => {}
                _ => continue,
            }
            memory.served.remove(&name);
            if let Err(error) = self.without_an_account(&name) {
                round.tell(&error);
            }
        }
    }

    fn without_an_account(&self, name: &str) -> Result<(), AgentOpError> {
        let store = self.store();
        store.forget_list(name)?;
        let Err(error) = store.book(name) else {
            return Ok(());
        };
        tracing::warn!(
            account = name,
            detail = error.detail(),
            "the runs of an account that is gone are not known and are forgotten"
        );
        store.forget_book(name)
    }

    fn names(&self, round: &mut Round) -> BTreeSet<String> {
        let store = self.store();
        let mut names = BTreeSet::new();
        for found in [store.names(), store.names_of_books()] {
            match found {
                Ok(found) => names.extend(found),
                Err(error) => round.tell(&error),
            }
        }
        names
    }

    fn look_at(
        &self,
        agent: &dyn AgentSelf,
        name: &str,
        memory: &mut Memory,
        round: &mut Round,
    ) -> Result<(), AgentOpError> {
        let account = self.alone(name)?;
        let _alone = account.held();
        let (store, now) = (self.store(), self.now());
        let before = store.book(name)?;
        let mut book = before.clone();
        let list = store.read(name);
        let dropped = match &list {
            Ok(kept) => book.follow(kept.as_ref().map(|kept| &kept.list), now),
            Err(error) => {
                round.tell(error);
                Vec::new()
            }
        };
        let mut look = Look {
            scope: agent.scope(),
            account: name,
            now,
            up: agent.uptime(),
            memory,
            round,
            rows: Vec::new(),
        };
        for (task, entry) in book.entries_mut() {
            if entry.run.is_some() {
                look.run(*task, entry);
            } else if list.is_ok() {
                look.turn(*task, entry);
            }
        }
        let rows = look.rows;
        if book != before {
            store.keep(name, &book)?;
        }
        self.tell_dropped(name, &dropped, now)?;
        rows.iter().try_for_each(|row| self.results().add(row))
    }

    fn settle_all(&self, agent: &dyn AgentSelf, round: &mut Round) {
        for named in mem::take(&mut round.ended) {
            if agent.stopping() {
                return;
            }
            match agent.call(SETTLE, json!(named)) {
                Ok(_) => {
                    if let Some(going) = round.going.get_mut(&named.account) {
                        *going -= 1;
                    }
                }
                Err(error) => round.tell(&error),
            }
        }
    }
}

fn start_some(agent: &dyn AgentSelf, memory: &mut Memory, round: &mut Round, at_once: usize) {
    let (mut passed, mut busy) = (BTreeSet::new(), 0);
    let mut left = Vec::new();
    while round.all_going() < at_once && busy < BUSY_MAX && !agent.stopping() {
        let first = round
            .waiting
            .iter()
            .enumerate()
            .filter(|(_, claim)| !round.is_full(&claim.account) && !passed.contains(&claim.account))
            .min_by_key(|(_, claim)| {
                let served = memory.served.get(&claim.account).copied();
                (claim.planned_at, served.unwrap_or(0), claim.task)
            })
            .map(|(place, _)| place);
        let Some(first) = first else {
            break;
        };
        let claim = round.waiting.swap_remove(first);
        memory.turn += 1;
        memory.served.insert(claim.account.clone(), memory.turn);
        match agent.call(START, json!(claim)) {
            Ok(begun) => match Begun::deserialize(&begun) {
                Ok(Begun { run: None }) => {}
                Ok(Begun { run: Some(_) }) | Err(_) => round.went(&claim.account),
            },
            Err(error) if error.key() == ERROR_CONFLICT => {}
            Err(error) => {
                if error.key() == ERROR_BUSY {
                    busy += 1;
                } else {
                    round.tell(&error);
                }
                passed.insert(claim.account.clone());
                left.push(claim);
            }
        }
    }
    round.waiting.append(&mut left);
}

#[cfg(test)]
mod tests;
