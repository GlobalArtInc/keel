use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ipnet::IpNet;
use keel_sdk::async_trait::async_trait;
use keel_sdk::system::{Components, ServiceOwner};
use keel_sdk::{Call, Clock, ComponentDef, Db, KeelError, ProgramSwitch, ServiceTarget};
use nix::ifaddrs::getifaddrs;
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

#[derive(Debug)]
pub(crate) struct Outlook {
    pub before: BTreeMap<String, ComponentState>,
    pub after: BTreeMap<String, ComponentState>,
    pub settling: Vec<String>,
    pub barred: Option<(String, IpNet)>,
}

pub(crate) struct Aim<'a> {
    pub def: &'a ComponentDef,
    pub target: ServiceTarget,
    pub only: Vec<String>,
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
    #[error(
        "the panel is reached through the component {id}, for {proxy} of trusted_proxies is this server"
    )]
    CarriesPanel { id: String, proxy: IpNet },
    #[error("the program {id} can be turned off but not hidden")]
    ProgramHide { id: String },
    #[error("the addresses of this server cannot be read: {reason}")]
    Addresses { reason: String },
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
    programs: BTreeSet<String>,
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
    found: RwLock<BTreeMap<String, Vec<String>>>,
    proxies: Vec<IpNet>,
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

    pub(crate) fn behind(mut self, proxies: &[IpNet]) -> Self {
        self.proxies = proxies.to_vec();
        self
    }

    pub fn definitions(&self) -> &[ComponentDef] {
        &self.defs
    }

    pub fn definition(&self, id: &str) -> Option<&ComponentDef> {
        self.defs.iter().find(|def| def.id() == id)
    }

    pub(crate) fn program(&self, id: &str) -> Option<(&ComponentDef, &ProgramSwitch)> {
        let (component, program) = id.split_once(':')?;
        let def = self.definition(component)?;
        let mut switches = def.program_switches().iter();
        Some((def, switches.find(|switch| switch.program() == program)?))
    }

    pub(crate) fn program_ids(&self) -> impl Iterator<Item = String> {
        self.defs.iter().flat_map(|def| {
            let switches = def.program_switches().iter();
            switches.map(move |switch| program_id(def, switch))
        })
    }

    pub(crate) fn knows(&self, id: &str) -> bool {
        self.definition(id).is_some() || self.program(id).is_some()
    }

    pub(crate) fn chosen(&self, ids: &[String]) -> Vec<String> {
        let mut chosen: Vec<String> = Vec::with_capacity(ids.len());
        for id in ids {
            let whole = self
                .program(id)
                .is_some_and(|(def, _)| ids.iter().any(|other| other == def.id()));
            if !whole && !chosen.contains(id) {
                chosen.push(id.clone());
            }
        }
        chosen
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
        Ok(self.states_of(&read(db).await?))
    }

    fn states_of(&self, record: &Record) -> BTreeMap<String, ComponentState> {
        self.defs
            .iter()
            .map(|def| def.id().to_owned())
            .chain(self.program_ids())
            .map(|id| {
                let state = self.state(record, &id);
                (id, state)
            })
            .collect()
    }

    pub(crate) fn leaning(&self, ids: &[String]) -> impl Iterator<Item = &ComponentDef> {
        self.defs
            .iter()
            .filter(|def| ids.iter().any(|id| self.leans(def.id(), id)))
    }

    pub(crate) fn touched(&self, ids: &[String]) -> impl Iterator<Item = &ComponentDef> {
        self.defs.iter().filter(|def| {
            ids.iter().any(|id| {
                let part = self
                    .program(id)
                    .is_some_and(|(part, _)| part.id() == def.id());
                part || self.leans(def.id(), id)
            })
        })
    }

    pub(crate) fn learn(&self, id: &str, services: Vec<String>) {
        self.found
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned(), services);
    }

    pub(crate) fn services_of(&self, def: &ComponentDef) -> Vec<String> {
        let found = self
            .found
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(def.id())
            .cloned();
        found
            .or_else(|| def.services().map(|services| services.names()))
            .unwrap_or_default()
    }

    fn services_alone(&self, def: &ComponentDef, switch: &ProgramSwitch) -> Vec<String> {
        let mut names = self.services_of(def);
        names.retain(|name| belongs(def, switch, name));
        names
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
        if let Some(id) = ids.iter().find(|id| !self.knows(id)) {
            return Err(ComponentsError::Unknown { id: id.clone() });
        }
        let (ids, stops) = match press {
            Press::On => (ids.to_vec(), false),
            Press::Off { .. } => (self.chosen(ids), true),
        };
        let tx = call.tx()?;
        tx.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({})", lock::INSTANCE))
            .await?;
        let mut record = read(tx).await?;
        let before = record.clone();
        let turn = self.turns.fetch_add(1, Ordering::SeqCst) + 1;
        let mut turned = self.apply(&mut record, &ids, press)?;
        turned.turn = turn;
        if stops {
            for id in &ids {
                if let Some((_, switch)) = self.program(id) {
                    switch.check(tx.clone()).await?;
                }
            }
        }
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

    pub(crate) async fn may_turn_on<C: ConnectionTrait>(
        &self,
        db: &C,
        ids: &[String],
    ) -> Result<(), ComponentsError> {
        if let Some(id) = ids.iter().find(|id| !self.knows(id)) {
            return Err(ComponentsError::Unknown { id: id.clone() });
        }
        let mut record = read(db).await?;
        self.apply(&mut record, ids, &Press::On).map(drop)
    }

    pub(crate) async fn outlook<C: ConnectionTrait>(
        &self,
        db: &C,
        ids: &[String],
    ) -> Result<Outlook, ComponentsError> {
        self.foresee(&read(db).await?, ids)
    }

    fn foresee(&self, record: &Record, ids: &[String]) -> Result<Outlook, ComponentsError> {
        let press = |hide| Press::Off {
            at: DateTime::UNIX_EPOCH,
            by: String::new(),
            hide,
        };
        let mut after = record.clone();
        let (settling, barred) = match self.apply(&mut after, ids, &press(false)) {
            Ok(turned) => (turned.settling, None),
            Err(ComponentsError::CarriesPanel { id, proxy })
                if ids.iter().all(|id| self.program(id).is_none()) =>
            {
                after = record.clone();
                let hidden = self.apply(&mut after, ids, &press(true))?;
                if hidden.changed.is_empty() {
                    return Err(ComponentsError::CarriesPanel { id, proxy });
                }
                (hidden.settling, Some((id, proxy)))
            }
            Err(error) => return Err(error),
        };
        Ok(Outlook {
            before: self.states_of(record),
            after: self.states_of(&after),
            settling,
            barred,
        })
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
    ) -> Result<Vec<Aim<'_>>, ComponentsError> {
        let record = stored(db)
            .await?
            .map_err(|error| ComponentsError::Unreadable {
                reason: error.to_string(),
            })?;
        let mut falling = Vec::new();
        let mut rising = Vec::new();
        let mut aim = |def, target, only| match target {
            ServiceTarget::Stopped => falling.push(Aim { def, target, only }),
            ServiceTarget::Running => rising.push(Aim { def, target, only }),
        };
        let asked = |wanted: &str| ids.iter().any(|id| id == wanted);
        for def in self.falling() {
            let whole = asked(def.id())
                .then(|| self.target(&record, def.id(), raise))
                .flatten();
            if let Some(target) = whole {
                aim(def, target, concerned(&record, def, target));
            }
            for switch in def.program_switches() {
                let id = program_id(def, switch);
                let alone = asked(&id)
                    .then(|| self.target(&record, &id, raise))
                    .flatten();
                if let Some(target) = alone.filter(|_| alone != whole) {
                    aim(def, target, switch.services().to_vec());
                }
            }
        }
        falling.extend(rising.into_iter().rev());
        Ok(falling)
    }

    fn target(&self, record: &Record, id: &str, raise: bool) -> Option<ServiceTarget> {
        let Some((mode, by)) = self.resting(record, id) else {
            return Some(ServiceTarget::Running);
        };
        if mode == OffMode::Stopped {
            return Some(ServiceTarget::Stopped);
        }
        let names = match self.program(id) {
            Some((def, switch)) => self.services_alone(def, switch),
            None => {
                let def = self.definition(id).filter(|def| def.services().is_some());
                self.services_of(def?)
            }
        };
        if !raise {
            return None;
        }
        let stopped = record
            .get(by)
            .is_some_and(|entry| names.iter().any(|name| entry.stopped.contains(name)));
        (!stopped).then_some(ServiceTarget::Running)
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
        if let Press::Off { hide: true, .. } = press
            && let Some(id) = ids.iter().find(|id| self.program(id).is_some())
        {
            return Err(ComponentsError::ProgramHide { id: id.clone() });
        }
        let mut turned = Turned::default();
        let mut restored = BTreeSet::new();
        for id in ids {
            let moved = match press {
                Press::On => match record.remove(id) {
                    Some(entry) => {
                        if self.program(id).is_none() {
                            restored.extend(entry.stopped);
                        }
                        true
                    }
                    None => false,
                },
                Press::Off { at, by, hide } => {
                    let stops = self.program(id).is_some()
                        || self.definition(id).is_some_and(ComponentDef::stops);
                    let mode = if stops && !hide {
                        OffMode::Stopped
                    } else {
                        OffMode::Hidden
                    };
                    let resting = self.resting(record, id).map(|(mode, _)| mode);
                    let kept = *hide && resting == Some(OffMode::Stopped);
                    let moved = !kept && record.get(id).is_none_or(|entry| entry.mode != mode);
                    if moved {
                        let entry = TurnedOff {
                            at: *at,
                            by: by.clone(),
                            mode,
                            stopped: Vec::new(),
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
        if let Press::Off { hide: false, .. } = press {
            self.leaves_the_panel_open(record, ids)?;
        }
        for def in self.falling() {
            if def.services().is_none() {
                continue;
            }
            let mut names = self.services_of(def);
            if let Press::On = press {
                names.retain(|name| !apart(record, def, name));
            }
            let mode = self.resting(record, def.id()).map(|(mode, _)| mode);
            let due = match press {
                Press::On => {
                    mode.is_none()
                        && (ids.iter().any(|id| id == def.id())
                            || names.iter().any(|name| restored.contains(name)))
                }
                Press::Off { hide, .. } => {
                    !hide
                        && mode == Some(OffMode::Stopped)
                        && ids.iter().any(|id| self.leans(def.id(), id))
                }
            };
            if due {
                turned.settling.push(def.id().to_owned());
                turned.services.extend(names);
            }
        }
        for id in ids {
            let Some((def, switch)) = self.program(id) else {
                continue;
            };
            let mode = self.resting(record, id).map(|(mode, _)| mode);
            let due = match press {
                Press::On => mode.is_none() && !turned.settling.iter().any(|part| part == def.id()),
                Press::Off { .. } => mode == Some(OffMode::Stopped),
            };
            if !due || turned.settling.contains(id) {
                continue;
            }
            turned.settling.push(id.clone());
            for name in self.services_alone(def, switch) {
                if !turned.services.contains(&name) {
                    turned.services.push(name);
                }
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
                Press::Off { hide: true, .. } => {}
                Press::Off { hide: false, .. } => {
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
        if let Some((def, switch)) = self.program(id) {
            return self.services_alone(def, switch);
        }
        settling
            .iter()
            .filter(|part| self.leans(part, id))
            .filter_map(|part| self.definition(part))
            .flat_map(|def| self.services_of(def))
            .collect()
    }

    fn leaves_the_panel_open(
        &self,
        record: &Record,
        ids: &[String],
    ) -> Result<(), ComponentsError> {
        let stopping = self.leaning(ids).find(|def| {
            def.carries_panel()
                && matches!(self.resting(record, def.id()), Some((OffMode::Stopped, _)))
        });
        let Some(def) = stopping else {
            return Ok(());
        };
        match self.proxy_here()? {
            Some(proxy) => Err(ComponentsError::CarriesPanel {
                id: def.id().to_owned(),
                proxy,
            }),
            None => Ok(()),
        }
    }

    fn proxy_here(&self) -> Result<Option<IpNet>, ComponentsError> {
        if self.proxies.iter().all(|proxy| machine(proxy).is_none()) {
            return Ok(leading_here(&self.proxies, &[]));
        }
        Ok(leading_here(&self.proxies, &addresses()?))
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
        if let Some((def, _)) = self.program(id) {
            if stopped_itself(record, id) {
                return Some((OffMode::Stopped, id));
            }
            return self.resting(record, def.id());
        }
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
        snapshot.programs = self
            .program_ids()
            .filter(|id| stopped_itself(record, id))
            .collect();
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

#[async_trait]
impl Components for Switches {
    fn shown(&self, key: &str) -> bool {
        self.turned_off(key).is_none()
    }

    fn owner_of(&self, service: &str) -> Option<ServiceOwner> {
        let def = self.defs.iter().find(|def| {
            def.services()
                .is_some_and(|services| services.covers(service))
        })?;
        let current = self.current();
        let alone = def.program_switches().iter().find(|switch| {
            belongs(def, switch, service) && current.programs.contains(&program_id(def, switch))
        });
        let (mut turn_on, mut turn_on_titles): (Vec<String>, Vec<String>) = self
            .falling()
            .into_iter()
            .rev()
            .filter(|part| self.leans(def.id(), part.id()) && current.off.contains(part.id()))
            .map(|part| (part.id().to_owned(), part.title_key().to_owned()))
            .unzip();
        let stopped = current.stopped.contains(def.id());
        if let Some(switch) = alone {
            turn_on.push(program_id(def, switch));
            turn_on_titles.push(switch.title().to_owned());
        }
        let title = match alone {
            Some(switch) if !stopped => switch.title(),
            _ => def.title_key(),
        };
        Some(ServiceOwner {
            component: def.id().to_owned(),
            title_key: title.to_owned(),
            stopped: stopped || alone.is_some(),
            turn_on,
            turn_on_titles,
        })
    }

    fn paused(&self, key: &str) -> bool {
        self.covering(key)
            .is_some_and(|def| self.current().stopped.contains(def.id()))
    }

    async fn recorded_off(&self, db: &Db, id: &str) -> keel_sdk::Result<bool> {
        if !self.knows(id) {
            return Err(KeelError::internal("keel.component.error.unknown").param("id", id));
        }
        let record = stored(db).await?.map_err(|error| {
            KeelError::internal("keel.component.error.unreadable")
                .param("reason", error.to_string())
        })?;
        Ok(stopped_itself(&record, id))
    }
}

pub(crate) fn program_id(def: &ComponentDef, switch: &ProgramSwitch) -> String {
    format!("{}:{}", def.id(), switch.program())
}

pub(crate) fn belongs(def: &ComponentDef, switch: &ProgramSwitch, name: &str) -> bool {
    def.services()
        .and_then(|services| services.declared(name))
        .is_some_and(|declared| switch.services().contains(&declared))
}

pub(crate) fn declared(def: &ComponentDef) -> Vec<String> {
    def.services()
        .map(|services| services.names())
        .unwrap_or_default()
}

fn stopped_itself(record: &Record, id: &str) -> bool {
    record
        .get(id)
        .is_some_and(|entry| entry.mode == OffMode::Stopped)
}

fn apart(record: &Record, def: &ComponentDef, name: &str) -> bool {
    def.program_switches().iter().any(|switch| {
        stopped_itself(record, &program_id(def, switch)) && belongs(def, switch, name)
    })
}

fn concerned(record: &Record, def: &ComponentDef, target: ServiceTarget) -> Vec<String> {
    let mut names = declared(def);
    if target == ServiceTarget::Running {
        names.retain(|name| !apart(record, def, name));
    }
    names
}

fn leading_here(proxies: &[IpNet], here: &[IpAddr]) -> Option<IpNet> {
    proxies.iter().copied().find(|proxy| {
        loops_back(proxy) || machine(proxy).is_some_and(|address| here.contains(&address))
    })
}

fn loops_back(proxy: &IpNet) -> bool {
    match machine(proxy) {
        Some(address) => address.is_loopback(),
        None => proxy.addr().is_ipv4() && proxy.addr().is_loopback() && proxy.prefix_len() >= 8,
    }
}

fn machine(proxy: &IpNet) -> Option<IpAddr> {
    (proxy.prefix_len() == proxy.max_prefix_len()).then(|| proxy.addr().to_canonical())
}

fn addresses() -> Result<Vec<IpAddr>, ComponentsError> {
    let interfaces = getifaddrs().map_err(|error| ComponentsError::Addresses {
        reason: error.to_string(),
    })?;
    let mut addresses = Vec::new();
    for address in interfaces.filter_map(|interface| interface.address) {
        if let Some(v4) = address.as_sockaddr_in() {
            addresses.push(IpAddr::V4(v4.ip()));
        } else if let Some(v6) = address.as_sockaddr_in6() {
            addresses.push(IpAddr::V6(v6.ip()));
        }
    }
    Ok(addresses)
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
        let has_names = def
            .prefixes()
            .any(|prefix| names.iter().any(|name| covers(prefix, name)));
        if !has_names && def.to_install().is_empty() {
            fault("covers no registered function or view".to_owned());
        }
        for need in def.needed() {
            if !defs.iter().any(|other| other.id() == need) {
                fault(format!("needs {need}, which no module declares"));
            } else if reaches(defs, need, def.id(), &mut BTreeSet::new()) {
                fault(format!("needs itself through {need}"));
            }
        }
        for problem in switch_faults(def) {
            fault(problem);
        }
    }
    faults
}

fn switch_faults(def: &ComponentDef) -> Vec<String> {
    let mut faults = Vec::new();
    let services = declared(def);
    let programs = def
        .program_source()
        .map(|source| source.ids())
        .unwrap_or_default();
    for (index, switch) in def.program_switches().iter().enumerate() {
        let program = switch.program();
        if def.services().is_none() {
            faults.push(format!(
                "lets {program} be turned off alone, but has no services to stop itself"
            ));
            continue;
        }
        if def.carries_panel() {
            faults.push(format!(
                "lets {program} be turned off alone, but the panel may be reached through it"
            ));
        }
        if !programs.iter().any(|id| id == program) {
            faults.push(format!(
                "lets {program} be turned off alone, which is not one of its programs"
            ));
        }
        if switch.services().is_empty() {
            faults.push(format!(
                "lets {program} be turned off alone, but names no service of it"
            ));
        }
        for service in switch.services() {
            if !services.contains(service) {
                faults.push(format!(
                    "stops {service} with {program}, which is not one of its services"
                ));
            }
        }
        for earlier in &def.program_switches()[..index] {
            if earlier.program() == program {
                faults.push(format!("lets {program} be turned off alone twice"));
                continue;
            }
            for service in switch.services() {
                if earlier.services().contains(service) {
                    faults.push(format!(
                        "stops {service} with {program} and with {}",
                        earlier.program()
                    ));
                }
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
    use keel_sdk::{
        ComponentFacts, ComponentServices, Result as Answer, ServiceNow, ServiceOutcome,
    };
    use serde_json::json;

    use super::*;

    struct Stand;

    #[async_trait]
    impl ComponentServices for Stand {
        fn names(&self) -> Vec<String> {
            vec!["mysqld".to_owned(), "pg@*".to_owned()]
        }

        fn declared(&self, name: &str) -> Option<String> {
            let declared = if name.starts_with("pg@") {
                "pg@*"
            } else {
                name
            };
            self.names().into_iter().find(|known| known == declared)
        }

        async fn look(&self, _: Call<()>) -> Answer<Vec<ServiceNow>> {
            Ok(Vec::new())
        }

        async fn bring(
            &self,
            _: Call<()>,
            _: ServiceTarget,
            _: &[String],
        ) -> Answer<Vec<ServiceOutcome>> {
            Ok(Vec::new())
        }
    }

    fn base() -> Switches {
        let alone = |program, title, service: &str| {
            ProgramSwitch::new(program, title, [service], "part.keeps", |_| async {
                Ok(ComponentFacts::new())
            })
        };
        let base = switches(&[part("base")
            .switch("part.keeps", Stand)
            .program_switch(alone("mysql", "MySQL", "mysqld"))
            .program_switch(alone("pg", "PG", "pg@*"))]);
        base.learn("base", vec!["mysqld".to_owned(), "pg@17".to_owned()]);
        base
    }

    struct Unit(&'static str);

    #[async_trait]
    impl ComponentServices for Unit {
        fn names(&self) -> Vec<String> {
            vec![self.0.to_owned()]
        }

        async fn look(&self, _: Call<()>) -> Answer<Vec<ServiceNow>> {
            Ok(Vec::new())
        }

        async fn bring(
            &self,
            _: Call<()>,
            _: ServiceTarget,
            _: &[String],
        ) -> Answer<Vec<ServiceOutcome>> {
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

    fn web(proxies: &[&str]) -> Switches {
        let proxies: Vec<IpNet> = proxies.iter().map(|net| net.parse().unwrap()).collect();
        switches(&[
            part("site")
                .switch("part.keeps", Unit("nginx"))
                .may_carry_panel(),
            part("ftp")
                .switch("part.keeps", Unit("vsftpd"))
                .needs(["site"]),
            part("backup").pause("part.keeps").needs(["site"]),
            part("file"),
        ])
        .behind(&proxies)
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
    fn a_program_turned_off_alone_leaves_the_part_on_and_leads_its_service_back_to_itself() {
        let base = base();
        let mut record: Record = serde_json::from_value(json!({
            "base:gone": { "at": "2026-12-25T10:00:00Z", "by": "bob", "mode": "stopped" }
        }))
        .unwrap();
        let concerned =
            |record: &Record, target| concerned(record, base.definition("base").unwrap(), target);
        assert_eq!(
            press(&base, &mut record, &["base:pg"], &off(false)).unwrap(),
            turned(&["base:pg"], &["base:pg"], &["pg@17"])
        );
        assert_eq!(record["base:pg"].stopped, ["pg@17"]);
        assert_eq!(base.state(&record, "base"), ComponentState::On);
        assert_eq!(base.state(&record, "base:pg"), ComponentState::Off);
        assert_eq!(
            press(&base, &mut record, &["base"], &Press::On).unwrap(),
            turned(&[], &["base"], &["mysqld"])
        );
        assert_eq!(concerned(&record, ServiceTarget::Running), ["mysqld"]);
        assert_eq!(
            concerned(&record, ServiceTarget::Stopped),
            ["mysqld", "pg@*"]
        );

        let owner = |record: &Record, service| {
            base.replace(base.snapshot(0, record));
            let owner = base.owner_of(service).unwrap();
            (owner.title_key, owner.stopped, owner.turn_on.join(" "))
        };
        let expected =
            |title: &str, stopped, turn_on: &str| (title.to_owned(), stopped, turn_on.to_owned());
        assert_eq!(owner(&record, "pg@17"), expected("PG", true, "base:pg"));
        assert_eq!(owner(&record, "mysqld"), expected("part.title", false, ""));
        assert!(base.shown("base.list") && !base.paused("base.list"));

        press(&base, &mut record, &["base"], &off(false)).unwrap();
        assert_eq!(
            owner(&record, "pg@17"),
            expected("part.title", true, "base base:pg")
        );
        let refused = press(&base, &mut record.clone(), &["base:pg"], &Press::On).unwrap_err();
        assert!(matches!(refused, ComponentsError::Needs { needs, .. } if needs == "base"));
        let mut alone = record.clone();
        assert_eq!(
            press(&base, &mut alone, &["base"], &Press::On).unwrap(),
            turned(&["base"], &["base"], &["mysqld"])
        );
        assert!(alone.contains_key("base:pg"));
        assert_eq!(
            press(&base, &mut record, &["base", "base:pg"], &Press::On).unwrap(),
            turned(&["base", "base:pg"], &["base"], &["mysqld", "pg@17"])
        );
        assert_eq!(record.keys().collect::<Vec<_>>(), ["base:gone"]);
    }

    #[test]
    fn a_program_chosen_with_its_part_goes_with_it_and_is_never_only_hidden() {
        let base = base();
        let ids = |ids: &[&str]| -> Vec<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
        assert_eq!(base.chosen(&ids(&["base:pg", "base"])), ["base"]);
        assert_eq!(
            base.chosen(&ids(&["base:pg", "base:mysql"])),
            ["base:pg", "base:mysql"]
        );
        let mut record = Record::new();
        let refused = press(&base, &mut record, &["base:pg"], &off(true)).unwrap_err();
        assert!(matches!(refused, ComponentsError::ProgramHide { id } if id == "base:pg"));
        assert!(record.is_empty());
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
            press(&served, &mut record, &["ftp"], &Press::On).unwrap(),
            stop
        );
        assert!(record.is_empty());
    }

    #[test]
    fn hiding_a_stopped_part_or_one_stopped_with_it_changes_nothing_and_its_work_stays_paused() {
        let web = web(&[]);
        let mut record = Record::new();
        press(&web, &mut record, &["site"], &off(false)).unwrap();
        let stopped = record.clone();
        for ids in [&["site"][..], &["ftp"], &["site", "backup"]] {
            assert_eq!(
                press(&web, &mut record, ids, &off(true)).unwrap(),
                Turned::default(),
                "{ids:?}"
            );
            assert_eq!(record, stopped, "{ids:?}");
        }
        web.replace(web.snapshot(1, &record));
        assert_eq!(web.state(&record, "site"), ComponentState::Off);
        for key in ["site.renew", "ftp.list", "backup.due"] {
            assert!(web.paused(key), "{key}");
        }
    }

    #[test]
    fn a_part_the_panel_is_reached_through_is_foreseen_as_hidden_and_not_twice() {
        let web = web(&["127.0.0.1/32"]);
        let site = ["site".to_owned()];
        let mut record = Record::new();
        let outlook = web.foresee(&record, &site).unwrap();
        assert_eq!(
            outlook.barred,
            Some(("site".to_owned(), "127.0.0.1/32".parse().unwrap()))
        );
        assert!(outlook.settling.is_empty());
        assert_eq!(outlook.after["site"], ComponentState::Hidden);
        press(&web, &mut record, &["site"], &off(true)).unwrap();
        assert!(matches!(
            web.foresee(&record, &site),
            Err(ComponentsError::CarriesPanel { .. })
        ));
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
            ("ftp", off(true), stop, stop),
        ] {
            press(&served, &mut record, &[ids], &how).unwrap();
            assert_eq!(served.target(&record, "ftp", false), plain, "{record:?}");
            assert_eq!(served.target(&record, "ftp", true), raising, "{record:?}");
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
    fn work_is_paused_while_a_part_is_off_and_goes_on_while_it_is_only_hidden() {
        let web = web(&[]);
        let paused = |record: &Record| {
            web.replace(web.snapshot(0, record));
            ["site.renew", "ftp.list", "backup.due", "file.list", "other"]
                .map(|key| web.paused(key))
        };
        let mut record = Record::new();
        assert_eq!(paused(&record), [false; 5]);
        press(&web, &mut record, &["site"], &off(true)).unwrap();
        assert_eq!(paused(&record), [false; 5]);
        press(&web, &mut record, &["file"], &off(false)).unwrap();
        assert_eq!(web.state(&record, "file"), ComponentState::Hidden);
        assert_eq!(
            press(&web, &mut record, &["backup"], &off(false)).unwrap(),
            turned(&["backup"], &[], &[])
        );
        assert_eq!(web.state(&record, "backup"), ComponentState::Off);
        assert_eq!(paused(&record), [false, false, true, false, false]);
        record.remove("backup");
        press(&web, &mut record, &["backup"], &off(true)).unwrap();
        press(&web, &mut record, &["site"], &off(false)).unwrap();
        assert_eq!(paused(&record), [true, true, false, false, false]);
        assert!(!web.shown("backup.due"));
        press(&web, &mut record, &["site", "backup"], &Press::On).unwrap();
        assert_eq!(paused(&record), [false; 5]);
    }

    #[test]
    fn the_names_found_on_the_server_are_recorded_and_the_declared_ones_only_without_them() {
        let web = web(&[]);
        let mut record = Record::new();
        let stopped = press(&web, &mut record, &["site"], &off(false)).unwrap();
        assert_eq!(stopped.services, ["vsftpd", "nginx"]);
        web.learn("site", vec!["nginx".to_owned(), "php8.4-fpm".to_owned()]);
        web.learn("ftp", Vec::new());
        let stopped = press(&web, &mut record, &["site"], &off(false)).unwrap();
        assert_eq!(stopped.services, ["nginx", "php8.4-fpm"]);
        assert_eq!(record["site"].stopped, stopped.services);
        let started = press(&web, &mut record, &["site"], &Press::On).unwrap();
        assert_eq!(started.settling, ["site"]);
    }

    #[test]
    fn a_hidden_part_is_raised_with_what_leans_on_it_by_the_names_that_were_found() {
        let web = web(&[]);
        web.learn("site", vec!["php8.4-fpm".to_owned()]);
        let raised = |record: &Record| ["site", "ftp"].map(|id| web.target(record, id, true));
        let mut record = Record::new();
        press(&web, &mut record, &["site"], &off(false)).unwrap();
        assert_eq!(record["site"].stopped, ["vsftpd", "php8.4-fpm"]);
        record.get_mut("site").unwrap().mode = OffMode::Hidden;
        assert_eq!(raised(&record), [None; 2]);
        let started = press(&web, &mut record, &["site"], &Press::On).unwrap();
        assert_eq!(started.settling, ["ftp", "site"]);
        press(&web, &mut record, &["site"], &off(true)).unwrap();
        assert_eq!(raised(&record), [Some(ServiceTarget::Running); 2]);
    }

    #[test]
    fn a_part_the_panel_is_reached_through_is_hidden_but_never_stopped() {
        for proxy in ["127.0.0.1/32", "127.0.0.0/8"] {
            let web = web(&["192.0.2.1/32", proxy]);
            for ids in [&["site"][..], &["file", "site"]] {
                let mut record = Record::new();
                let refused = press(&web, &mut record, ids, &off(false)).unwrap_err();
                assert!(
                    matches!(&refused, ComponentsError::CarriesPanel { id, proxy: named } if id == "site" && named.to_string() == proxy),
                    "{refused}"
                );
            }
            let mut record = Record::new();
            press(&web, &mut record, &["ftp"], &off(false)).unwrap();
            press(&web, &mut record, &["site"], &off(true)).unwrap();
            assert_eq!(web.state(&record, "site"), ComponentState::Hidden);
        }
        let elsewhere = web(&["0.0.0.0/0", "::/0", "192.0.2.1/32", "2001:db8::1/128"]);
        press(&elsewhere, &mut Record::new(), &["site"], &off(false)).unwrap();
    }

    #[test]
    fn only_a_loopback_and_an_exact_address_of_this_server_lead_to_it_and_a_wide_network_does_not()
    {
        let here: Vec<IpAddr> = ["10.0.0.5", "2001:db8::5"]
            .iter()
            .map(|address| address.parse().unwrap())
            .collect();
        for (proxy, leads) in [
            ("127.0.0.1/32", true),
            ("127.0.0.0/8", true),
            ("127.1.0.0/16", true),
            ("127.0.0.0/7", false),
            ("::1/128", true),
            ("::/127", false),
            ("::ffff:127.0.0.1/128", true),
            ("10.0.0.5/32", true),
            ("::ffff:10.0.0.5/128", true),
            ("2001:db8::5/128", true),
            ("10.0.0.6/32", false),
            ("10.0.0.5/31", false),
            ("10.0.0.0/8", false),
            ("0.0.0.0/0", false),
            ("2001:db8::/32", false),
            ("::/0", false),
        ] {
            let proxies: [IpNet; 1] = [proxy.parse().unwrap()];
            assert_eq!(leading_here(&proxies, &here).is_some(), leads, "{proxy}");
        }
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
