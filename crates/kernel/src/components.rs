use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use chrono::{DateTime, Utc};
use keel_sdk::system::Components;
use keel_sdk::{Call, Clock, ComponentDef, KeelError};
use sea_orm::{ConnectionTrait, DbErr};
use serde::{Deserialize, Serialize};

use crate::kv;
use crate::storage::lock;

pub(crate) const KEY: &str = "components";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnedOff {
    pub at: DateTime<Utc>,
    pub by: String,
}

type Record = BTreeMap<String, TurnedOff>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComponentState {
    On,
    Off,
    OffWith(String),
}

#[derive(Debug, thiserror::Error)]
pub enum ComponentsError {
    #[error("no module declares the component {id}")]
    Unknown { id: String },
    #[error("the component {id} needs {needs}, which is turned off")]
    Needs { id: String, needs: String },
    #[error("the {KEY} value of keel_kv cannot be written: {reason}")]
    Stored { reason: String },
    #[error("the database refused a query: {0}")]
    Database(#[from] DbErr),
    #[error(transparent)]
    Call(#[from] KeelError),
}

#[derive(Debug, Default)]
struct Snapshot {
    turn: u64,
    off: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub struct Switches {
    defs: Vec<ComponentDef>,
    prefixes: BTreeMap<String, String>,
    turns: AtomicU64,
    snapshot: RwLock<Arc<Snapshot>>,
}

impl Switches {
    pub(crate) fn new<'a>(defs: impl Iterator<Item = &'a ComponentDef>) -> Self {
        let mut defs: Vec<ComponentDef> = defs.cloned().collect();
        defs.sort_by(|a, b| (a.order_value(), a.id()).cmp(&(b.order_value(), b.id())));
        let prefixes = defs
            .iter()
            .flat_map(|def| {
                def.prefixes()
                    .map(|prefix| (prefix.to_owned(), def.id().to_owned()))
            })
            .collect();
        Self {
            defs,
            prefixes,
            ..Self::default()
        }
    }

    pub fn definitions(&self) -> &[ComponentDef] {
        &self.defs
    }

    pub fn definition(&self, id: &str) -> Option<&ComponentDef> {
        self.defs.iter().find(|def| def.id() == id)
    }

    pub fn covering(&self, key: &str) -> Option<&ComponentDef> {
        let mut prefix = key;
        loop {
            if let Some(id) = self.prefixes.get(prefix) {
                return self.definition(id);
            }
            prefix = prefix.rsplit_once('.')?.0;
        }
    }

    pub fn off(&self) -> BTreeSet<String> {
        self.current().off.clone()
    }

    pub(crate) fn all_on(&self) -> bool {
        self.current().off.is_empty()
    }

    pub(crate) fn turned_off(&self, key: &str) -> Option<&ComponentDef> {
        self.covering(key)
            .filter(|def| self.current().off.contains(def.id()))
    }

    pub async fn states<C: ConnectionTrait>(
        &self,
        db: &C,
    ) -> Result<BTreeMap<String, ComponentState>, ComponentsError> {
        let record = read(db).await?;
        Ok(self
            .defs
            .iter()
            .map(|def| (def.id().to_owned(), self.state(&record, def.id())))
            .collect())
    }

    pub async fn turn_off<P>(
        self: &Arc<Self>,
        call: &Call<P>,
        ids: &[String],
    ) -> Result<Vec<String>, ComponentsError> {
        let off = TurnedOff {
            at: call.require::<dyn Clock>()?.now(),
            by: call.principal().login.clone(),
        };
        self.turn(call, ids, Some(off)).await
    }

    pub async fn turn_on<P>(
        self: &Arc<Self>,
        call: &Call<P>,
        ids: &[String],
    ) -> Result<Vec<String>, ComponentsError> {
        self.turn(call, ids, None).await
    }

    async fn turn<P>(
        self: &Arc<Self>,
        call: &Call<P>,
        ids: &[String],
        off: Option<TurnedOff>,
    ) -> Result<Vec<String>, ComponentsError> {
        if let Some(id) = ids.iter().find(|id| self.definition(id).is_none()) {
            return Err(ComponentsError::Unknown { id: id.clone() });
        }
        let tx = call.tx()?;
        tx.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({})", lock::INSTANCE))
            .await?;
        let mut record = read(tx).await?;
        let turn = self.turns.fetch_add(1, Ordering::SeqCst) + 1;
        let changed = self.apply(&mut record, ids, off)?;
        if !changed.is_empty() {
            let value = serde_json::to_value(&record).map_err(|error| ComponentsError::Stored {
                reason: error.to_string(),
            })?;
            kv::set(tx, KEY, &value).await?;
        }
        let next = self.snapshot(turn, &record);
        let switches = self.clone();
        call.on_commit(move || switches.replace(next));
        Ok(changed)
    }

    pub(crate) async fn load<C: ConnectionTrait>(&self, db: &C) -> Result<(), ComponentsError> {
        if self.defs.is_empty() {
            return Ok(());
        }
        let record = read(db).await?;
        self.replace(self.snapshot(0, &record));
        Ok(())
    }

    fn apply(
        &self,
        record: &mut Record,
        ids: &[String],
        off: Option<TurnedOff>,
    ) -> Result<Vec<String>, ComponentsError> {
        let mut changed = Vec::new();
        for id in ids {
            let moved = match &off {
                Some(off) if !record.contains_key(id) => {
                    record.insert(id.clone(), off.clone());
                    true
                }
                Some(_) => false,
                None => record.remove(id).is_some(),
            };
            if moved {
                changed.push(id.clone());
            }
        }
        if off.is_none() {
            for id in ids {
                if let Some(needs) = self.missing(record, id) {
                    return Err(ComponentsError::Needs {
                        id: id.clone(),
                        needs: needs.to_owned(),
                    });
                }
            }
        }
        Ok(changed)
    }

    fn state(&self, record: &Record, id: &str) -> ComponentState {
        if record.contains_key(id) {
            return ComponentState::Off;
        }
        match self.missing(record, id) {
            Some(needs) => ComponentState::OffWith(needs.to_owned()),
            None => ComponentState::On,
        }
    }

    fn missing(&self, record: &Record, id: &str) -> Option<&str> {
        self.definition(id)?.needed().iter().find_map(|need| {
            if record.contains_key(need) {
                Some(need.as_str())
            } else {
                self.missing(record, need)
            }
        })
    }

    fn snapshot(&self, turn: u64, record: &Record) -> Snapshot {
        Snapshot {
            turn,
            off: self
                .defs
                .iter()
                .map(ComponentDef::id)
                .filter(|id| self.state(record, id) != ComponentState::On)
                .map(str::to_owned)
                .collect(),
        }
    }

    fn current(&self) -> Arc<Snapshot> {
        self.snapshot
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn replace(&self, next: Snapshot) {
        let mut current = self
            .snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if next.turn >= current.turn {
            *current = Arc::new(next);
        }
    }
}

impl Components for Switches {
    fn shown(&self, key: &str) -> bool {
        self.turned_off(key).is_none()
    }
}

async fn read<C: ConnectionTrait>(db: &C) -> Result<Record, ComponentsError> {
    let Some(value) = kv::get(db, KEY).await? else {
        return Ok(Record::new());
    };
    Ok(serde_json::from_value(value).unwrap_or_else(|error| {
        tracing::error!(
            key = KEY,
            error = %error,
            "the stored state of the components is unreadable; every component counts as turned on"
        );
        Record::new()
    }))
}

fn covers(prefix: &str, key: &str) -> bool {
    key.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

fn overlap(one: &str, other: &str) -> bool {
    covers(one, other) || covers(other, one)
}

pub(crate) fn faults(
    defs: &[&ComponentDef],
    names: &[&str],
    platform: &[&str],
) -> Vec<(String, String)> {
    let mut faults = Vec::new();
    for (index, def) in defs.iter().enumerate() {
        let mut fault = |problem: String| faults.push((def.id().to_owned(), problem));
        for earlier in &defs[..index] {
            if earlier.id() == def.id() {
                fault("is declared twice".to_owned());
                continue;
            }
            for prefix in def.prefixes() {
                for other in earlier.prefixes().filter(|other| overlap(prefix, other)) {
                    fault(format!(
                        "covers {prefix}, which overlaps {other} of the component {}",
                        earlier.id()
                    ));
                }
            }
        }
        for prefix in def.prefixes() {
            for module in platform {
                if overlap(prefix, module) || overlap(prefix, &module.replace('_', ".")) {
                    fault(format!(
                        "covers {prefix}, which belongs to the platform module {module}"
                    ));
                }
            }
        }
        if !def
            .prefixes()
            .any(|prefix| names.iter().any(|name| covers(prefix, name)))
        {
            fault("covers no registered function or view".to_owned());
        }
        for need in def.needed() {
            if !defs.iter().any(|other| other.id() == need) {
                fault(format!("needs {need}, which no module declares"));
            } else if reaches(defs, need, def.id(), &mut BTreeSet::new()) {
                fault(format!("needs itself through {need}"));
            }
        }
    }
    faults
}

fn reaches<'a>(
    defs: &[&'a ComponentDef],
    from: &'a str,
    target: &str,
    seen: &mut BTreeSet<&'a str>,
) -> bool {
    from == target
        || (seen.insert(from)
            && defs
                .iter()
                .filter(|def| def.id() == from)
                .flat_map(|def| def.needed())
                .any(|need| reaches(defs, need, target, seen)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(id: &str) -> ComponentDef {
        ComponentDef::new(id, "part.title")
    }

    fn switches(defs: &[ComponentDef]) -> Switches {
        Switches::new(defs.iter())
    }

    fn yard() -> Switches {
        switches(&[
            part("site"),
            part("ftp").needs(["site"]),
            part("quota").needs(["ftp"]),
            part("dns"),
        ])
    }

    fn turn(
        switches: &Switches,
        record: &mut Record,
        ids: &[&str],
        off: bool,
    ) -> Result<Vec<String>, ComponentsError> {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        let off = off.then(|| TurnedOff {
            at: DateTime::UNIX_EPOCH,
            by: "alice".to_owned(),
        });
        switches.apply(record, &ids, off)
    }

    #[test]
    fn a_key_belongs_to_the_component_of_its_longest_covered_prefix_by_whole_segments() {
        let covering =
            |switches: &Switches, key: &str| switches.covering(key).map(|def| def.id().to_owned());
        let listed = switches(&[
            part("dns"),
            part("hosting"),
            part("hosting.file").covers(["hosting.file-manager"]),
        ]);
        for (key, id) in [
            ("dns", Some("dns")),
            ("dns.record.list", Some("dns")),
            ("dnsx.list", None),
            ("hosting.file.list", Some("hosting.file")),
            ("hosting.file-manager", Some("hosting.file")),
            ("hosting.files", Some("hosting")),
            ("", None),
        ] {
            assert_eq!(covering(&listed, key).as_deref(), id, "{key}");
        }
        let unlisted = switches(&[part("hosting.file")]);
        assert_eq!(covering(&unlisted, "hosting.file-manager"), None);
        assert_eq!(covering(&unlisted, "hosting"), None);
    }

    #[test]
    fn a_needed_component_takes_the_others_with_it_and_gives_back_all_but_those_turned_off_by_hand()
    {
        let yard = yard();
        let mut record = Record::new();
        let shown = |record: &Record| {
            yard.replace(yard.snapshot(0, record));
            ["site.list", "ftp.list", "quota.list", "dns.list"].map(|key| yard.shown(key))
        };
        assert_eq!(shown(&record), [true; 4]);
        assert_eq!(turn(&yard, &mut record, &["site"], true).unwrap(), ["site"]);
        assert_eq!(shown(&record), [false, false, false, true]);
        assert_eq!(yard.state(&record, "site"), ComponentState::Off);
        assert_eq!(
            yard.state(&record, "quota"),
            ComponentState::OffWith("site".to_owned())
        );
        assert_eq!(yard.state(&record, "dns"), ComponentState::On);
        assert!(
            turn(&yard, &mut record, &["site"], true)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            turn(&yard, &mut record, &["quota"], true).unwrap(),
            ["quota"]
        );
        assert_eq!(
            turn(&yard, &mut record, &["site"], false).unwrap(),
            ["site"]
        );
        assert_eq!(shown(&record), [true, true, false, true]);
        assert_eq!(record.keys().collect::<Vec<_>>(), ["quota"]);
    }

    #[test]
    fn a_component_turns_on_only_with_or_after_the_one_it_needs() {
        let yard = yard();
        let mut record = Record::new();
        turn(&yard, &mut record, &["site", "ftp"], true).unwrap();
        for (id, needs) in [("ftp", "site"), ("quota", "ftp")] {
            let refused = turn(&yard, &mut record.clone(), &[id], false).unwrap_err();
            assert_eq!(
                refused.to_string(),
                format!("the component {id} needs {needs}, which is turned off")
            );
        }
        assert_eq!(
            turn(&yard, &mut record, &["ftp", "site"], false).unwrap(),
            ["ftp", "site"]
        );
        assert!(record.is_empty());
    }

    #[test]
    fn a_hook_that_runs_late_does_not_bring_back_an_older_state() {
        let yard = yard();
        let mut record = Record::new();
        turn(&yard, &mut record, &["site"], true).unwrap();
        let first = yard.snapshot(1, &record);
        turn(&yard, &mut record, &["dns"], true).unwrap();
        yard.replace(yard.snapshot(2, &record));
        yard.replace(first);
        assert!(!yard.shown("dns.list"));
        assert_eq!(
            yard.off().into_iter().collect::<Vec<_>>(),
            ["dns", "ftp", "quota", "site"]
        );
    }
}
