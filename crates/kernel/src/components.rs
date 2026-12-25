use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use keel_sdk::system::{Components, ServiceOwner};
use keel_sdk::{Call, Clock, ComponentDef, KeelError, ServiceTarget};
use sea_orm::{ConnectionTrait, DbErr};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::kv;
use crate::storage::lock;

pub(crate) const KEY: &str = "components";
const PATIENCE: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OffMode {
    Stopped,
    #[default]
    Hidden,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnedOff {
    pub at: DateTime<Utc>,
    pub by: String,
    #[serde(default)]
    pub mode: OffMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stopped: Vec<String>,
}

type Record = BTreeMap<String, TurnedOff>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComponentState {
    On,
    Off,
    Hidden,
    OffWith(String),
    HiddenWith(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Turned {
    pub changed: Vec<String>,
    pub settling: Vec<String>,
    pub services: Vec<String>,
    turn: u64,
}

enum Press {
    On,
    Off {
        at: DateTime<Utc>,
        by: String,
        hide: bool,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ComponentsError {
    #[error("no module declares the component {id}")]
    Unknown { id: String },
    #[error("the component {id} needs {needs}, which is turned off")]
    Needs { id: String, needs: String },
    #[error("the {KEY} value of keel_kv cannot be written: {reason}")]
    Stored { reason: String },
    #[error("the {KEY} value of keel_kv cannot be read: {reason}")]
    Unreadable { reason: String },
    #[error("the database refused a query: {0}")]
    Database(#[from] DbErr),
    #[error(transparent)]
    Call(#[from] KeelError),
}

#[derive(Debug, Default)]
struct Snapshot {
    turn: u64,
    off: BTreeSet<String>,
    stopped: BTreeSet<String>,
}

#[derive(Debug)]
struct Moving {
    turn: u64,
    ticket: String,
    target: ServiceTarget,
    waits: Option<Instant>,
}

pub(crate) struct Underway {
    switches: Arc<Switches>,
    ticket: String,
}

impl Drop for Underway {
    fn drop(&mut self) {
        self.switches
            .moving()
            .retain(|_, moving| moving.ticket != self.ticket);
    }
}

#[derive(Debug, Default)]
pub struct Switches {
    defs: Vec<ComponentDef>,
    prefixes: BTreeMap<String, String>,
    turns: AtomicU64,
    snapshot: RwLock<Arc<Snapshot>>,
    settling: Mutex<()>,
    moving: std::sync::Mutex<BTreeMap<String, Moving>>,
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
        hide: bool,
    ) -> Result<Turned, ComponentsError> {
        let press = Press::Off {
            at: call.require::<dyn Clock>()?.now(),
            by: call.principal().login.clone(),
            hide,
        };
        self.turn(call, ids, &press).await
    }

    pub async fn turn_on<P>(
        self: &Arc<Self>,
        call: &Call<P>,
        ids: &[String],
    ) -> Result<Turned, ComponentsError> {
        self.turn(call, ids, &Press::On).await
    }

    async fn turn<P>(
        self: &Arc<Self>,
        call: &Call<P>,
        ids: &[String],
        press: &Press,
    ) -> Result<Turned, ComponentsError> {
        if let Some(id) = ids.iter().find(|id| self.definition(id).is_none()) {
            return Err(ComponentsError::Unknown { id: id.clone() });
        }
        let tx = call.tx()?;
        tx.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({})", lock::INSTANCE))
            .await?;
        let mut record = read(tx).await?;
        let before = record.clone();
        let turn = self.turns.fetch_add(1, Ordering::SeqCst) + 1;
        let mut turned = self.apply(&mut record, ids, press)?;
        turned.turn = turn;
        if record != before {
            let value = serde_json::to_value(&record).map_err(|error| ComponentsError::Stored {
                reason: error.to_string(),
            })?;
            kv::set(tx, KEY, &value).await?;
        }
        let next = self.snapshot(turn, &record);
        let switches = self.clone();
        call.on_commit(move || switches.replace(next));
        Ok(turned)
    }

    pub(crate) async fn stopping<C: ConnectionTrait>(
        &self,
        db: &C,
        ids: &[String],
    ) -> Result<Vec<String>, ComponentsError> {
        let press = Press::Off {
            at: DateTime::UNIX_EPOCH,
            by: String::new(),
            hide: false,
        };
        Ok(self.apply(&mut read(db).await?, ids, &press)?.settling)
    }

    pub(crate) fn settling(&self) -> &Mutex<()> {
        &self.settling
    }

    pub(crate) fn queued(
        &self,
        turned: &Turned,
        ticket: &str,
        target: ServiceTarget,
        now: Instant,
    ) {
        let mut moving = self.moving();
        for id in &turned.settling {
            if moving
                .get(id)
                .is_none_or(|earlier| earlier.turn <= turned.turn)
            {
                let next = Moving {
                    turn: turned.turn,
                    ticket: ticket.to_owned(),
                    target,
                    waits: Some(now),
                };
                moving.insert(id.clone(), next);
            }
        }
    }

    pub(crate) fn underway(self: &Arc<Self>, ticket: String) -> Underway {
        for moving in self.moving().values_mut() {
            if moving.ticket == ticket {
                moving.waits = None;
            }
        }
        Underway {
            switches: self.clone(),
            ticket,
        }
    }

    pub(crate) fn heading(&self, id: &str, now: Instant) -> Option<ServiceTarget> {
        self.moving()
            .get(id)
            .filter(|moving| {
                moving
                    .waits
                    .is_none_or(|since| now.duration_since(since) < PATIENCE)
            })
            .map(|moving| moving.target)
    }

    fn moving(&self) -> MutexGuard<'_, BTreeMap<String, Moving>> {
        self.moving.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) async fn targets<C: ConnectionTrait>(
        &self,
        db: &C,
        ids: &[String],
        raise: bool,
    ) -> Result<Vec<(&ComponentDef, ServiceTarget)>, ComponentsError> {
        let record = stored(db)
            .await?
            .map_err(|error| ComponentsError::Unreadable {
                reason: error.to_string(),
            })?;
        let mut falling = Vec::new();
        let mut rising = Vec::new();
        for def in self.falling() {
            if !ids.iter().any(|id| id == def.id()) {
                continue;
            }
            match self.target(&record, def, raise) {
                Some(ServiceTarget::Stopped) => falling.push((def, ServiceTarget::Stopped)),
                Some(ServiceTarget::Running) => rising.push((def, ServiceTarget::Running)),
                None => {}
            }
        }
        falling.extend(rising.into_iter().rev());
        Ok(falling)
    }

    fn target(&self, record: &Record, def: &ComponentDef, raise: bool) -> Option<ServiceTarget> {
        let Some((mode, by)) = self.resting(record, def.id()) else {
            return Some(ServiceTarget::Running);
        };
        if mode == OffMode::Stopped {
            return Some(ServiceTarget::Stopped);
        }
        let names = def.services()?.names();
        let stopped = record
            .get(by)
            .is_some_and(|entry| names.iter().any(|name| entry.stopped.contains(name)));
        (raise && !stopped).then_some(ServiceTarget::Running)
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
        press: &Press,
    ) -> Result<Turned, ComponentsError> {
        let mut turned = Turned::default();
        let mut restored = BTreeSet::new();
        for id in ids {
            let moved = match press {
                Press::On => match record.remove(id) {
                    Some(entry) => {
                        restored.extend(entry.stopped);
                        true
                    }
                    None => false,
                },
                Press::Off { at, by, hide } => {
                    let switched = self
                        .definition(id)
                        .is_some_and(|def| def.services().is_some());
                    let mode = if switched && !hide {
                        OffMode::Stopped
                    } else {
                        OffMode::Hidden
                    };
                    let known = record.get(id);
                    let moved = known.is_none_or(|entry| entry.mode != mode);
                    if moved {
                        let entry = TurnedOff {
                            at: *at,
                            by: by.clone(),
                            mode,
                            stopped: known.map(|entry| entry.stopped.clone()).unwrap_or_default(),
                        };
                        record.insert(id.clone(), entry);
                    }
                    moved
                }
            };
            if moved {
                turned.changed.push(id.clone());
            }
        }
        for def in self.falling() {
            let Some(services) = def.services() else {
                continue;
            };
            let names = services.names();
            let mode = self.resting(record, def.id()).map(|(mode, _)| mode);
            let due = match press {
                Press::On => {
                    mode.is_none()
                        && (ids.iter().any(|id| id == def.id())
                            || names.iter().any(|name| restored.contains(name)))
                }
                Press::Off { .. } => {
                    mode == Some(OffMode::Stopped) && ids.iter().any(|id| self.leans(def.id(), id))
                }
            };
            if due {
                turned.settling.push(def.id().to_owned());
                turned.services.extend(names);
            }
        }
        for id in ids {
            match press {
                Press::On => {
                    if let Some((_, needs)) = self.resting(record, id) {
                        return Err(ComponentsError::Needs {
                            id: id.clone(),
                            needs: needs.to_owned(),
                        });
                    }
                }
                Press::Off { .. } => {
                    let stopped = self.stopped_with(&turned.settling, id);
                    if let Some(entry) = record.get_mut(id)
                        && entry.mode == OffMode::Stopped
                    {
                        entry.stopped = stopped;
                    }
                }
            }
        }
        Ok(turned)
    }

    fn stopped_with(&self, settling: &[String], id: &str) -> Vec<String> {
        settling
            .iter()
            .filter(|part| self.leans(part, id))
            .filter_map(|part| self.definition(part)?.services())
            .flat_map(|services| services.names())
            .collect()
    }

    fn state(&self, record: &Record, id: &str) -> ComponentState {
        match self.resting(record, id) {
            None => ComponentState::On,
            Some((OffMode::Stopped, by)) if by == id => ComponentState::Off,
            Some((OffMode::Hidden, by)) if by == id => ComponentState::Hidden,
            Some((OffMode::Stopped, by)) => ComponentState::OffWith(by.to_owned()),
            Some((OffMode::Hidden, by)) => ComponentState::HiddenWith(by.to_owned()),
        }
    }

    fn resting<'a>(&'a self, record: &Record, id: &'a str) -> Option<(OffMode, &'a str)> {
        if let Some(entry) = record.get(id) {
            return Some((entry.mode, id));
        }
        let found = self
            .definition(id)?
            .needed()
            .iter()
            .filter_map(|need| self.resting(record, need))
            .collect::<Vec<_>>();
        found
            .iter()
            .find(|(mode, _)| *mode == OffMode::Stopped)
            .or(found.first())
            .copied()
    }

    fn leans(&self, id: &str, on: &str) -> bool {
        id == on
            || self
                .definition(id)
                .is_some_and(|def| def.needed().iter().any(|need| self.leans(need, on)))
    }

    fn falling(&self) -> Vec<&ComponentDef> {
        let mut placed = Vec::with_capacity(self.defs.len());
        for def in &self.defs {
            self.place(def, &mut placed);
        }
        placed
    }

    fn place<'a>(&'a self, def: &'a ComponentDef, placed: &mut Vec<&'a ComponentDef>) {
        if placed.iter().any(|other| other.id() == def.id()) {
            return;
        }
        for other in &self.defs {
            if other.needed().iter().any(|need| need == def.id()) {
                self.place(other, placed);
            }
        }
        placed.push(def);
    }

    fn snapshot(&self, turn: u64, record: &Record) -> Snapshot {
        let mut snapshot = Snapshot {
            turn,
            ..Snapshot::default()
        };
        for def in &self.defs {
            let Some((mode, _)) = self.resting(record, def.id()) else {
                continue;
            };
            snapshot.off.insert(def.id().to_owned());
            if mode == OffMode::Stopped {
                snapshot.stopped.insert(def.id().to_owned());
            }
        }
        snapshot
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

    fn owner_of(&self, service: &str) -> Option<ServiceOwner> {
        let def = self.defs.iter().find(|def| {
            def.services()
                .is_some_and(|services| services.names().iter().any(|name| name == service))
        })?;
        let current = self.current();
        let (turn_on, turn_on_titles) = self
            .falling()
            .into_iter()
            .rev()
            .filter(|part| self.leans(def.id(), part.id()) && current.off.contains(part.id()))
            .map(|part| (part.id().to_owned(), part.title_key().to_owned()))
            .unzip();
        Some(ServiceOwner {
            component: def.id().to_owned(),
            title_key: def.title_key().to_owned(),
            stopped: current.stopped.contains(def.id()),
            turn_on,
            turn_on_titles,
        })
    }
}

async fn stored<C: ConnectionTrait>(db: &C) -> Result<serde_json::Result<Record>, DbErr> {
    Ok(match kv::get(db, KEY).await? {
        Some(value) => serde_json::from_value(value),
        None => Ok(Record::new()),
    })
}

async fn read<C: ConnectionTrait>(db: &C) -> Result<Record, ComponentsError> {
    Ok(stored(db).await?.unwrap_or_else(|error| {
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
    use keel_sdk::async_trait::async_trait;
    use keel_sdk::{ComponentServices, Result as Answer, ServiceNow, ServiceOutcome};
    use serde_json::json;

    use super::*;

    struct Unit(&'static str);

    #[async_trait]
    impl ComponentServices for Unit {
        fn names(&self) -> Vec<String> {
            vec![self.0.to_owned()]
        }

        async fn look(&self, _: Call<()>) -> Answer<Vec<ServiceNow>> {
            Ok(Vec::new())
        }

        async fn bring(&self, _: Call<()>, _: ServiceTarget) -> Answer<Vec<ServiceOutcome>> {
            Ok(Vec::new())
        }
    }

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

    fn served() -> Switches {
        let runs = |id, service| part(id).switch("part.keeps", Unit(service));
        switches(&[
            part("site"),
            runs("ftp", "vsftpd").needs(["site"]),
            runs("mail", "postfix"),
            runs("list", "listd").needs(["mail"]),
        ])
    }

    fn off(hide: bool) -> Press {
        Press::Off {
            at: DateTime::UNIX_EPOCH,
            by: "alice".to_owned(),
            hide,
        }
    }

    fn press(
        switches: &Switches,
        record: &mut Record,
        ids: &[&str],
        press: &Press,
    ) -> Result<Turned, ComponentsError> {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        switches.apply(record, &ids, press)
    }

    fn turn(
        switches: &Switches,
        record: &mut Record,
        ids: &[&str],
        down: bool,
    ) -> Result<Vec<String>, ComponentsError> {
        let how = if down { off(false) } else { Press::On };
        press(switches, record, ids, &how).map(|turned| turned.changed)
    }

    fn turned(changed: &[&str], settling: &[&str], services: &[&str]) -> Turned {
        let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        Turned {
            changed: owned(changed),
            settling: owned(settling),
            services: owned(services),
            turn: 0,
        }
    }

    #[test]
    fn a_service_belongs_to_the_part_that_declares_its_exact_name_and_hiding_stops_nothing() {
        let switches = served();
        let owner = |component: &str, stopped, turn_on: &[&str]| {
            Some(ServiceOwner {
                component: component.to_owned(),
                title_key: "part.title".to_owned(),
                stopped,
                turn_on: turn_on.iter().map(|id| (*id).to_owned()).collect(),
                turn_on_titles: vec!["part.title".to_owned(); turn_on.len()],
            })
        };
        assert_eq!(switches.owner_of("vsftpd"), owner("ftp", false, &[]));
        for other in ["vsftp", "vsftpd2", "sshd"] {
            assert_eq!(switches.owner_of(other), None, "{other}");
        }
        let mut record = Record::new();
        press(&switches, &mut record, &["site"], &off(true)).unwrap();
        press(&switches, &mut record, &["mail"], &off(false)).unwrap();
        switches.replace(switches.snapshot(1, &record));
        assert_eq!(
            switches.owner_of("vsftpd"),
            owner("ftp", false, &["site", "ftp"])
        );
        assert_eq!(switches.owner_of("postfix"), owner("mail", true, &["mail"]));
        assert_eq!(
            switches.owner_of("listd"),
            owner("list", true, &["mail", "list"])
        );
        for ids in [["mail", "list"], ["list", "mail"]] {
            let mut record = record.clone();
            press(&switches, &mut record, &["list"], &off(false)).unwrap();
            let turned = press(&switches, &mut record, &ids, &Press::On).unwrap();
            assert_eq!(turned.settling, ["list", "mail"], "{ids:?}");
            assert_eq!(record.keys().collect::<Vec<_>>(), ["site"], "{ids:?}");
        }
    }

    #[test]
    fn a_record_without_a_mode_is_hidden_and_its_next_turn_off_stops_the_services() {
        #[derive(Deserialize)]
        struct Earlier {
            by: String,
        }

        let served = served();
        let mut record: Record =
            serde_json::from_value(json!({ "ftp": { "at": "2026-12-25T10:00:00Z", "by": "bob" } }))
                .unwrap();
        assert_eq!(served.state(&record, "ftp"), ComponentState::Hidden);
        assert_eq!(
            press(&served, &mut record, &["ftp"], &off(true)).unwrap(),
            Turned::default()
        );
        assert_eq!(record["ftp"].by, "bob");
        let stop = turned(&["ftp"], &["ftp"], &["vsftpd"]);
        assert_eq!(
            press(&served, &mut record, &["ftp"], &off(false)).unwrap(),
            stop
        );
        assert_eq!(served.state(&record, "ftp"), ComponentState::Off);
        let written = serde_json::to_value(&record).unwrap();
        assert_eq!(
            written,
            json!({ "ftp": {
                "at": "1970-01-01T00:00:00Z", "by": "alice", "mode": "stopped", "stopped": ["vsftpd"]
            } })
        );
        let earlier: BTreeMap<String, Earlier> = serde_json::from_value(written).unwrap();
        assert_eq!(earlier["ftp"].by, "alice");
        assert_eq!(
            press(&served, &mut record, &["ftp"], &off(false)).unwrap(),
            turned(&[], &["ftp"], &["vsftpd"])
        );
        assert_eq!(
            press(&served, &mut record, &["ftp"], &off(true)).unwrap(),
            turned(&["ftp"], &[], &[])
        );
        assert_eq!(served.state(&record, "ftp"), ComponentState::Hidden);
        assert_eq!(
            press(&served, &mut record, &["ftp"], &Press::On).unwrap(),
            stop
        );
        assert!(record.is_empty());
    }

    #[test]
    fn a_part_without_services_only_hides_what_leans_on_it_and_a_stopped_one_stops_it_first() {
        let served = served();
        let mut record = Record::new();
        assert_eq!(
            press(&served, &mut record, &["site"], &off(false)).unwrap(),
            turned(&["site"], &[], &[])
        );
        assert_eq!(served.state(&record, "site"), ComponentState::Hidden);
        assert_eq!(
            served.state(&record, "ftp"),
            ComponentState::HiddenWith("site".to_owned())
        );
        let both = turned(&["mail"], &["list", "mail"], &["listd", "postfix"]);
        assert_eq!(
            press(&served, &mut record, &["mail"], &off(false)).unwrap(),
            both
        );
        assert_eq!(record["mail"].stopped, ["listd", "postfix"]);
        assert_eq!(
            served.state(&record, "list"),
            ComponentState::OffWith("mail".to_owned())
        );
        assert_eq!(
            press(&served, &mut record, &["site", "mail"], &Press::On).unwrap(),
            turned(&["site", "mail"], &["list", "mail"], &["listd", "postfix"])
        );
    }

    #[test]
    fn a_press_that_starts_services_does_so_under_a_hidden_part_unless_a_later_one_stopped_them() {
        let served = served();
        let ftp = served.definition("ftp").unwrap();
        let (stop, start) = (Some(ServiceTarget::Stopped), Some(ServiceTarget::Running));
        let mut record = Record::new();
        for (ids, how, plain, raising) in [
            ("ftp", off(false), stop, stop),
            ("ftp", Press::On, start, start),
            ("ftp", off(true), None, start),
            ("ftp", Press::On, start, start),
            ("site", off(false), None, start),
            ("site", Press::On, start, start),
            ("ftp", off(false), stop, stop),
            ("ftp", off(true), None, None),
        ] {
            press(&served, &mut record, &[ids], &how).unwrap();
            assert_eq!(served.target(&record, ftp, false), plain, "{record:?}");
            assert_eq!(served.target(&record, ftp, true), raising, "{record:?}");
        }
    }

    #[test]
    fn a_part_is_on_its_way_until_its_own_task_ends_and_for_15_s_when_the_task_never_starts() {
        let served = Arc::new(served());
        let now = Instant::now();
        let press = |turn, ticket: &str, target| {
            let turned = Turned {
                turn,
                ..turned(&[], &["ftp"], &[])
            };
            served.queued(&turned, ticket, target, now);
        };
        let after = |seconds| served.heading("ftp", now + Duration::from_secs(seconds));
        press(2, "second", ServiceTarget::Running);
        press(1, "first", ServiceTarget::Stopped);
        assert_eq!(after(14), Some(ServiceTarget::Running));
        assert_eq!(after(15), None);
        drop(served.underway("first".to_owned()));
        let underway = served.underway("second".to_owned());
        assert_eq!(after(600), Some(ServiceTarget::Running));
        drop(underway);
        assert_eq!(after(0), None);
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
        assert_eq!(yard.state(&record, "site"), ComponentState::Hidden);
        assert_eq!(
            yard.state(&record, "quota"),
            ComponentState::HiddenWith("site".to_owned())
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
