use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io;
use std::time::{Duration, Instant};

use keel::prelude::*;
use rustix::fs::{Mode, OFlags, RenameFlags};

use super::disk::draft::Draft;
use super::power::{TEMPLATE_LIMIT, variables_of};
use super::seed::{self, SeedSources};
use super::{CLASS, disk};
use crate::errors::{ARGS, BUSY, EXISTS, IO, NOT_FOUND, SET, SET_GONE, passing};
use crate::files::{
    GROUP_READS, SEED, VARIABLES, discard, disk_file, erased, folder, kept, moved, names, put,
    regular, removed_if_empty, sync_directory,
};
use crate::images::digest::{Digest, PATTERN};
use crate::ledger::Ledger;
use crate::names::{SET_DROP, SET_MAKE, SET_SWITCH};
use crate::policy::NodePolicy;
use crate::records::{FileSet, MachineRecord, Machines, Wanted};
use crate::spec::{DISKS_LIMIT, MachineSpec};
use crate::volumes::{Storage, failed, qcow2, single};
use crate::{MachineId, Parts};

const ANSWER: Duration = Duration::from_secs(10);
const MEASURING: Duration = Duration::from_secs(1);
const MIB: u64 = 1 << disk::MIB;
const DIGEST: &str = "disks.from.image.digest";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct SetMakeArgs {
    pub operation: Id,
    pub machine: Id,
    pub epoch: i64,
    pub set: Id,
    #[schemars(length(min = 1, max = DISKS_LIMIT))]
    pub disks: Vec<SetDisk>,
    pub variables: Variables,
    pub seed: SeedSources,
    pub sealed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct SetDisk {
    pub disk: Id,
    pub storage: String,
    pub size_mib: u64,
    pub from: DiskFrom,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub enum DiskFrom {
    Image {
        #[schemars(pattern(PATTERN))]
        digest: String,
    },
    Draft {
        operation: Id,
    },
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub enum Variables {
    Fresh,
    Draft { operation: Id },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct SetSwitchArgs {
    pub operation: Id,
    pub machine: Id,
    pub epoch: i64,
    pub spec_rev: i64,
    pub set: Id,
    pub spec: MachineSpec,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct SetSwitched {
    pub written_mib: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct SetDropArgs {
    pub operation: Id,
    pub machine: Id,
    pub epoch: i64,
    pub set: Id,
}

struct Work<'a> {
    parts: &'a Parts,
    policy: &'a NodePolicy,
    jobs: &'a dyn AgentJobs,
    args: &'a SetMakeArgs,
    until: Instant,
}

pub(crate) fn operations(parts: &Parts) -> Vec<AgentOp> {
    let [making, switching, dropping] = std::array::from_fn(|_| parts.clone());
    vec![
        AgentOp::on_object::<SetMakeArgs, ()>(
            SET_MAKE,
            |args| args.machine.to_string(),
            move |scope, args| make(&making, scope, &args),
        ),
        AgentOp::on_object::<SetSwitchArgs, SetSwitched>(
            SET_SWITCH,
            |args| args.machine.to_string(),
            move |scope, args| switch(&switching, scope, &args),
        ),
        AgentOp::on_object::<SetDropArgs, ()>(
            SET_DROP,
            |args| args.machine.to_string(),
            move |scope, args| abandon(&dropping, scope, &args),
        ),
    ]
    .into_iter()
    .map(|op| op.policy(CLASS).answers_within(ANSWER))
    .collect()
}

fn make(parts: &Parts, scope: &dyn AgentScope, args: &SetMakeArgs) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    Ledger::of(&policy, &parts.at_work).once(args.operation, SET_MAKE, args, || {
        args.valid(&policy)?;
        let id = MachineId::from(args.machine);
        let record = Machines::of(&policy).current(id, args.epoch)?;
        disk::owned(&record)?;
        let seed = args.seed.checked(args.sealed, &record.spec.interfaces)?;
        off(parts, &policy, id)?;
        let mut storages = BTreeMap::new();
        for disk in &args.disks {
            if let Entry::Vacant(place) = storages.entry(disk.storage.as_str()) {
                let storage = Storage::open(&policy, &disk.storage)?;
                disk::agreed(&storage, &record)?;
                place.insert(storage);
            }
        }
        args.drafts().try_for_each(|draft| no_set(&policy, draft))?;
        begin(parts, &policy, &record, &storages, args)?;
        let work = Work {
            parts,
            policy: &policy,
            jobs: scope.jobs(),
            args,
            until: Instant::now() + parts.disk.patience,
        };
        for disk in &args.disks {
            work.disk(&storages[disk.storage.as_str()], disk)?;
        }
        let first = &storages[args.disks[0].storage.as_str()];
        work.variables(first)?;
        work.tidy_the_drafts(&storages)?;
        work.folder(first)
            .and_then(|dir| put(&dir, SEED, &seed, GROUP_READS))
            .map_err(|error| failed(&error))
    })
}

fn begin(
    parts: &Parts,
    policy: &NodePolicy,
    record: &MachineRecord,
    storages: &BTreeMap<&str, Storage>,
    args: &SetMakeArgs,
) -> Result<(), AgentOpError> {
    if record.ran_with(args.set) {
        return Err(in_use());
    }
    match record.making {
        Some(making) if making == args.set => return Ok(()),
        Some(_) => return Err(another()),
        None => {}
    }
    for storage in disk::opened(policy, |_| true)? {
        disk::agreed(&storage, record)?;
    }
    disk::clear(parts, policy, record, args.operation);
    let machines = Machines::of(policy);
    let mut record = machines.current(MachineId::from(record.id), record.epoch)?;
    if !record.has_room() {
        return Err(AgentOpError::new(
            BUSY,
            "the node still has as many former sets of the machine as its record takes, and they go to the trash first",
        ));
    }
    let name = args.set.to_string();
    let mut works = Vec::new();
    for storage in storages.values() {
        let work = storage.work().map_err(|error| failed(&error))?;
        let left = folder(&work, name.as_str()).and_then(|dir| match dir {
            Some(dir) => names(&dir),
            None => Ok(Vec::new()),
        });
        if !left.map_err(|error| failed(&error))?.is_empty() {
            return Err(unnamed());
        }
        works.push(work);
    }
    for work in &works {
        kept(work, &name, Mode::RWXU).map_err(|error| failed(&error))?;
    }
    record.making = Some(args.set);
    machines.keep(&record)
}

fn switch(
    parts: &Parts,
    scope: &dyn AgentScope,
    args: &SetSwitchArgs,
) -> Result<SetSwitched, AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    Ledger::of(&policy, &parts.at_work).once(args.operation, SET_SWITCH, args, || {
        let record = Machines::of(&policy).current(MachineId::from(args.machine), args.epoch)?;
        disk::owned(&record)?;
        let record = if record.set == args.set {
            record.has_applied(args.spec_rev, &args.spec)?;
            record
        } else {
            switched(parts, &policy, &record, args)?
        };
        finished(parts, &policy, &record, args.operation)
    })
}

fn switched(
    parts: &Parts,
    policy: &NodePolicy,
    record: &MachineRecord,
    args: &SetSwitchArgs,
) -> Result<MachineRecord, AgentOpError> {
    let set = record
        .unfinished()
        .filter(|set| set.id() == args.set)
        .ok_or_else(|| gone("the node is not making this set for the machine"))?;
    args.spec.valid()?;
    args.spec.fits(policy)?;
    let wanted = Wanted {
        epoch: args.epoch,
        spec_rev: args.spec_rev,
        spec: &args.spec,
        boot_id: parts.facts.boot_id(),
    };
    let next = record.switched_to(set, wanted)?;
    let first = seed::beside(&next)?;
    off(parts, policy, MachineId::from(record.id))?;
    let storages = disk::storages(policy, record)?;
    let mut held = Vec::new();
    let mut places = Vec::new();
    let mut found = BTreeSet::new();
    let mut whole = false;
    for storage in &storages {
        disk::agreed(storage, record)?;
        let machine = storage.machine(record.id);
        let former = machine.set(record.files()).found();
        if let Some(dir) = former.map_err(|error| failed(&error))? {
            held.extend(disk::claims(parts, &dir)?);
        }
        let Some(dir) = prepared(storage, record, set)? else {
            continue;
        };
        held.extend(disk::claims(parts, &dir)?);
        found.extend(disk::laid(storage, &dir)?);
        let seed = regular(&dir, SEED, OFlags::RDONLY);
        whole |= seed.map_err(|error| failed(&error))?.is_some();
        places.push((storage, dir));
    }
    if !whole || found != disk::expected(&args.spec) {
        return Err(gone(
            "the set was not made to the end, or its disks are not those of the description",
        ));
    }
    beside_the_first(&places, first).map_err(|error| failed(&error))?;
    for (storage, _) in places {
        storage
            .work()
            .and_then(|work| storage.machine(record.id).set(set).enter(&work))
            .map_err(|error| failed(&error))?;
    }
    Machines::of(policy).keep(&next)?;
    drop(held);
    Ok(next)
}

fn beside_the_first(places: &[(&Storage, File)], first: &str) -> io::Result<()> {
    let of_the_first = places.iter().find(|(storage, _)| storage.name() == first);
    let (_, beside) = of_the_first
        .ok_or_else(|| io::Error::other("the set has no folder beside the first disk"))?;
    for (storage, dir) in places {
        if storage.name() == first {
            continue;
        }
        for name in [VARIABLES, SEED] {
            let Some(file) = single(dir, name, OFlags::RDONLY)? else {
                continue;
            };
            if regular(beside, name, OFlags::RDONLY)?.is_none() {
                put(beside, name, &variables_of(file)?, GROUP_READS)?;
            }
            discard(dir, name)?;
        }
    }
    Ok(())
}

fn finished(
    parts: &Parts,
    policy: &NodePolicy,
    record: &MachineRecord,
    number: Id,
) -> Result<SetSwitched, AgentOpError> {
    let carried = (number, parts.disk.patience);
    let finish = || -> Result<SetSwitched, AgentOpError> {
        disk::note(policy, record)?;
        disk::sound(policy, record)?;
        let storages = disk::storages(policy, record)?;
        for set in record.outgoing() {
            disk::carry_off(parts, policy, &storages, record, set, carried)?;
        }
        let mut bytes = 0;
        for storage in &storages {
            let thrown = storage.thrown(record.id, number, MEASURING);
            bytes += thrown.map_err(|error| failed(&error))?;
        }
        Ok(SetSwitched {
            written_mib: bytes.div_ceil(MIB),
        })
    };
    finish().map_err(|error| {
        if passing(error.key()) {
            return error;
        }
        AgentOpError::new(
            IO,
            format!(
                "the machine is switched to the set, and what is left of it is not done yet: {}",
                error.detail()
            ),
        )
    })
}

fn abandon(parts: &Parts, scope: &dyn AgentScope, args: &SetDropArgs) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    let ledger = Ledger::of(&policy, &parts.at_work);
    ledger.once(args.operation, SET_DROP, args, || {
        let machines = Machines::of(&policy);
        let mut record = machines.current(MachineId::from(args.machine), args.epoch)?;
        if record.ran_with(args.set) {
            return Err(in_use());
        }
        let storages = disk::storages(&policy, &record)?;
        let Some(set) = record.unfinished() else {
            vacant(&storages, args.set)?;
            return ended(&ledger, args.set);
        };
        if set.id() != args.set {
            return Err(another());
        }
        let mut held = Vec::new();
        for storage in &storages {
            disk::agreed(storage, &record)?;
            let dir = storage.machine(record.id).set(set).found();
            if let Some(dir) = dir.map_err(|error| failed(&error))? {
                held.extend(disk::claims(parts, &dir)?);
            }
        }
        for storage in &storages {
            left(parts, scope, storage, &record)?;
            let machine = storage.machine(record.id);
            let erased = machine.set(set).erase();
            erased.map_err(|error| failed(&error))?;
        }
        drop(held);
        ended(&ledger, args.set)?;
        record.making = None;
        machines.keep(&record)
    })
}

pub(super) fn ended(ledger: &Ledger<'_>, set: Id) -> Result<(), AgentOpError> {
    let refusal = gone("the set was dropped, and another one is made under a new number");
    ledger.close(set, SET_MAKE, &refusal)
}

pub(super) fn left(
    parts: &Parts,
    scope: &dyn AgentScope,
    storage: &Storage,
    record: &MachineRecord,
) -> Result<(), AgentOpError> {
    let Some(set) = record.unfinished() else {
        return Ok(());
    };
    Draft::of(storage, scope.jobs(), parts.disk.patience, set.id()).tidy()?;
    storage
        .work()
        .and_then(|work| erased(&work, &set.to_string()))
        .map_err(|error| failed(&error))
}

fn vacant(storages: &[Storage], set: Id) -> Result<(), AgentOpError> {
    for storage in storages {
        let removed = storage
            .work()
            .and_then(|work| removed_if_empty(&work, &set.to_string()));
        if !removed.map_err(|error| failed(&error))? {
            return Err(unnamed());
        }
    }
    Ok(())
}

fn prepared(
    storage: &Storage,
    record: &MachineRecord,
    set: FileSet,
) -> Result<Option<File>, AgentOpError> {
    let waiting = storage
        .work()
        .and_then(|work| folder(&work, set.to_string()))
        .map_err(|error| failed(&error))?;
    let entered = storage.machine(record.id).set(set).found();
    match (waiting, entered.map_err(|error| failed(&error))?) {
        (Some(_), Some(_)) => Err(gone("a storage has the set in two places")),
        (waiting, entered) => Ok(waiting.or(entered)),
    }
}

fn off(parts: &Parts, policy: &NodePolicy, id: MachineId) -> Result<(), AgentOpError> {
    if disk::active((parts.hypervisor)(policy).as_ref(), id)? {
        return Err(AgentOpError::new(
            EXISTS,
            "the machine is not powered off, and only such a machine gets another set of files",
        ));
    }
    Ok(())
}

impl SetMakeArgs {
    fn valid(&self, policy: &NodePolicy) -> Result<(), AgentOpError> {
        rule(
            self.set == self.operation,
            "set: a set has the number of the call that makes it",
        )?;
        rule(
            (1..=DISKS_LIMIT).contains(&self.disks.len()),
            "disks: 1 to 16 are expected",
        )?;
        let mut known = BTreeSet::new();
        rule(
            self.disks.iter().all(|disk| known.insert(disk.disk)),
            "disks: every disk has an id of its own",
        )?;
        rule(
            self.drafts().all(|draft| draft != self.set),
            "draft: a set is not made of itself",
        )?;
        for disk in &self.disks {
            policy.fits_disk(disk.size_mib)?;
            policy.storage(&disk.storage)?;
            if let DiskFrom::Image { digest } = &disk.from {
                Digest::of(DIGEST, digest)?;
            }
        }
        Ok(())
    }

    fn drafts(&self) -> impl Iterator<Item = Id> {
        let of_disks = self.disks.iter().filter_map(|disk| match disk.from {
            DiskFrom::Draft { operation } => Some(operation),
            DiskFrom::Image { .. } | DiskFrom::Empty => None,
        });
        let of_variables = match self.variables {
            Variables::Draft { operation } => Some(operation),
            Variables::Fresh => None,
        };
        of_disks.chain(of_variables)
    }
}

impl Work<'_> {
    fn disk(&self, storage: &Storage, wanted: &SetDisk) -> Result<(), AgentOpError> {
        let dir = self.folder(storage).map_err(|error| failed(&error))?;
        let name = disk_file(wanted.disk);
        let bytes = wanted.size_mib << disk::MIB;
        let left = self.until.saturating_duration_since(Instant::now());
        let draft = Draft::of(storage, self.jobs, left, self.args.set);
        let ready = single(&dir, &name, OFlags::RDONLY).map_err(|error| failed(&error))?;
        let (source, flags) = match (ready, &wanted.from) {
            (Some(ready), _) => (Some(ready), RenameFlags::empty()),
            (None, DiskFrom::Draft { operation }) => {
                let taken = self.taken(storage, *operation, &dir, &name, |disk| {
                    disk::claimed(self.parts, disk)?;
                    self.reached(disk, bytes).map(drop)
                })?;
                (Some(taken), RenameFlags::empty())
            }
            (None, DiskFrom::Image { digest }) => {
                let image = storage.image(&Digest::of(DIGEST, digest)?)?;
                (Some(image), RenameFlags::NOREPLACE)
            }
            (None, DiskFrom::Empty) => (None, RenameFlags::NOREPLACE),
        };
        if flags.is_empty()
            && let Some(disk) = &source
            && self.reached(disk, bytes)?
        {
            sync_directory(&dir).map_err(|error| failed(&error))?;
            return draft.tidy_after(self.args.machine, wanted.disk);
        }
        let whose = (self.args.machine, wanted.disk);
        let made = disk::shaped(self.parts, &draft, whose, source.as_ref(), bytes)?;
        draft
            .publish(&made, &dir, &name, flags)
            .map_err(|error| failed(&error))?;
        draft.tidy()
    }

    fn variables(&self, storage: &Storage) -> Result<(), AgentOpError> {
        let Variables::Draft { operation } = self.args.variables else {
            return Ok(());
        };
        let dir = self.folder(storage).map_err(|error| failed(&error))?;
        let ready = single(&dir, VARIABLES, OFlags::RDONLY).map_err(|error| failed(&error))?;
        if ready.is_some() {
            return sync_directory(&dir).map_err(|error| failed(&error));
        }
        let taken = self.taken(storage, operation, &dir, VARIABLES, |file| {
            let length = file.metadata().map_err(|error| failed(&error))?.len();
            if (1..=TEMPLATE_LIMIT).contains(&length) {
                return Ok(());
            }
            Err(AgentOpError::new(
                IO,
                format!("the UEFI variables of the draft are empty or over {TEMPLATE_LIMIT} bytes"),
            ))
        });
        taken.map(drop)
    }

    fn taken(
        &self,
        storage: &Storage,
        number: Id,
        onto: &File,
        name: &str,
        fits: impl FnOnce(&File) -> Result<(), AgentOpError>,
    ) -> Result<File, AgentOpError> {
        let absent = || AgentOpError::new(NOT_FOUND, "the storage has no such draft");
        let from = storage
            .work()
            .and_then(|work| folder(&work, number.to_string()))
            .map_err(|error| failed(&error))?
            .ok_or_else(absent)?;
        let found = single(&from, name, OFlags::RDWR)
            .map_err(|error| failed(&error))?
            .ok_or_else(absent)?;
        fits(&found)?;
        no_set(self.policy, number)?;
        moved(&found, &from, name, onto).map_err(|error| failed(&error))?;
        Ok(found)
    }

    fn reached(&self, disk: &File, bytes: u64) -> Result<bool, AgentOpError> {
        let size = qcow2::size(disk).map_err(|error| failed(&error))?;
        if size > bytes {
            return Err(disk::shrink());
        }
        Ok(size == bytes)
    }

    fn folder(&self, storage: &Storage) -> io::Result<File> {
        kept(&storage.work()?, &self.args.set.to_string(), Mode::RWXU)
    }

    fn tidy_the_drafts(&self, storages: &BTreeMap<&str, Storage>) -> Result<(), AgentOpError> {
        for storage in storages.values() {
            let work = storage.work().map_err(|error| failed(&error))?;
            for draft in self.args.drafts() {
                removed_if_empty(&work, &draft.to_string()).map_err(|error| failed(&error))?;
            }
        }
        Ok(())
    }
}

fn no_set(policy: &NodePolicy, draft: Id) -> Result<(), AgentOpError> {
    rule(
        !Machines::of(policy).has_set(draft)?,
        "draft: a machine of the node has a set of files under this number, and that is no draft",
    )
}

fn rule(kept: bool, broken: &str) -> Result<(), AgentOpError> {
    if kept {
        Ok(())
    } else {
        Err(AgentOpError::new(ARGS, broken))
    }
}

fn gone(why: &str) -> AgentOpError {
    AgentOpError::new(SET_GONE, why)
}

fn another() -> AgentOpError {
    AgentOpError::new(
        SET,
        "the node is making another set of files for the machine, and that one is switched to or dropped first",
    )
}

fn in_use() -> AgentOpError {
    AgentOpError::new(
        EXISTS,
        "the machine runs with this set of files or has run with it before, and it is neither made again nor dropped",
    )
}

fn unnamed() -> AgentOpError {
    AgentOpError::new(
        NOT_FOUND,
        "a storage has files under the number of this set and the record of the machine does not name it, so they are left alone",
    )
}

#[cfg(all(test, feature = "testing"))]
mod tests;
