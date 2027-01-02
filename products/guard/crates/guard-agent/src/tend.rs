use std::collections::BTreeSet;
use std::num::NonZeroU16;
use std::time::{SystemTime, UNIX_EPOCH};

use ipnet::IpNet;
use keel_guard_rules::foreign::Conflict;
use keel_guard_rules::rules::{Protocol, Published, Version};
use keel_guard_rules::table::VersionId;
use serde::Serialize;

use crate::guard::{Guard, tidy};
use crate::refused::Refused;
use crate::store::{Store, Why};
use crate::system::{Facts, System};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Added {
    pub ssh: BTreeSet<NonZeroU16>,
    pub panel: BTreeSet<NonZeroU16>,
    pub nodes: BTreeSet<NonZeroU16>,
    pub uplinks: BTreeSet<String>,
    pub published: BTreeSet<Published>,
    pub always_from: BTreeSet<IpNet>,
}

#[derive(Debug, Default)]
pub struct Tended {
    pub is_on: bool,
    pub is_trial: bool,
    pub was_restored: bool,
    pub rolled_back: Option<Why>,
    pub added: Added,
    pub removed: BTreeSet<Published>,
    pub conflicts: BTreeSet<Conflict>,
    pub problems: Vec<Refused>,
}

impl Tended {
    fn note<T>(&mut self, done: Result<T, Refused>) -> Option<T> {
        done.map_err(|problem| self.problems.push(problem)).ok()
    }
}

impl<S: System> Guard<S> {
    pub fn tend(&self) -> Tended {
        let mut tended = Tended::default();
        match self.find() {
            Ok(Some(store)) => self.tend_with(&store, &mut tended),
            Ok(None) => {
                tended.note(self.no_files());
            }
            Err(problem) => tended.problems.push(problem),
        }
        tended
    }

    fn tend_with(&self, store: &Store, tended: &mut Tended) {
        let Some(before) = tended.note(self.stand(store)) else {
            return;
        };
        tended.is_on = before.current.is_some();
        tended.is_trial = before.trial.is_some();
        if !tended.is_trial {
            if tended.note(self.settle(store)).is_some() {
                tended.was_restored = !before.is_loaded && before.dead.is_none() && tended.is_on;
                tended.rolled_back = before.dead;
            }
            tidy(store);
        }
        if !tended.is_on && !tended.is_trial {
            return;
        }
        if let Some(conflicts) = tended.note(self.conflicts()) {
            tended.conflicts = conflicts;
        }
        let Some(current) = before.current.filter(|_| !tended.is_trial) else {
            return;
        };
        let version = store.version(&current).map_err(Refused::from);
        let Some(version) = tended.note(version) else {
            return;
        };
        let Some(facts) = tended.note(self.facts()) else {
            return;
        };
        let published = facts.published();
        let added = missing(&version, &facts, &published, &self.always_from);
        let removed = gone(&version, &facts, &published);
        if added == Added::default() && removed.is_empty() {
            return;
        }
        let grown = self.proven_system().and_then(|()| {
            let grown = grown(&version, &facts, &added, published)?;
            let id = fresh_id(store)?;
            store.ask(&id)?;
            self.apply(store, Some(&current), &id, &grown)
        });
        if tended.note(grown).is_some() {
            (tended.added, tended.removed) = (added, removed);
            tidy(store);
        }
    }
}

fn missing(
    version: &Version,
    facts: &Facts,
    published: &BTreeSet<Published>,
    always_from: &BTreeSet<IpNet>,
) -> Added {
    let server = version.server();
    let new = |found: &BTreeSet<NonZeroU16>, known| found.difference(known).copied().collect();
    Added {
        ssh: new(&facts.ssh.ports, &server.ssh),
        panel: new(&facts.panel, &server.panel),
        nodes: new(&facts.nodes, &server.nodes),
        uplinks: &facts.bridges.uplinks - version.uplinks(),
        published: published - &server.published,
        always_from: always_from - version.always_from(),
    }
}

fn gone(version: &Version, facts: &Facts, published: &BTreeSet<Published>) -> BTreeSet<Published> {
    let server = version.server();
    let mut gone = &server.published - published;
    if !facts.panel.is_empty() {
        gone.extend(server.nodes.difference(&facts.nodes).copied().map(of_nodes));
    }
    gone
}

fn of_nodes(port: NonZeroU16) -> Published {
    Published {
        protocol: Protocol::Tcp,
        port,
    }
}

fn grown(
    version: &Version,
    facts: &Facts,
    added: &Added,
    published: BTreeSet<Published>,
) -> Result<Version, Refused> {
    let mut server = version.server().clone();
    server.ssh.extend(&added.ssh);
    server.panel.extend(&added.panel);
    if facts.panel.is_empty() {
        server.nodes.extend(&added.nodes);
    } else {
        server.nodes = facts.nodes.clone();
    }
    server.published = published;
    Ok(Version::new(
        version.rules().clone(),
        server,
        version.always_from() | &added.always_from,
        version.uplinks() | &added.uplinks,
    )?)
}

fn fresh_id(store: &Store) -> Result<VersionId, Refused> {
    let mut moment = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| Refused::Unknown(error.to_string()))?
        .as_nanos();
    loop {
        let id = VersionId::new(format!("t{moment}"))
            .map_err(|error| Refused::Unknown(error.to_string()))?;
        if !store.has(&id)? {
            return Ok(id);
        }
        moment += 1;
    }
}
