use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use keel::prelude::*;

use super::keys::{Opens, is_name};
use super::ops::{Host, Server, granted, held, no_group, owner};
use super::people::People;
use super::roots::Mounts;
use super::sessions::Whose;
use super::sshd::Rules;
use super::{CLASS, ERROR_NOT_FOUND, ERROR_POLICY};
use crate::PRODUCT;
use crate::rules::{CLIENTS, Class, SHELL};

const TEND: &str = "hosting.access.tend";
const PERIOD: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub(super) struct Tended {
    pub(super) at: Instant,
    pub(super) problems: BTreeSet<String>,
}

struct Round<'a, 'h> {
    agent: &'a dyn AgentSelf,
    host: &'a Host<'h>,
    class: Class,
    people: People,
    mounts: Mounts,
    problems: BTreeSet<String>,
}

impl Server {
    pub(super) fn duty(&self) -> AgentDuty {
        let server = self.clone();
        AgentDuty::every(PRODUCT, TEND, PERIOD, move |agent| server.tend(agent))
            .policy(CLASS)
            .apart()
    }

    pub(super) fn tend(&self, agent: &dyn AgentSelf) {
        let problems = self.on(agent.scope().system_root(), |host| {
            round_of(agent, host).unwrap_or_else(|error| [error.detail().to_owned()].into())
        });
        let mut tended = held(&self.shared.tended);
        let told = tended.take().map(|tended| tended.problems);
        for problem in &problems {
            if told.as_ref().is_none_or(|told| !told.contains(problem)) {
                tracing::warn!(problem, "the access over SSH is not as it should be");
            }
        }
        *tended = Some(Tended {
            at: Instant::now(),
            problems,
        });
    }
}

fn round_of(agent: &dyn AgentSelf, host: &Host<'_>) -> Result<BTreeSet<String>, AgentOpError> {
    let class = granted(agent.scope())?;
    let mut names = host.keys().names()?;
    names.extend(host.roots().names()?);
    let mut round = Round {
        agent,
        host,
        class,
        people: host.people()?,
        mounts: host.mounts()?,
        problems: BTreeSet::new(),
    };
    for name in names {
        if agent.stopping() {
            return Ok(round.problems);
        }
        if !is_name(&name) {
            let problem = format!("{name:?} in the directory of the keys is no name of an account");
            round.problems.insert(problem);
        } else if let Err(error) = round.settle(&name) {
            round.tell(&error);
        }
    }
    round.sweep_the_limits();
    round.take_in();
    Ok(round.problems)
}

impl Round<'_, '_> {
    fn tell(&mut self, error: &AgentOpError) {
        self.problems.insert(error.detail().to_owned());
    }

    fn settle(&mut self, name: &str) -> Result<(), AgentOpError> {
        let host = self.host;
        let alone = host.alone(name)?;
        let _alone = alone.held();
        let Some((mut kept, group)) = host.keys().read(name)? else {
            return host.roots().close(name);
        };
        let is_theirs = |people: &People| {
            let person = people.person(name);
            person.is_some_and(|person| person.uid == kept.uid)
        };
        if !is_theirs(&self.people) {
            self.people = host.people()?;
        }
        let is_left = !is_theirs(&self.people);
        let is_refused = kept.opens == Opens::Shell && !self.class.is_shell_allowed();
        if is_left || is_refused || kept.keys.is_empty() {
            tracing::info!(
                account = name,
                "the access of an account over SSH is taken away"
            );
            return host.close(&self.people, name, None, false);
        }
        if kept.is_ending {
            host.sessions().end(name, kept.uid, Whose::ThoseBefore)?;
            kept.is_ending = false;
            host.keys().write(name, &kept, group)?;
        }
        match kept.opens {
            Opens::Files => self.mount(name),
            Opens::Shell => self.limit(name, kept.uid),
        }
    }

    fn mount(&self, name: &str) -> Result<(), AgentOpError> {
        let (host, roots) = (self.host, self.host.roots());
        let home = self.people.person(name).map(|person| &person.home);
        if let Some(home) = home
            && roots.is_open(&self.mounts, name, home)?
        {
            return Ok(());
        }
        let person = owner(self.agent.scope(), &host.people()?, name)?;
        roots.open(name, &person.home)?;
        tracing::info!(account = name, "the home of an account is mounted for SFTP");
        Ok(())
    }

    fn limit(&self, name: &str, uid: u32) -> Result<(), AgentOpError> {
        if !self.host.slices().is_given(uid, &self.class)? {
            self.host.slices().give(uid, &self.class)?;
        }
        match self.people.is_member(SHELL, name) {
            Some(true) => Ok(()),
            _ => Err(AgentOpError::new(
                ERROR_POLICY,
                format!("{name} is to have a shell over SSH and is not in the group {SHELL}"),
            )),
        }
    }

    fn sweep_the_limits(&mut self) {
        let slices = self.host.slices();
        let uids = match slices.uids() {
            Ok(uids) => uids,
            Err(error) => return self.tell(&error),
        };
        for uid in uids {
            let owner = self.people.all().find(|person| person.uid == uid);
            let owner = owner.map(|person| person.name.clone());
            let swept = match owner {
                Some(name) => self.sweep_the_limit(&name, uid),
                None => slices.take(uid),
            };
            if let Err(error) = swept {
                self.tell(&error);
            }
        }
    }

    fn sweep_the_limit(&self, name: &str, uid: u32) -> Result<(), AgentOpError> {
        let alone = self.host.alone(name)?;
        let _alone = alone.held();
        let kept = self.host.keys().read(name)?;
        let has_shell = kept.is_some_and(|(kept, _)| kept.opens == Opens::Shell)
            || self.host.people()?.is_member(SHELL, name) == Some(true);
        match has_shell {
            true => Ok(()),
            false => self.host.slices().take(uid),
        }
    }

    fn take_in(&mut self) {
        match self.host.sshd().rules() {
            Ok(Rules::Ours) => {}
            Ok(rules) => {
                self.problems.insert(rules.problem());
                return;
            }
            Err(why) => {
                self.problems.insert(why);
                return;
            }
        }
        if self.people.is_member(CLIENTS, "").is_none() {
            return self.tell(&no_group(CLIENTS));
        }
        let is_outside = |name: &str| self.people.is_member(CLIENTS, name) != Some(true);
        let people = self.people.all().map(|person| person.name.clone());
        let outside: Vec<String> = people.filter(|name| is_outside(name)).collect();
        for name in outside {
            if self.agent.stopping() {
                return;
            }
            if let Err(error) = self.take_one_in(&name) {
                self.tell(&error);
            }
        }
    }

    fn take_one_in(&self, name: &str) -> Result<(), AgentOpError> {
        let (host, scope) = (self.host, self.agent.scope());
        if !is_name(name) {
            return Ok(());
        }
        match scope.account(name) {
            Ok(_) => {}
            Err(error) if error.key() == ERROR_NOT_FOUND => return Ok(()),
            Err(error) if error.key() == ERROR_POLICY => {
                return match scope.has_account(name)? {
                    true => Err(error),
                    false => Ok(()),
                };
            }
            Err(error) => return Err(error),
        }
        let alone = host.alone(name)?;
        let _alone = alone.held();
        let people = host.people()?;
        let person = owner(scope, &people, name)?;
        host.join(&people, &person).map(drop)
    }
}
