pub(super) mod draft;
mod live;

use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use keel::prelude::*;
use rustix::fs::{OFlags, RenameFlags};

use self::draft::{Draft, Origin, Print, drafts};
use super::CLASS;
use crate::errors::{ARGS, BUSY, EPOCH, EXISTS, FILES, IO, NOT_FOUND, SHRINK, passing};
use crate::files::{MachineFile, beside_the_note, disk_file, disks, regular, sync_directory};
use crate::hypervisor::{Hypervisor, HypervisorError};
use crate::images::digest::{Digest, PATTERN};
use crate::ledger::Ledger;
use crate::names::{DISK_CREATE, DISK_GROW, DISK_TRASH, DISK_USAGE, STORAGE_PREPARE};
use crate::policy::NodePolicy;
use crate::records::{FileSet, MachineRecord, Machines, Ownership};
use crate::spec::{DiskSpec, MachineSpec};
use crate::volumes::{Budget, NoVolumes, Storage, failed, qcow2, single};
use crate::{MachineId, Parts};

pub use crate::volumes::{MachineUsage, StorageUsage, Volumes};

const ANSWER: Duration = Duration::from_secs(10);
const PATIENCE: Duration = Duration::from_secs(3);
const MEASURING: Duration = Duration::from_secs(3);
const SWEEPING: Duration = Duration::from_millis(500);
const SWEPT: usize = 4096;
pub(super) const MIB: u32 = 20;

#[derive(Clone)]
pub struct Ports {
    pub volumes: Arc<dyn Volumes>,
    pub patience: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct StorageArgs {
    pub storage: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct DiskCreateArgs {
    pub operation: Id,
    pub machine: Id,
    pub epoch: i64,
    pub disk: Id,
    pub from: DiskSource,
    pub size_mib: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub enum DiskSource {
    Image {
        #[schemars(pattern(PATTERN))]
        digest: String,
    },
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct DiskGrowArgs {
    pub operation: Id,
    pub machine: Id,
    pub epoch: i64,
    pub disk: Id,
    pub size_mib: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct DiskTrashArgs {
    pub operation: Id,
    pub machine: Id,
    pub epoch: i64,
    pub disk: Option<Id>,
}

pub(super) type Laid = BTreeSet<(String, String, Option<u64>)>;

struct Work<'a> {
    parts: &'a Parts,
    jobs: &'a dyn AgentJobs,
    storage: Storage,
    record: &'a MachineRecord,
    disk: Id,
    bytes: u64,
}

impl Ports {
    pub fn of_host() -> Self {
        #[cfg(target_os = "linux")]
        let volumes = Arc::new(crate::volumes::LinuxVolumes);
        #[cfg(not(target_os = "linux"))]
        let volumes = Arc::new(NoVolumes);
        Self {
            volumes,
            ..Self::default()
        }
    }
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            volumes: Arc::new(NoVolumes),
            patience: PATIENCE,
        }
    }
}

pub(crate) fn operations(parts: &Parts) -> Vec<AgentOp> {
    let [preparing, creating, growing, discarding] = std::array::from_fn(|_| parts.clone());
    let storage = |args: &StorageArgs| args.storage.clone();
    vec![
        AgentOp::on_object::<StorageArgs, ()>(STORAGE_PREPARE, storage, move |scope, args| {
            let policy = NodePolicy::of(scope)?;
            Storage::prepare(preparing.disk.volumes.as_ref(), &policy, &args.storage)
        }),
        AgentOp::on_object::<DiskCreateArgs, ()>(
            DISK_CREATE,
            |args| args.machine.to_string(),
            move |scope, args| create(&creating, scope, &args),
        ),
        AgentOp::on_object::<DiskGrowArgs, ()>(
            DISK_GROW,
            |args| args.machine.to_string(),
            move |scope, args| grow(&growing, scope, &args),
        ),
        AgentOp::on_object::<DiskTrashArgs, ()>(
            DISK_TRASH,
            |args| args.machine.to_string(),
            move |scope, args| trash(&discarding, scope, &args),
        ),
        AgentOp::on_object::<StorageArgs, StorageUsage>(DISK_USAGE, storage, move |scope, args| {
            usage(scope, &args)
        }),
    ]
    .into_iter()
    .map(|op| op.policy(CLASS).answers_within(ANSWER))
    .collect()
}

pub fn path(
    policy: &NodePolicy,
    record: &MachineRecord,
    disk: Id,
) -> Result<PathBuf, AgentOpError> {
    let storage = Storage::open(policy, &described(record, disk)?.storage)?;
    Ok(file(&storage, record, disk).path())
}

pub(super) fn sound(
    policy: &NodePolicy,
    record: &MachineRecord,
) -> Result<Vec<PathBuf>, AgentOpError> {
    let sound = |disk: &DiskSpec| {
        let storage = Storage::open(policy, &disk.storage)?;
        let disk = file(&storage, record, disk.id);
        let (_, found) = there(&disk, OFlags::RDONLY)?;
        qcow2::size(&found).map_err(|error| failed(&error))?;
        Ok(disk.path())
    };
    record.spec.disks.iter().map(sound).collect()
}

fn create(
    parts: &Parts,
    scope: &dyn AgentScope,
    args: &DiskCreateArgs,
) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    Ledger::of(&policy, &parts.at_work).once(args.operation, DISK_CREATE, args, || {
        let id = MachineId::from(args.machine);
        let record = Machines::of(&policy).current(id, args.epoch)?;
        let work = Work::of(parts, scope, &policy, &record, args.disk, args.size_mib)?;
        work.within(args.operation, |draft| {
            owned(&record)?;
            recorded(&record, args)?;
            work.create(&args.from, draft)
        })?;
        clear(parts, &policy, &record, args.operation);
        Ok(())
    })
}

fn grow(parts: &Parts, scope: &dyn AgentScope, args: &DiskGrowArgs) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    Ledger::of(&policy, &parts.at_work).once(args.operation, DISK_GROW, args, || {
        let id = MachineId::from(args.machine);
        let record = Machines::of(&policy).current(id, args.epoch)?;
        let work = Work::of(parts, scope, &policy, &record, args.disk, args.size_mib)?;
        let hypervisor = (parts.hypervisor)(&policy);
        work.within(args.operation, |draft| {
            owned(&record)?;
            if active(hypervisor.as_ref(), id)? {
                work.grow_live(hypervisor.as_ref(), id)
            } else {
                work.grow_off(hypervisor.as_ref(), id, draft)
            }
        })?;
        clear(parts, &policy, &record, args.operation);
        Ok(())
    })
}

fn trash(parts: &Parts, scope: &dyn AgentScope, args: &DiskTrashArgs) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    Ledger::of(&policy, &parts.at_work).once(args.operation, DISK_TRASH, args, || {
        let id = MachineId::from(args.machine);
        let machines = Machines::of(&policy);
        if machines.known(id)?.is_none() {
            return gone(&policy, args.machine);
        }
        let record = machines.current(id, args.epoch)?;
        if active((parts.hypervisor)(&policy).as_ref(), id)? {
            return Err(AgentOpError::new(
                EXISTS,
                "the machine is not powered off, and only the disks of such a machine are thrown away",
            ));
        }
        let storages = searched(&policy, &record, args.disk)?;
        for storage in &storages {
            storage.sweep(Budget::of(SWEPT, SWEEPING));
        }
        let Some(disk) = args.disk else {
            return discard_machine(parts, scope, &storages, args);
        };
        for storage in &storages {
            tidied(parts, scope, storage, args.machine, args.disk)?;
            discard_disk(parts, storage, &file(storage, &record, disk), args)?;
        }
        clear(parts, &policy, &record, args.operation);
        Ok(())
    })
}

fn usage(scope: &dyn AgentScope, args: &StorageArgs) -> Result<StorageUsage, AgentOpError> {
    let storage = Storage::open(&NodePolicy::of(scope)?, &args.storage)?;
    storage.sweep(Budget::of(SWEPT, SWEEPING));
    storage.usage(MEASURING)
}

impl<'a> Work<'a> {
    fn of(
        parts: &'a Parts,
        scope: &'a dyn AgentScope,
        policy: &NodePolicy,
        record: &'a MachineRecord,
        disk: Id,
        size_mib: u64,
    ) -> Result<Self, AgentOpError> {
        let storage = &described(record, disk)?.storage;
        policy.fits_disk(size_mib)?;
        let storage = Storage::open(policy, storage)?;
        storage.sweep(Budget::of(SWEPT, SWEEPING));
        Ok(Self {
            parts,
            jobs: scope.jobs(),
            storage,
            record,
            disk,
            bytes: size_mib << MIB,
        })
    }

    fn within(
        &self,
        number: Id,
        act: impl FnOnce(&Draft<'_>) -> Result<(), AgentOpError>,
    ) -> Result<(), AgentOpError> {
        let draft = Draft::of(&self.storage, self.jobs, self.parts.disk.patience, number);
        let outcome = act(&draft);
        match &outcome {
            Ok(()) => draft.tidy(),
            Err(error) if passing(error.key()) => outcome,
            Err(_) => {
                if let Err(left) = draft.tidy() {
                    tracing::warn!(%number, error = %left, "the draft of a disk that was not made stays");
                }
                outcome
            }
        }
    }

    fn create(&self, from: &DiskSource, draft: &Draft<'_>) -> Result<(), AgentOpError> {
        agreed(&self.storage, self.record)?;
        let file = self.file();
        let folder = file.folder();
        if let Some(dir) = folder.found().map_err(|error| failed(&error))?
            && let Some(disk) =
                single(&dir, file.name(), OFlags::RDONLY).map_err(|error| failed(&error))?
        {
            return if qcow2::size(&disk).map_err(|error| failed(&error))? == self.bytes {
                sync_directory(&dir).map_err(|error| failed(&error))
            } else {
                Err(AgentOpError::new(
                    EXISTS,
                    "the machine has this disk already, and its size is another",
                ))
            };
        }
        let image = match from {
            DiskSource::Image { digest } => {
                let digest = Digest::of("from.image.digest", digest)?;
                Some(self.storage.image(&digest)?)
            }
            DiskSource::Empty => None,
        };
        let made = self.shaped(draft, image.as_ref())?;
        noted(&self.storage, self.record)?;
        let dir = folder.made().map_err(|error| failed(&error))?;
        draft
            .publish(&made, &dir, file.name(), RenameFlags::NOREPLACE)
            .map_err(|error| failed(&error))
    }

    fn grow_live(&self, hypervisor: &dyn Hypervisor, id: MachineId) -> Result<(), AgentOpError> {
        let file = self.file();
        let (_, disk) = there(&file, OFlags::RDONLY)?;
        if self.reached(&disk)? {
            return Ok(());
        }
        let description = hypervisor.description(id, true).map_err(live::refused)?;
        let target = live::target(&description, &file.path()).ok_or_else(|| {
            AgentOpError::new(
                NOT_FOUND,
                "the machine runs without this disk, which joins it at its next start",
            )
        })?;
        live::settled(hypervisor.resize_disk(id, &target, self.bytes), || {
            self.reached(&disk)
        })
    }

    fn grow_off(
        &self,
        hypervisor: &dyn Hypervisor,
        id: MachineId,
        draft: &Draft<'_>,
    ) -> Result<(), AgentOpError> {
        let file = self.file();
        let (dir, disk) = there(&file, OFlags::RDWR)?;
        claimed(self.parts, &disk)?;
        if self.reached(&disk)? {
            return sync_directory(&dir).map_err(|error| failed(&error));
        }
        let before = Print::of(&disk).map_err(|error| failed(&error))?;
        let grown = self.shaped(draft, Some(&disk))?;
        let after = Print::of(&disk).map_err(|error| failed(&error))?;
        if before != after || active(hypervisor, id)? {
            return Err(AgentOpError::new(
                BUSY,
                "the machine was started or its disk written while a bigger one was made",
            ));
        }
        draft
            .publish(&grown, &dir, file.name(), RenameFlags::empty())
            .map_err(|error| failed(&error))
    }

    fn shaped(&self, draft: &Draft<'_>, source: Option<&File>) -> Result<File, AgentOpError> {
        shaped(
            self.parts,
            draft,
            (self.record.id, self.disk),
            source,
            self.bytes,
        )
    }

    fn file(&self) -> MachineFile<'_> {
        file(&self.storage, self.record, self.disk)
    }

    fn reached(&self, disk: &File) -> Result<bool, AgentOpError> {
        let size = qcow2::size(disk).map_err(|error| failed(&error))?;
        if size > self.bytes {
            return Err(shrink());
        }
        Ok(size == self.bytes)
    }
}

pub(super) fn shaped(
    parts: &Parts,
    draft: &Draft<'_>,
    (machine, disk): (Id, Id),
    source: Option<&File>,
    bytes: u64,
) -> Result<File, AgentOpError> {
    let boot = parts.facts.boot_id();
    let origin = Origin::of(machine, disk, boot, source).map_err(|error| failed(&error))?;
    draft.shaped(parts.disk.volumes.as_ref(), &origin, source, bytes)
}

fn file<'a>(storage: &'a Storage, record: &MachineRecord, disk: Id) -> MachineFile<'a> {
    storage.machine(record.id).disk(record.files(), disk)
}

fn there(disk: &MachineFile<'_>, access: OFlags) -> Result<(File, File), AgentOpError> {
    let found = disk.folder().found().and_then(|dir| match dir {
        Some(dir) => Ok(single(&dir, disk.name(), access)?.map(|found| (dir, found))),
        None => Ok(None),
    });
    found
        .map_err(|error| failed(&error))?
        .ok_or_else(|| AgentOpError::new(NOT_FOUND, "the storage has no such disk"))
}

pub(super) fn shrink() -> AgentOpError {
    AgentOpError::new(
        SHRINK,
        "the disk is bigger than that, and no disk is made smaller",
    )
}

pub(super) fn owned(record: &MachineRecord) -> Result<(), AgentOpError> {
    match record.ownership {
        Ownership::Owned => Ok(()),
        Ownership::Quarantined => Err(AgentOpError::new(
            EPOCH,
            format!(
                "the machine was given up under the epoch {}, and its disks stay as they are until it is put under a newer one",
                record.epoch
            ),
        )),
    }
}

fn recorded(record: &MachineRecord, args: &DiskCreateArgs) -> Result<(), AgentOpError> {
    let size_mib = described(record, args.disk)?.size_mib;
    if size_mib == args.size_mib {
        return Ok(());
    }
    Err(AgentOpError::new(
        ARGS,
        format!("sizeMib: the record of the machine gives this disk {size_mib}"),
    ))
}

fn searched(
    policy: &NodePolicy,
    record: &MachineRecord,
    disk: Option<Id>,
) -> Result<Vec<Storage>, AgentOpError> {
    match disk.map(|disk| described(record, disk)) {
        None => storages(policy, record),
        Some(Ok(disk)) if offered(policy, record.id, &disk.storage) => {
            Ok(vec![Storage::open(policy, &disk.storage)?])
        }
        Some(Ok(_)) => Ok(Vec::new()),
        Some(Err(_)) => opened(policy, |_| true),
    }
}

pub(super) fn storages(
    policy: &NodePolicy,
    record: &MachineRecord,
) -> Result<Vec<Storage>, AgentOpError> {
    let disks = record.spec.disks.iter();
    let mut named: BTreeSet<&str> = disks.map(|disk| disk.storage.as_str()).collect();
    named.retain(|name| offered(policy, record.id, name));
    let anywhere = record.every().len() > 1;
    opened(policy, |name| anywhere || named.contains(name))
}

fn offered(policy: &NodePolicy, machine: Id, storage: &str) -> bool {
    let offered = policy.storages.contains_key(storage);
    if !offered {
        tracing::warn!(
            %machine,
            storage,
            "the policy does not name a storage of a machine any more, and what lies there is left alone"
        );
    }
    offered
}

pub(super) fn opened(
    policy: &NodePolicy,
    needed: impl Fn(&str) -> bool,
) -> Result<Vec<Storage>, AgentOpError> {
    let mut opened = Vec::new();
    for name in policy.storages.keys() {
        match Storage::open(policy, name) {
            Ok(storage) => opened.push(storage),
            Err(error) if needed(name) => return Err(error),
            Err(error) => {
                tracing::warn!(storage = name, %error, "whether a machine left disks in a storage it no longer names is not known");
            }
        }
    }
    Ok(opened)
}

fn gone(policy: &NodePolicy, machine: Id) -> Result<(), AgentOpError> {
    for storage in opened(policy, |_| true)? {
        let left = storage
            .machine(machine)
            .found()
            .map_err(|error| failed(&error))?;
        if left.is_some() {
            return Err(AgentOpError::new(
                NOT_FOUND,
                "the node has disks of the machine and no record of it, so they are left alone",
            ));
        }
    }
    Ok(())
}

pub(super) fn tidied(
    parts: &Parts,
    scope: &dyn AgentScope,
    storage: &Storage,
    machine: Id,
    disk: Option<Id>,
) -> Result<(), AgentOpError> {
    for draft in drafts(storage, scope.jobs(), parts.disk.patience, machine, disk)? {
        draft.tidy()?;
    }
    Ok(())
}

pub(super) fn vacated(storage: &Storage, record: &MachineRecord) -> Result<(), AgentOpError> {
    without_snapshots(storage, record.id)?;
    let sets = storage.machine(record.id).sets();
    for (_, dir) in sets.map_err(|error| failed(&error))? {
        if !disks(&dir).map_err(|error| failed(&error))?.is_empty() {
            return Err(AgentOpError::new(
                EXISTS,
                "the machine has disks in a storage of the node, and they go to the trash before it is forgotten",
            ));
        }
    }
    Ok(())
}

fn without_snapshots(storage: &Storage, machine: Id) -> Result<(), AgentOpError> {
    let snapshots = storage.machine(machine).has_snapshots();
    if snapshots.map_err(|error| failed(&error))? {
        return Err(AgentOpError::new(
            EXISTS,
            "the machine has snapshots in a storage of the node, and they go before the rest of it",
        ));
    }
    Ok(())
}

pub(super) fn adopted(
    policy: &NodePolicy,
    machine: Id,
    spec: &MachineSpec,
) -> Result<Id, AgentOpError> {
    let named = |name: &str| spec.disks.iter().any(|disk| disk.storage == name);
    let mut noted = None;
    let mut found = BTreeSet::new();
    for storage in opened(policy, named)? {
        let folder = storage.machine(machine);
        if folder.is_empty().map_err(|error| failed(&error))? {
            continue;
        }
        let set = folder
            .noted()
            .map_err(|error| failed(&error))?
            .ok_or_else(|| {
                unfit("a storage does not say which of its sets the machine runs with")
            })?;
        if *noted.get_or_insert(set) != set {
            return Err(unfit("two storages name different sets"));
        }
        let mut sets = folder.sets().map_err(|error| failed(&error))?;
        sets.retain(|(known, _)| *known == set);
        for (_, dir) in &sets {
            found.extend(laid(&storage, dir)?);
        }
    }
    let Some(set) = noted else {
        return Ok(machine);
    };
    if found == expected(spec) {
        Ok(set)
    } else {
        Err(unfit(
            "the disks of the set are not those of the description",
        ))
    }
}

pub(super) fn laid(storage: &Storage, dir: &File) -> Result<Laid, AgentOpError> {
    let mut found = Laid::new();
    for name in disks(dir).map_err(|error| failed(&error))? {
        let disk = single(dir, &name, OFlags::RDONLY).map_err(|error| failed(&error))?;
        let bytes = disk.as_ref().map(qcow2::size).transpose();
        let bytes = bytes.map_err(|error| failed(&error))?;
        found.insert((storage.name().to_owned(), name, bytes));
    }
    Ok(found)
}

pub(super) fn expected(spec: &MachineSpec) -> Laid {
    let described = spec.disks.iter().map(|disk| {
        let bytes = disk.size_mib << MIB;
        (disk.storage.clone(), disk_file(disk.id), Some(bytes))
    });
    described.collect()
}

fn unfit(why: &str) -> AgentOpError {
    AgentOpError::new(
        FILES,
        format!(
            "the node has files of the machine and no record of it, and they stay as they are: {why}"
        ),
    )
}

pub(super) fn agreeing(
    policy: &NodePolicy,
    known: &MachineRecord,
    spec: &MachineSpec,
) -> Result<(), AgentOpError> {
    let disks = known.spec.disks.iter().chain(&spec.disks);
    let named: BTreeSet<&str> = disks.map(|disk| disk.storage.as_str()).collect();
    for name in named {
        match Storage::open(policy, name).and_then(|storage| agreed(&storage, known)) {
            Ok(()) => {}
            Err(error) if error.key() == FILES => return Err(error),
            Err(error) => {
                tracing::warn!(machine = %known.id, storage = name, %error, "which set of files a storage says the machine runs with is not known");
            }
        }
    }
    Ok(())
}

pub(super) fn note(policy: &NodePolicy, record: &MachineRecord) -> Result<(), AgentOpError> {
    let disks = record.spec.disks.iter();
    let named: BTreeSet<&str> = disks.map(|disk| disk.storage.as_str()).collect();
    for name in named {
        noted(&Storage::open(policy, name)?, record)?;
    }
    Ok(())
}

pub(super) fn agreed(storage: &Storage, record: &MachineRecord) -> Result<(), AgentOpError> {
    told(storage.machine(record.id).agrees(record))
}

fn noted(storage: &Storage, record: &MachineRecord) -> Result<(), AgentOpError> {
    told(storage.machine(record.id).note(record))
}

fn told(agrees: io::Result<bool>) -> Result<(), AgentOpError> {
    if agrees.map_err(|error| failed(&error))? {
        return Ok(());
    }
    Err(AgentOpError::new(
        FILES,
        "a storage says that the machine runs with a set of files its record has never run with: the record may be an old one, and both stay as they are",
    ))
}

pub(super) fn clear(parts: &Parts, policy: &NodePolicy, record: &MachineRecord, number: Id) {
    let outgoing = record.outgoing();
    if outgoing.is_empty() {
        return;
    }
    let storages = match sound(policy, record).and_then(|_| storages(policy, record)) {
        Ok(storages) => storages,
        Err(error) => {
            tracing::warn!(machine = %record.id, %error, "the retired sets of a machine stay, since the disks it runs with are not all in sight");
            return;
        }
    };
    for set in outgoing {
        let carried = (number, Duration::ZERO);
        if let Err(error) = carry_off(parts, policy, &storages, record, set, carried) {
            tracing::warn!(machine = %record.id, %set, %error, "a retired set of a machine stays");
        }
    }
}

pub(super) fn carry_off(
    parts: &Parts,
    policy: &NodePolicy,
    storages: &[Storage],
    record: &MachineRecord,
    set: FileSet,
    (number, patience): (Id, Duration),
) -> Result<(), AgentOpError> {
    let mut held = Vec::new();
    for storage in storages {
        agreed(storage, record)?;
        let dir = storage.machine(record.id).set(set).found();
        if let Some(dir) = dir.map_err(|error| failed(&error))? {
            held.extend(claims(parts, &dir)?);
        }
    }
    for storage in storages {
        let machine = storage.machine(record.id);
        let Some(dir) = machine.found().map_err(|error| failed(&error))? else {
            storage.settled().map_err(|error| failed(&error))?;
            continue;
        };
        noted(storage, record)?;
        let there = machine.set(set).found().map_err(|error| failed(&error))?;
        if there.is_none() {
            sync_directory(&dir)
                .and_then(|()| storage.settled())
                .map_err(|error| failed(&error))?;
            continue;
        }
        let trash = storage.trash(patience)?;
        machine.seed(set).remove()?;
        trash
            .take(record.id, number, &dir, &set.to_string())
            .map_err(|error| failed(&error))?;
    }
    drop(held);
    Machines::of(policy).let_go(MachineId::from(record.id), set)
}

fn discard_machine(
    parts: &Parts,
    scope: &dyn AgentScope,
    storages: &[Storage],
    args: &DiskTrashArgs,
) -> Result<(), AgentOpError> {
    let mut held = Vec::new();
    for storage in storages {
        without_snapshots(storage, args.machine)?;
        let sets = storage.machine(args.machine).sets();
        for (_, dir) in sets.map_err(|error| failed(&error))? {
            held.extend(claims(parts, &dir)?);
        }
    }
    for storage in storages {
        tidied(parts, scope, storage, args.machine, None)?;
    }
    let mut outcome = Ok(());
    for storage in storages {
        let discarded = discard_folder(parts, storage, args.machine, args.operation);
        if let Err(error) = &discarded {
            tracing::warn!(machine = %args.machine, storage = storage.name(), %error, "the folder of a machine that is thrown away stays");
        }
        outcome = outcome.and(discarded);
    }
    drop(held);
    outcome
}

fn discard_disk(
    parts: &Parts,
    storage: &Storage,
    disk: &MachineFile<'_>,
    args: &DiskTrashArgs,
) -> Result<(), AgentOpError> {
    let folder = disk.folder().found().map_err(|error| failed(&error))?;
    let Some(dir) = folder else {
        return storage.settled().map_err(|error| failed(&error));
    };
    let found = regular(&dir, disk.name(), OFlags::RDWR).map_err(|error| failed(&error))?;
    let Some(held) = found else {
        return sync_directory(&dir)
            .and_then(|()| storage.settled())
            .map_err(|error| failed(&error));
    };
    claimed(parts, &held)?;
    storage
        .trash(parts.disk.patience)?
        .take(args.machine, args.operation, &dir, disk.name())
        .map_err(|error| failed(&error))
}

fn discard_folder(
    parts: &Parts,
    storage: &Storage,
    machine: Id,
    number: Id,
) -> Result<(), AgentOpError> {
    let folder = storage.machine(machine);
    let Some(dir) = folder.found().map_err(|error| failed(&error))? else {
        return storage.settled().map_err(|error| failed(&error));
    };
    if folder.remove_bare().map_err(|error| failed(&error))? {
        return storage.settled().map_err(|error| failed(&error));
    }
    let trash = storage.trash(parts.disk.patience)?;
    let taken = trash.taken(machine, number);
    let Some(taken) = taken.map_err(|error| failed(&error))? else {
        return folder
            .without_seeds()
            .and_then(|()| trash.take_folder(machine, number, &dir))
            .map_err(|error| failed(&error));
    };
    let left = beside_the_note(&dir).map_err(|error| failed(&error))?;
    let before = beside_the_note(&taken).map_err(|error| failed(&error))?;
    if !left.is_disjoint(&before) {
        return Err(AgentOpError::new(
            EXISTS,
            "the trash has files of the machine under the number of this call already, and others of the same names were made since: they go there under a new number",
        ));
    }
    folder.without_seeds().map_err(|error| failed(&error))?;
    for name in &left {
        let moved = trash.take(machine, number, &dir, name);
        moved.map_err(|error| failed(&error))?;
    }
    if folder.remove_bare().map_err(|error| failed(&error))? {
        storage.settled().map_err(|error| failed(&error))
    } else {
        Err(AgentOpError::new(
            IO,
            "something came into the folder of the machine while it was thrown away",
        ))
    }
}

pub(super) fn claims(parts: &Parts, set: &File) -> Result<Vec<File>, AgentOpError> {
    let mut held = Vec::new();
    for name in disks(set).map_err(|error| failed(&error))? {
        let disk = regular(set, name.as_str(), OFlags::RDWR).map_err(|error| failed(&error))?;
        held.extend(disk);
    }
    for disk in &held {
        claimed(parts, disk)?;
    }
    Ok(held)
}

pub(super) fn claimed(parts: &Parts, disk: &File) -> Result<(), AgentOpError> {
    match parts.disk.volumes.claim(disk) {
        Ok(true) => Ok(()),
        Ok(false) => Err(AgentOpError::new(
            BUSY,
            "a process of the node still has the disk open",
        )),
        Err(error) => Err(failed(&error)),
    }
}

pub(super) fn active(hypervisor: &dyn Hypervisor, id: MachineId) -> Result<bool, AgentOpError> {
    match hypervisor.domain(id) {
        Ok(domain) => Ok(domain.state.active()),
        Err(HypervisorError::Missing) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn described(record: &MachineRecord, disk: Id) -> Result<&DiskSpec, AgentOpError> {
    record
        .spec
        .disks
        .iter()
        .find(|known| known.id == disk)
        .ok_or_else(|| AgentOpError::new(NOT_FOUND, "the record of the machine has no such disk"))
}

#[cfg(all(test, target_os = "linux", feature = "testing"))]
mod stand;
#[cfg(all(test, feature = "testing"))]
mod tests;
