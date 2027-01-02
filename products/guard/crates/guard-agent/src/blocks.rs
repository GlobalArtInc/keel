use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ipnet::IpNet;
use keel_guard_rules::blocks::{
    Block, Drawing, Loaded, Ports, Service, Settings, absent, contains, emptied, lifted, network_of,
};
use keel_guard_rules::jails;
use keel_guard_rules::refusal::Refusal;
use keel_guard_rules::rules::ADDRESSES_LIMIT;
use serde::{Deserialize, Serialize};

use crate::dir::{Dir, hold};
use crate::entry::{Arrival, Way};
use crate::look::{WayIn, way_in};
use crate::machine::Machine;
use crate::refused::Refused;
use crate::store::StoreError;
use crate::system::{Facts, System};
use crate::watchman::{Unready, missing};

const ROOT: &str = "/var/lib/keel-guard-blocks";
const LOCK: &str = "lock";
const TABLE_LOCK: &str = "table.lock";
const STATE: &str = "state.json";
const FORMAT: u32 = 1;
const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct Blocks {
    machine: Machine,
    root: PathBuf,
    owner: u32,
}

#[derive(Clone, Debug, Default)]
pub struct TurnOn {
    pub arrival: Option<Arrival>,
    pub allow: Vec<IpNet>,
    pub settings: Option<Settings>,
    pub always_from: BTreeSet<IpNet>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    Done,
    Own,
    Allowed,
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlocksState {
    Off,
    On,
    Stopped,
    Foreign,
}

#[derive(Clone, Debug)]
pub struct BlocksLook {
    pub state: BlocksState,
    pub is_on: bool,
    pub is_installed: bool,
    pub files: Vec<String>,
    pub services: Vec<Service>,
    pub unready: Vec<Unready>,
    pub settings: Settings,
    pub way: WayIn,
    pub blocked: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub total: usize,
    pub rows: Vec<Block>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Person,
    Policy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedRow {
    pub network: IpNet,
    pub note: String,
    pub source: Source,
    pub is_yours: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    format: u32,
    is_on: bool,
    is_stale: bool,
    was_running: bool,
    settings: Settings,
    allowed: BTreeMap<IpNet, String>,
    always_from: BTreeSet<IpNet>,
    ports: Ports,
}

impl Saved {
    fn new(was_running: bool) -> Self {
        Self {
            format: FORMAT,
            is_on: true,
            is_stale: true,
            was_running,
            settings: Settings::default(),
            allowed: BTreeMap::new(),
            always_from: BTreeSet::new(),
            ports: Ports::new(),
        }
    }

    fn every_allowed(&self) -> BTreeSet<IpNet> {
        let named = self.allowed.keys().chain(&self.always_from);
        named.copied().collect()
    }

    fn admit(&mut self, network: IpNet, note: Option<String>) -> Result<(), Refused> {
        let known = self.allowed.entry(network).or_default();
        *known = note.unwrap_or_else(|| std::mem::take(known));
        if self.allowed.len() > ADDRESSES_LIMIT {
            return Err(Refusal::TooManyAddresses.into());
        }
        Ok(())
    }

    fn drawn(&self, blocks: &[Block]) -> String {
        self.with_drawing(|drawing| drawing.text(blocks))
    }

    fn with_drawing<T>(&self, look: impl FnOnce(&Drawing<'_>) -> T) -> T {
        look(&Drawing {
            ports: &self.ports,
            allowed: &self.every_allowed(),
            term: self.settings.term(),
        })
    }
}

fn read(dir: &Dir) -> Result<Option<Saved>, Refused> {
    if !dir.names()?.iter().any(|name| name == STATE) {
        return Ok(None);
    }
    let path = dir.path_of(STATE);
    let saved: Saved = serde_json::from_str(&dir.read(STATE)?)
        .map_err(|error| StoreError::broken(&path, error.to_string()))?;
    if saved.format != FORMAT {
        return Err(StoreError::broken(&path, "it was written by another version").into());
    }
    Ok(Some(saved))
}

fn write(dir: &Dir, saved: &Saved) -> Result<(), Refused> {
    let text = serde_json::to_string(saved).map_err(|error| Refused::Disk(error.to_string()))?;
    Ok(dir.replace(STATE, &text)?)
}

fn held(dir: &Dir, name: &str) -> Result<File, Refused> {
    let lock = dir.lock_file(name)?;
    hold(&lock, &dir.path_of(name), PATIENCE)?;
    if dir.still_holds(name, &lock)? {
        Ok(lock)
    } else {
        Err(Refused::Busy)
    }
}

fn now() -> Result<u64, Refused> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map(|now| now.as_secs())
        .map_err(|error| Refused::Unknown(error.to_string()))
}

impl Blocks {
    pub fn new(machine: Machine) -> Self {
        Self {
            machine,
            root: ROOT.into(),
            owner: 0,
        }
    }

    #[must_use]
    pub fn at(self, root: impl Into<PathBuf>, owner: u32) -> Self {
        Self {
            root: root.into(),
            owner,
            ..self
        }
    }

    fn find(&self) -> Result<Option<(Dir, Saved)>, Refused> {
        let Some(dir) = Dir::open(&self.root, self.owner)? else {
            return Ok(None);
        };
        let saved = read(&dir)?.filter(|saved| saved.is_on);
        Ok(saved.map(|saved| (dir, saved)))
    }

    fn facts(&self) -> Result<Facts, Refused> {
        self.machine.facts().map_err(Refused::Unknown)
    }

    fn ready(&self, facts: &Facts) -> Result<Ports, Refused> {
        let services = self.machine.services(facts).map_err(Refused::Unknown)?;
        Ok(services.ready)
    }

    fn loaded(&self) -> Result<Vec<Block>, Refused> {
        let loaded = self.machine.blocks().map_err(Refused::Unknown)?;
        Ok(loaded.map(|loaded| loaded.blocks).unwrap_or_default())
    }

    pub fn on(&self, ask: TurnOn) -> Result<(), Refused> {
        let release = self.machine.release().map_err(Refused::System)?;
        if !release.is_proven() {
            return Err(Refused::System(release.name));
        }
        if !self.machine.has_fail2ban() {
            return Err(Refused::BlocksAbsent);
        }
        let foreign = self.machine.foreign_settings().map_err(Refused::Unknown)?;
        if !foreign.is_empty() {
            return Err(Refused::BlocksForeign(foreign));
        }
        let facts = self.facts()?;
        let entry = match ask.arrival.map(|arrival| Way::of(arrival, &facts)) {
            Some(None) => return Err(Refused::PanelUnknown),
            Some(Some(way)) => way.entry(),
            None => None,
        };
        let dir = Dir::ensure(&self.root, self.owner)?;
        let _alone = held(&dir, LOCK)?;
        let mut before = read(&dir)?;
        if let Some(left) = before.take_if(|saved| !saved.is_on) {
            self.take_down(&dir, left)?;
        }
        let was_on = before.is_some();
        let mut saved = match before {
            Some(saved) => saved,
            None => Saved::new(self.machine.is_watching().map_err(Refused::Unknown)?),
        };
        saved.always_from = ask.always_from;
        saved.settings = ask.settings.unwrap_or(saved.settings);
        for network in ask.allow {
            saved.admit(network, None)?;
        }
        if let Some(entry) = entry {
            let network = network_of(entry.address);
            if !contains(&saved.every_allowed(), &network) {
                saved.admit(network, None)?;
            }
        }
        if saved.every_allowed().is_empty() {
            return Err(Refused::BlocksNoEntry);
        }
        saved.ports = self.ready(&facts)?;
        if saved.ports.is_empty() {
            return Err(Refused::BlocksNothing);
        }
        saved.is_stale = true;
        let settled = self.settle(&dir, saved.clone(), true).map(drop);
        if settled.is_err()
            && !was_on
            && let Err(error) = self.take_down(&dir, saved)
        {
            tracing::error!(%error, "the protection from guessing did not turn on and is not taken down");
        }
        settled
    }

    fn settle(&self, dir: &Dir, mut saved: Saved, starts: bool) -> Result<bool, Refused> {
        let machine = &self.machine;
        let files = jails::files(saved.settings, &saved.ports, &saved.every_allowed());
        for (place, text) in &files {
            let found = machine.read(&place.path()).map_err(Refused::Unknown)?;
            saved.is_stale |= found.as_ref() != Some(text);
        }
        self.align(dir, &mut saved)?;
        let is_watching = machine.is_watching().map_err(Refused::Unknown)?;
        let will_watch = is_watching || starts;
        if saved.is_stale {
            for (place, text) in &files {
                machine.put(*place, text)?;
            }
            let done = match is_watching {
                true => machine.read_again(),
                false if starts => machine.start_watching(),
                false => Ok(()),
            };
            done.map_err(Refused::BlocksStopped)?;
            if will_watch {
                machine.until_watching(&saved.ports)?;
            }
            saved.is_stale = false;
            write(dir, &saved)?;
        }
        Ok(will_watch)
    }

    fn align(&self, dir: &Dir, saved: &mut Saved) -> Result<(), Refused> {
        let _gate = held(dir, TABLE_LOCK)?;
        let loaded = self.machine.blocks().map_err(Refused::Unknown)?;
        saved.is_stale |= !loaded.as_ref().is_some_and(Loaded::is_whole);
        if read(dir)?.as_ref() != Some(saved) {
            write(dir, saved)?;
        }
        let is_same = |drawing: &Drawing<'_>| loaded.as_ref().is_some_and(|it| drawing.is_in(it));
        if saved.with_drawing(is_same) {
            return Ok(());
        }
        let blocks = loaded.map(|loaded| loaded.blocks).unwrap_or_default();
        let drawn = self.machine.load(&saved.drawn(&blocks));
        drawn.map_err(Refused::NotLoaded)
    }

    pub fn off(&self) -> Result<(), Refused> {
        let Some(dir) = Dir::open(&self.root, self.owner)? else {
            return Ok(());
        };
        let _alone = held(&dir, LOCK)?;
        let saved = match read(&dir) {
            Ok(Some(saved)) => saved,
            Ok(None) => return Ok(()),
            Err(Refused::Broken(reason)) => {
                tracing::warn!(%reason, "the protection from guessing is turned off without its state");
                Saved::new(false)
            }
            Err(refused) => return Err(refused),
        };
        self.take_down(&dir, saved)
    }

    fn take_down(&self, dir: &Dir, saved: Saved) -> Result<(), Refused> {
        let was_running = saved.was_running;
        let machine = &self.machine;
        {
            let _gate = held(dir, TABLE_LOCK)?;
            let is_on = false;
            write(dir, &Saved { is_on, ..saved })?;
            machine.load(&absent()).map_err(Refused::NotLoaded)?;
        }
        let is_watching =
            machine.has_fail2ban() && machine.is_watching().map_err(Refused::Unknown)?;
        if is_watching && let Err(error) = machine.client(&["unban", "--all"]) {
            tracing::warn!(%error, "fail2ban does not forget what it has blocked");
        }
        for place in jails::places() {
            machine.take_away(place)?;
        }
        if was_running && is_watching {
            machine.read_again().map_err(Refused::BlocksStopped)?;
        } else if machine.has_fail2ban() && !was_running {
            machine.stop_watching().map_err(Refused::BlocksStopped)?;
        }
        dir.unlink(STATE)?;
        Ok(dir.sync()?)
    }

    fn change(&self, edit: impl FnOnce(&mut Saved) -> Result<(), Refused>) -> Result<(), Refused> {
        let dir = Dir::open(&self.root, self.owner)?.ok_or(Refused::BlocksOff)?;
        let _alone = held(&dir, LOCK)?;
        let saved = read(&dir)?.filter(|saved| saved.is_on);
        let mut saved = saved.ok_or(Refused::BlocksOff)?;
        edit(&mut saved)?;
        saved.ports = self.ready(&self.facts()?)?;
        self.settle(&dir, saved, false).map(drop)
    }

    pub fn tune(&self, settings: Settings) -> Result<(), Refused> {
        self.change(|saved| {
            saved.settings = settings;
            Ok(())
        })
    }

    pub fn allow(&self, network: IpNet, note: String) -> Result<(), Refused> {
        self.change(|saved| saved.admit(network, Some(note)))?;
        for service in Service::EVERY {
            self.forget(service, &network)?;
        }
        Ok(())
    }

    pub fn disallow(&self, network: IpNet) -> Result<(), Refused> {
        self.change(|saved| {
            if saved.allowed.remove(&network).is_none() && saved.always_from.contains(&network) {
                return Err(Refused::BlocksFixed(network));
            }
            Ok(())
        })
    }

    fn forget(&self, service: Service, network: &IpNet) -> Result<(), Refused> {
        let machine = &self.machine;
        if !machine.is_watching().map_err(Refused::Unknown)? {
            return Ok(());
        }
        let jail = jails::jail_of(service);
        let jails = machine.jails().map_err(Refused::BlocksStopped)?;
        if jails.contains(&jail) {
            let args = ["set", &jail, "unbanip", &network.to_string()];
            machine.client(&args).map_err(Refused::BlocksStopped)?;
        }
        Ok(())
    }

    pub fn unblock(&self, service: Service, network: IpNet) -> Result<(), Refused> {
        if network != network_of(network.addr()) {
            return Err(Refusal::NotNetwork.into());
        }
        let Some((dir, _)) = self.find()? else {
            return Ok(());
        };
        let forgotten = self.forget(service, &network);
        self.lift(&dir, |block| {
            (block.service, block.network) == (service, network)
        })?;
        forgotten
    }

    pub fn expired(&self, service: Service, address: Option<IpAddr>) -> Result<(), Refused> {
        let Some(dir) = Dir::open(&self.root, self.owner)? else {
            return Ok(());
        };
        let Some(address) = address.map(|address| address.to_canonical()) else {
            let _gate = held(&dir, TABLE_LOCK)?;
            return match self.machine.blocks().map_err(Refused::Unknown)? {
                Some(_) => {
                    let emptied = self.machine.load(&emptied(service));
                    emptied.map_err(Refused::NotLoaded)
                }
                None => Ok(()),
            };
        };
        self.lift(&dir, |block| {
            block.service == service && block.last == address
        })
    }

    fn lift(&self, dir: &Dir, is_lifted: impl Fn(&Block) -> bool) -> Result<(), Refused> {
        let _gate = held(dir, TABLE_LOCK)?;
        let blocks = self.loaded()?;
        let found = blocks.iter().filter(|block| is_lifted(block));
        let text: String = found
            .map(|block| lifted(block.service, &block.network))
            .collect();
        if text.is_empty() {
            return Ok(());
        }
        self.machine.load(&text).map_err(Refused::NotLoaded)
    }

    pub fn block(
        &self,
        service: Service,
        address: IpAddr,
        attempts: Option<u32>,
        since: Option<u64>,
    ) -> Result<Blocked, Refused> {
        let address = address.to_canonical();
        let dir = Dir::open(&self.root, self.owner)?.ok_or(Refused::BlocksOff)?;
        let _gate = held(&dir, TABLE_LOCK)?;
        let saved = read(&dir)?.filter(|saved| saved.is_on);
        let saved = saved.ok_or(Refused::BlocksOff)?;
        if !saved.ports.contains_key(&service) {
            return Err(Refused::BlocksNothing);
        }
        if address.is_loopback()
            || address.is_unspecified()
            || address.is_multicast()
            || self
                .machine
                .has_address(address)
                .map_err(Refused::Unknown)?
        {
            return Ok(Blocked::Own);
        }
        if contains(&saved.every_allowed(), &address.into()) {
            return Ok(Blocked::Allowed);
        }
        let now = now()?;
        let since = since.filter(|since| *since <= now).unwrap_or(now);
        let passed = u32::try_from(now - since).unwrap_or(u32::MAX);
        let left = saved.settings.term().saturating_sub(passed);
        if left == 0 {
            return Ok(Blocked::Ended);
        }
        let network = network_of(address);
        let block = Block {
            service,
            network,
            left,
            attempts,
            since,
            last: address,
        };
        if let Err(reason) = self.machine.load(&block.added()) {
            let loaded = self.machine.blocks().map_err(Refused::Unknown)?;
            if loaded.is_some() {
                return Err(Refused::NotLoaded(reason));
            }
            let drawn = self.machine.load(&saved.drawn(&[block]));
            drawn.map_err(Refused::NotLoaded)?;
        }
        Ok(Blocked::Done)
    }

    pub fn tend(&self, always_from: Option<BTreeSet<IpNet>>) -> Result<(), Refused> {
        let Some(dir) = Dir::open(&self.root, self.owner)? else {
            return Ok(());
        };
        if read(&dir)?.is_none() {
            return Ok(());
        }
        let _alone = held(&dir, LOCK)?;
        match read(&dir)? {
            None => Ok(()),
            Some(saved) if !saved.is_on => self.take_down(&dir, saved),
            Some(mut saved) => {
                saved.always_from = always_from.unwrap_or(saved.always_from);
                saved.ports = self.ready(&self.facts()?)?;
                match self.settle(&dir, saved, false)? {
                    true => Ok(()),
                    false => Err(Refused::BlocksStopped("it does not run".to_owned())),
                }
            }
        }
    }

    pub fn look(&self, arrival: Option<Arrival>) -> Result<BlocksLook, Refused> {
        let machine = &self.machine;
        let saved = self.find()?.map(|(_, saved)| saved);
        let facts = self.facts()?;
        let services = machine.services(&facts).map_err(Refused::Unknown)?;
        let files = machine.foreign_settings().map_err(Refused::Unknown)?;
        let is_installed = machine.has_fail2ban();
        let state = match &saved {
            _ if !files.is_empty() => BlocksState::Foreign,
            None => BlocksState::Off,
            Some(saved) if is_installed && self.is_watched(saved)? => BlocksState::On,
            Some(_) => BlocksState::Stopped,
        };
        Ok(BlocksLook {
            state,
            is_on: saved.is_some(),
            is_installed,
            files,
            services: services.ready.into_keys().collect(),
            unready: services.unready,
            way: way_in(arrival.and_then(|arrival| Way::of(arrival, &facts))),
            blocked: match &saved {
                Some(_) => self.loaded()?.len(),
                None => 0,
            },
            settings: saved.map(|saved| saved.settings).unwrap_or_default(),
        })
    }

    fn is_watched(&self, saved: &Saved) -> Result<bool, Refused> {
        if !self.machine.is_watching().map_err(Refused::Unknown)? {
            return Ok(false);
        }
        Ok(match self.machine.jails() {
            Ok(jails) => missing(&saved.ports, &jails).is_none(),
            Err(reason) => {
                tracing::warn!(%reason, "fail2ban runs and does not answer");
                false
            }
        })
    }

    pub fn list(&self, search: &str, from: usize, size: usize) -> Result<Listed, Refused> {
        let mut rows = match self.find()? {
            Some(_) => self.loaded()?,
            None => Vec::new(),
        };
        let search = search.trim().to_lowercase();
        match search.parse::<IpAddr>() {
            Ok(address) => rows.retain(|row| row.network.contains(&address.to_canonical())),
            Err(_) => rows.retain(|row| row.shown().contains(&search)),
        }
        rows.sort_unstable_by_key(|row| (std::cmp::Reverse(row.since), row.network, row.service));
        Ok(Listed {
            total: rows.len(),
            rows: rows.into_iter().skip(from).take(size).collect(),
        })
    }

    pub fn allowed(&self, arrival: Option<Arrival>) -> Result<Vec<AllowedRow>, Refused> {
        let Some((_, saved)) = self.find()? else {
            return Ok(Vec::new());
        };
        let yours = match arrival {
            Some(arrival) => Way::of(arrival, &self.facts()?).and_then(Way::entry),
            None => None,
        };
        let row = |network: IpNet, note: &str, source| AllowedRow {
            network,
            note: note.to_owned(),
            source,
            is_yours: yours.is_some_and(|entry| network.contains(&entry.address)),
        };
        let by_policy = saved.always_from.iter();
        let by_policy = by_policy.map(|network| row(*network, "", Source::Policy));
        let named = saved.allowed.iter();
        let named = named.map(|(network, note)| row(*network, note, Source::Person));
        Ok(named.chain(by_policy).collect())
    }
}
