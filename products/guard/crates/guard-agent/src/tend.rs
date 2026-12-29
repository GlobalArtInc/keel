use std::collections::BTreeSet;
use std::num::NonZeroU16;
use std::time::{SystemTime, UNIX_EPOCH};

use keel_guard_rules::foreign::Conflict;
use keel_guard_rules::rules::Version;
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
}

#[derive(Debug, Default)]
pub struct Tended {
    pub is_on: bool,
    pub is_trial: bool,
    pub was_restored: bool,
    pub rolled_back: Option<Why>,
    pub added: Added,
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
        let added = missing(&version, &facts);
        if added == Added::default() {
            return;
        }
        let grown = grown(&version, &added).and_then(|grown| {
            let id = fresh_id(store)?;
            self.apply(store, Some(&current), &id, &grown)
        });
        if tended.note(grown).is_some() {
            tended.added = added;
            tidy(store);
        }
    }
}

fn missing(version: &Version, facts: &Facts) -> Added {
    let server = version.server();
    let new = |found: &BTreeSet<NonZeroU16>, known| found.difference(known).copied().collect();
    Added {
        ssh: new(&facts.ssh.ports, &server.ssh),
        panel: new(&facts.panel, &server.panel),
        nodes: new(&facts.nodes, &server.nodes),
        uplinks: &facts.bridges.uplinks - version.uplinks(),
    }
}

fn grown(version: &Version, added: &Added) -> Result<Version, Refused> {
    let mut server = version.server().clone();
    server.ssh.extend(&added.ssh);
    server.panel.extend(&added.panel);
    server.nodes.extend(&added.nodes);
    Ok(Version::new(
        version.rules().clone(),
        server,
        version.always_from().clone(),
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
