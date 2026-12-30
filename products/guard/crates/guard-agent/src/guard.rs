use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use ipnet::IpNet;
use keel_guard_rules::foreign::{Conflict, conflicts};
use keel_guard_rules::loaded::{Opened, Phase, Table};
use keel_guard_rules::reach::narrows;
use keel_guard_rules::rules::{Rules, Server, Version, What};
use keel_guard_rules::table::{Entry, Times, Trial, VersionId, absent, confirmed};
use serde::{Deserialize, Serialize};

use crate::dir::Dir;
use crate::entry::{Arrival, Way, is_ssh_proven};
use crate::losses::{Loss, Party, losses};
use crate::refused::Refused;
use crate::store::{Links, ROOT, Store, Why, drop_links};
use crate::system::{Facts, Seat, System};

const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub id: VersionId,
    #[serde(default)]
    pub over: Option<VersionId>,
    pub rules: Rules,
    #[serde(default)]
    pub arrival: Option<Arrival>,
    #[serde(default)]
    pub accept: BTreeSet<Party>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Changed {
    Applied,
    Trial { left: u32 },
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keep {
    pub id: VersionId,
    #[serde(default)]
    pub arrival: Option<Arrival>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub is_loaded: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Running {
    pub(crate) id: VersionId,
    pub(crate) former: Option<VersionId>,
    pub(crate) left: u32,
    pub(crate) opened: Vec<Opened>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stand {
    pub(crate) current: Option<VersionId>,
    pub(crate) trial: Option<Running>,
    pub(crate) dead: Option<Why>,
    pub(crate) rolled_back: Option<(Why, VersionId)>,
    pub(crate) is_loaded: bool,
}

type Linked<'a> = (Option<&'a VersionId>, Option<&'a VersionId>);

#[derive(Debug)]
pub struct Guard<S> {
    pub(crate) system: S,
    pub(crate) always_from: BTreeSet<IpNet>,
    root: PathBuf,
    owner: u32,
    times: Times,
    patience: Duration,
}

impl<S: System> Guard<S> {
    pub fn new(system: S, always_from: BTreeSet<IpNet>) -> Self {
        Self {
            system,
            always_from,
            root: ROOT.into(),
            owner: 0,
            times: Times::default(),
            patience: PATIENCE,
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

    #[must_use]
    pub fn timed(self, times: Times, patience: Duration) -> Self {
        Self {
            times,
            patience,
            ..self
        }
    }

    pub(crate) fn find(&self) -> Result<Option<Store>, Refused> {
        Ok(Store::find(&self.root, self.owner, self.patience)?)
    }

    fn make(&self) -> Result<Store, Refused> {
        if let Some(store) = self.find()? {
            return Ok(store);
        }
        self.no_files()?;
        Ok(Store::make(&self.root, self.owner, self.patience)?)
    }

    pub(crate) fn no_files(&self) -> Result<(), Refused> {
        if self.system.table().map_err(Refused::Unknown)? == Table::Absent {
            return Ok(());
        }
        Err(Refused::Broken(format!(
            "{}: it is gone, and the rules are still in the kernel",
            self.root.display()
        )))
    }

    pub(crate) fn facts(&self) -> Result<Facts, Refused> {
        self.system.facts().map_err(Refused::Unknown)
    }

    pub(crate) fn conflicts(&self) -> Result<BTreeSet<Conflict>, Refused> {
        let signs = self.system.signs().map_err(Refused::Unknown)?;
        let rules = self.system.ruleset().map_err(Refused::Unknown)?;
        conflicts(&rules, signs).map_err(|error| Refused::Unknown(error.to_string()))
    }

    pub(crate) fn stand(&self, store: &Store) -> Result<Stand, Refused> {
        let Links {
            current,
            next,
            rolled_back,
        } = store.links()?;
        let table = self.system.table().map_err(Refused::Unknown)?;
        let is_loaded = match (&current, &table) {
            (None, Table::Absent) => true,
            (Some(current), Table::Loaded { id, phase, .. }) => {
                id == current && *phase == Phase::Confirmed
            }
            _ => false,
        };
        let mut stand = Stand {
            current,
            trial: None,
            dead: None,
            rolled_back,
            is_loaded,
        };
        let Some(next) = next else {
            return Ok(stand);
        };
        match table {
            Table::Loaded {
                id,
                phase: Phase::Trial { left },
                opened,
            } if id == next => {
                stand.trial = Some(Running {
                    id,
                    former: stand.current.clone(),
                    left,
                    opened,
                });
            }
            _ => {
                let why = self.why_dead(store, &next)?;
                stand.dead = Some(why);
                stand.rolled_back = Some((why, next));
            }
        }
        Ok(stand)
    }

    fn why_dead(&self, store: &Store, id: &VersionId) -> Result<Why, Refused> {
        let now = self.system.boot().map_err(Refused::Unknown)?;
        match store.boot(id) {
            Ok(then) if then != now => Ok(Why::Rebooted),
            Ok(_) => Ok(Why::Expired),
            Err(error) => {
                tracing::warn!(%error, "it is not known when a change of the firewall began");
                Ok(Why::Expired)
            }
        }
    }

    pub(crate) fn settle(&self, store: &Store) -> Result<Stand, Refused> {
        let mut stand = self.stand(store)?;
        if stand.trial.is_some() {
            return Ok(stand);
        }
        if stand.dead.is_none() && stand.is_loaded {
            return Ok(stand);
        }
        let current = stand.current.as_ref();
        let dead = stand.dead.zip(stand.rolled_back.as_ref());
        self.switch(store, (current, dead.map(|(_, (_, id))| id)), || {
            if let Some((why, _)) = dead {
                store.set_aside(why)?;
            }
            if !stand.is_loaded {
                self.align(store, (current, None))?;
            }
            Ok(())
        })?;
        stand.is_loaded = true;
        Ok(stand)
    }

    fn switch<T>(
        &self,
        store: &Store,
        before: Linked<'_>,
        job: impl FnOnce() -> Result<T, Refused>,
    ) -> Result<T, Refused> {
        let _gate = store.gate(self.patience)?;
        let links = store.links()?;
        if (links.current.as_ref(), links.next.as_ref()) != before {
            return Err(Refused::Busy);
        }
        job()
    }

    fn load(&self, store: &Store, linked: Linked<'_>, text: &str) -> Result<(), Refused> {
        let loaded = self.system.load(text);
        let links = store.links()?;
        if (links.current.as_ref(), links.next.as_ref()) == linked {
            return loaded.map_err(Refused::NotLoaded);
        }
        if links.current.is_none() {
            self.system.load(&absent()).map_err(Refused::NotLoaded)?;
        }
        Err(Refused::Busy)
    }

    fn align(&self, store: &Store, linked: Linked<'_>) -> Result<(), Refused> {
        let Some(id) = linked.0 else {
            return self.load(store, linked, &absent());
        };
        let loaded = match store.ready(id) {
            Ok(text) if is_of(&text, id) => self.load(store, linked, &text),
            Ok(_) => Err(Refused::NotLoaded(
                "the ready rules are of another version".to_owned(),
            )),
            Err(error) => Err(Refused::NotLoaded(error.to_string())),
        };
        let Err(Refused::NotLoaded(reason)) = loaded else {
            return loaded;
        };
        if let Err(error) = self.proven_system() {
            return Err(Refused::NotLoaded(format!("{reason}; {error}")));
        }
        tracing::warn!(%reason, "the ready rules of the firewall are drawn again");
        let version = store
            .version(id)
            .map_err(|error| Refused::NotLoaded(format!("{reason}; {error}")))?;
        let text = confirmed(id, &version);
        self.load(store, linked, &text)?;
        store.restore_ready(id, &text)?;
        Ok(())
    }

    pub(crate) fn proven_system(&self) -> Result<(), Refused> {
        let release = self
            .system
            .release()
            .map_err(|reason| Refused::System(format!("an unknown system: {reason}")))?;
        if release.is_proven() {
            Ok(())
        } else {
            Err(Refused::System(release.name))
        }
    }

    pub fn change(&self, change: &Change) -> Result<Changed, Refused> {
        self.proven_system()?;
        let store = self.make()?;
        let stand = self.settle(&store)?;
        if let Some(answer) = repeated(&store, &stand, change)? {
            return Ok(answer);
        }
        if stand.current != change.over {
            return Err(Refused::Changed);
        }
        tidy(&store);
        store.ask(&change.id)?;
        let old = match &stand.current {
            Some(id) => Some(store.version(id)?),
            None => None,
        };
        let found = self.conflicts()?;
        if !found.is_empty() {
            return Err(Refused::Conflict(found));
        }
        let facts = self.facts()?;
        let ssh = &facts.ssh;
        if ssh.is_unheard || ssh.is_running && ssh.ports.is_empty() {
            return Err(Refused::SshUnknown);
        }
        let server = facts.server();
        refuse_published(old.as_ref(), &change.rules, &server)?;
        let way = change.arrival.map(|arrival| Way::of(arrival, &facts));
        if way == Some(None) {
            return Err(Refused::PanelUnknown);
        }
        let version = Version::new(
            change.rules.clone(),
            server,
            self.always_from.clone(),
            facts.bridges.uplinks.clone(),
        )?;
        if !narrows(old.as_ref(), &version) {
            self.apply(&store, stand.current.as_ref(), &change.id, &version)?;
            forget(&store);
            return Ok(Changed::Applied);
        }
        let entry = way.flatten().ok_or(Refused::PanelUnknown)?.entry();
        let lost: Vec<Loss> = losses(old.as_ref(), &version, &facts, entry)
            .into_iter()
            .filter(|loss| !change.accept.contains(&loss.who))
            .collect();
        if !lost.is_empty() {
            return Err(Refused::LocksOut(lost));
        }
        self.try_out(&store, &stand, old.as_ref(), &change.id, &version, entry)?;
        forget(&store);
        Ok(Changed::Trial {
            left: self.times.trial.get(),
        })
    }

    pub(crate) fn apply(
        &self,
        store: &Store,
        current: Option<&VersionId>,
        id: &VersionId,
        version: &Version,
    ) -> Result<(), Refused> {
        let boot = self.system.boot().map_err(Refused::Unknown)?;
        let text = confirmed(id, version);
        store.write(id, version, &boot)?;
        self.system.check(&text).map_err(Refused::NotLoaded)?;
        self.switch(store, (current, None), || {
            store.adopt(id)?;
            let loaded = self.load(store, (Some(id), None), &text);
            let Err(Refused::NotLoaded(reason)) = loaded else {
                return loaded;
            };
            let back = match current {
                Some(current) => store.return_to(current),
                None => store.drop_every_link(),
            };
            back.map_err(Refused::from)
                .and_then(|()| self.align(store, (current, None)))
                .map_err(|error| Refused::NotLoaded(format!("{reason}; {error}")))?;
            Err(Refused::NotLoaded(reason))
        })
    }

    fn try_out(
        &self,
        store: &Store,
        stand: &Stand,
        old: Option<&Version>,
        id: &VersionId,
        version: &Version,
        entry: Option<Entry>,
    ) -> Result<(), Refused> {
        let boot = self.system.boot().map_err(Refused::Unknown)?;
        let trial = Trial {
            id,
            old,
            new: version,
            entry,
            times: self.times,
        };
        let trial = trial
            .text()
            .map_err(|error| Refused::NotLoaded(error.to_string()))?;
        store.write(id, version, &boot)?;
        self.system
            .check(&confirmed(id, version))
            .and_then(|()| self.system.check(&trial))
            .map_err(Refused::NotLoaded)?;
        let current = stand.current.as_ref();
        self.switch(store, (current, None), || {
            store.propose(id)?;
            let linked = (current, Some(id));
            let loaded = self.load(store, linked, &trial);
            let Err(Refused::NotLoaded(reason)) = loaded else {
                return loaded;
            };
            self.align(store, linked)
                .and_then(|()| Ok(store.drop_next()?))
                .map_err(|error| Refused::NotLoaded(format!("{reason}; {error}")))?;
            Err(Refused::NotLoaded(reason))
        })
    }

    pub fn keep(&self, keep: &Keep) -> Result<Kept, Refused> {
        let store = self.find()?.ok_or(Refused::NoTrial)?;
        let Some(running) = self.awaited(&store, &keep.id)? else {
            return Ok(Kept { is_loaded: true });
        };
        let arrival = keep.arrival.ok_or(Refused::NoEntry)?;
        let way = Way::of(arrival, &self.facts()?).ok_or(Refused::PanelUnknown)?;
        if way == Way::Tunnel {
            return Err(Refused::NoEntry);
        }
        if !way.is_proven_by(&running.opened) {
            return Err(Refused::NotEntered);
        }
        self.commit(&store, &running)
    }

    pub fn keep_from_seat(
        &self,
        pid: u32,
        agrees: impl FnOnce(&str) -> bool,
    ) -> Result<Kept, Refused> {
        let waiting = {
            let store = self.find()?.ok_or(Refused::NoTrial)?;
            self.settle(&store)?.trial.ok_or(Refused::NoTrial)?.id
        };
        let seat = self.system.seat(pid).map_err(Refused::NoSeat)?;
        if let Seat::Console { terminal } = &seat
            && !agrees(terminal)
        {
            return Err(Refused::NotAgreed);
        }
        let store = self.find()?.ok_or(Refused::NoTrial)?;
        let Some(running) = self.awaited(&store, &waiting)? else {
            return Ok(Kept { is_loaded: true });
        };
        if let Seat::Ssh { peer, port } = seat
            && !is_ssh_proven(
                peer,
                port,
                store.version(&running.id)?.server(),
                &running.opened,
            )
        {
            return Err(Refused::NotEntered);
        }
        self.commit(&store, &running)
    }

    fn awaited(&self, store: &Store, id: &VersionId) -> Result<Option<Running>, Refused> {
        let stand = self.settle(store)?;
        match (stand.trial, stand.rolled_back) {
            (Some(running), _) if running.id == *id => Ok(Some(running)),
            (None, _) if stand.current.as_ref() == Some(id) => Ok(None),
            (None, Some((why, gone))) if gone == *id => Err(Refused::RolledBack(why)),
            _ => Err(Refused::NoTrial),
        }
    }

    fn commit(&self, store: &Store, running: &Running) -> Result<Kept, Refused> {
        let Running { id, former, .. } = running;
        store.version(id)?;
        let is_loaded = self.switch(store, (former.as_ref(), Some(id)), || {
            store.promote()?;
            match self.align(store, (Some(id), None)) {
                Err(Refused::Busy) => Err(Refused::Busy),
                Err(error) => {
                    tracing::error!(%error, "the confirmed rules wait for the watch to load them");
                    Ok(false)
                }
                Ok(()) => Ok(true),
            }
        })?;
        forget(store);
        tidy(store);
        Ok(Kept { is_loaded })
    }

    pub fn revert(&self, id: &VersionId) -> Result<(), Refused> {
        let Some(store) = self.find()? else {
            return Ok(());
        };
        let stand = self.stand(&store)?;
        if let Some(running) = &stand.trial {
            if running.id != *id {
                return Err(Refused::NoTrial);
            }
            let linked = (running.former.as_ref(), Some(&running.id));
            self.switch(&store, linked, || {
                self.align(&store, linked)?;
                Ok(store.set_aside(Why::Reverted)?)
            })?;
            tidy(&store);
            return Ok(());
        }
        let stand = self.settle(&store)?;
        if stand.current.as_ref() == Some(id) {
            return Err(Refused::NoTrial);
        }
        if let Some((why, gone)) = stand.rolled_back
            && gone == *id
        {
            let linked = (stand.current.as_ref(), None);
            self.switch(&store, linked, || Ok(store.dismiss(why)?))?;
        }
        Ok(())
    }

    pub fn off(&self) -> Result<(), Refused> {
        let root = Dir::open_as_it_is(&self.root);
        let found = root.as_ref().ok().and_then(Option::as_ref);
        let gate = found.and_then(|root| match root.gate(self.patience) {
            Ok(gate) => Some(gate),
            Err(error) => {
                tracing::warn!(%error, "the firewall is turned off past the gate");
                None
            }
        });
        let forgotten = found.map_or(Ok(()), drop_links);
        self.system.load(&absent()).map_err(Refused::NotLoaded)?;
        drop(gate);
        forgotten?;
        root?;
        match Store::find(&self.root, self.owner, Duration::ZERO) {
            Ok(Some(store)) => tidy(&store),
            Ok(None) => {}
            Err(error) => tracing::debug!(%error, "the watch sweeps the versions later"),
        }
        Ok(())
    }
}

fn repeated(store: &Store, stand: &Stand, change: &Change) -> Result<Option<Changed>, Refused> {
    let same = |answer| {
        if *store.version(&change.id)?.rules() == change.rules {
            Ok(Some(answer))
        } else {
            Err(Refused::IdTaken)
        }
    };
    if let Some(Running { id, left, .. }) = &stand.trial {
        return if *id == change.id {
            same(Changed::Trial { left: *left })
        } else {
            Err(Refused::Pending {
                id: id.clone(),
                left: *left,
            })
        };
    }
    if stand.current.as_ref() == Some(&change.id) {
        return same(Changed::Applied);
    }
    match &stand.rolled_back {
        Some((why, gone)) if *gone == change.id => Err(Refused::RolledBack(*why)),
        _ => Ok(None),
    }
}

fn refuse_published(old: Option<&Version>, rules: &Rules, server: &Server) -> Result<(), Refused> {
    let former = old.map_or(&[][..], |old| old.rules().as_slice());
    for rule in rules.as_slice() {
        if former.contains(rule) {
            continue;
        }
        let What::Ports { protocol, ports } = &rule.what else {
            continue;
        };
        let taken = server.published.iter().find(|published| {
            published.protocol == *protocol
                && ports
                    .iter()
                    .any(|range| (range.from(), range.to()) == one(published.port.get()))
        });
        if let Some(published) = taken {
            return Err(Refused::Published {
                protocol: published.protocol,
                port: published.port,
            });
        }
    }
    Ok(())
}

fn one(port: u16) -> (u16, u16) {
    (port, port)
}

fn is_of(text: &str, id: &VersionId) -> bool {
    text.contains(&format!("chain version_{} {{", id.as_str()))
}

pub(crate) fn forget(store: &Store) {
    if let Err(error) = store.forget_rolled_back() {
        tracing::warn!(%error, "the word about the former rollback stays");
    }
}

pub(crate) fn tidy(store: &Store) {
    if let Err(error) = store.sweep() {
        tracing::warn!(%error, "a version of the firewall that is not needed stays");
    }
}
