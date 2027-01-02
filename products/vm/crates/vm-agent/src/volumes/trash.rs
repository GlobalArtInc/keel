use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs::{File, FileTimes};
use std::io;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use keel::prelude::*;
use rustix::fs::{AtFlags, Dir, FileType, FlockOperation, Mode, RenameFlags};
use rustix::io::Errno;
use rustix::path::Arg;

use super::{Storage, TRASH, failed, listed};
use crate::errors::BUSY;
use crate::files::{INTO_THE_TRASH, MACHINES, folder, kept, number, power, sync_directory};

const KEPT: Duration = Duration::from_secs(24 * 60 * 60);
const GOING: &str = ".going-";
const NESTED: &str = "nested";
const AT_ONCE: usize = 256;
const BELOW: usize = 2;
const TRIED_EVERY: Duration = Duration::from_millis(20);
const BLOCK: u64 = 512;
const MIB: u64 = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct StorageUsage {
    pub total_mib: u64,
    pub free_mib: u64,
    pub used_mib: u64,
    pub trash_mib: u64,
    pub images_mib: u64,
    pub work_mib: u64,
    pub machines: Vec<MachineUsage>,
    pub whole: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct MachineUsage {
    pub machine: Id,
    pub disks_mib: u64,
    pub trash_mib: u64,
}

pub(crate) struct Budget {
    files: usize,
    until: Instant,
}

pub(crate) struct Trash<'a> {
    storage: &'a Storage,
    dir: File,
}

struct Measure {
    until: Instant,
    whole: bool,
}

impl Budget {
    pub(crate) fn of(files: usize, time: Duration) -> Self {
        Self {
            files,
            until: Instant::now() + time,
        }
    }

    fn spent(&self) -> bool {
        self.files == 0 || Instant::now() >= self.until
    }

    fn spend(&mut self) -> bool {
        let left = !self.spent();
        self.files = self.files.saturating_sub(1);
        left
    }
}

impl Drop for Trash<'_> {
    fn drop(&mut self) {
        if let Err(error) = rustix::fs::flock(&self.dir, FlockOperation::Unlock) {
            tracing::warn!(%error, "the trash of a storage is not let go until nothing has it open");
        }
    }
}

impl Trash<'_> {
    pub(crate) fn taken(&self, machine: Id, number: Id) -> io::Result<Option<File>> {
        folder(&self.dir, entry(machine, number))
    }

    pub(crate) fn take_folder(&self, machine: Id, number: Id, dir: &File) -> io::Result<()> {
        let machines = self.storage.part(MACHINES)?;
        dated(dir)?;
        sync_directory(dir)?;
        self.storage.with_room(|| {
            power::step(INTO_THE_TRASH)?;
            Ok(rustix::fs::renameat_with(
                &machines,
                machine.to_string(),
                &self.dir,
                entry(machine, number),
                RenameFlags::NOREPLACE,
            )?)
        })?;
        sync_directory(&self.dir)?;
        sync_directory(&machines)
    }

    pub(crate) fn take(&self, machine: Id, number: Id, dir: &File, name: &str) -> io::Result<()> {
        let taken = self.storage.with_room(|| {
            let taken = kept(&self.dir, &entry(machine, number), Mode::RWXU)?;
            dated(&taken)?;
            power::step(INTO_THE_TRASH)?;
            rustix::fs::renameat_with(dir, name, &taken, name, RenameFlags::NOREPLACE)?;
            Ok(taken)
        })?;
        sync_directory(&taken)?;
        sync_directory(&self.dir)?;
        sync_directory(dir)
    }

    fn expire(&self, budget: &mut Budget) -> io::Result<()> {
        while self.looked_through(budget)? {}
        Ok(())
    }

    fn looked_through(&self, budget: &mut Budget) -> io::Result<bool> {
        let mut apart = false;
        for name in listed(&self.dir)? {
            let name = name?;
            if budget.spent() {
                return Ok(false);
            }
            match self.expired(&name).and_then(|going| match going {
                Some(going) => self.empty(&going, budget),
                None => Ok(false),
            }) {
                Ok(put) => apart |= put,
                Err(error) => {
                    tracing::warn!(name, %error, "a folder in the trash stays longer than it is to");
                }
            }
        }
        Ok(apart)
    }

    fn expired(&self, name: &str) -> io::Result<Option<String>> {
        if name.starts_with(GOING) {
            return Ok(Some(name.to_owned()));
        }
        let own = name
            .split_once('-')
            .is_some_and(|(machine, taken)| [machine, taken].iter().all(|id| number(id).is_some()));
        if !own {
            return Ok(None);
        }
        let Some(dir) = folder(&self.dir, name)? else {
            return Ok(None);
        };
        let since = dir.metadata()?.modified()?;
        if !SystemTime::now()
            .duration_since(since)
            .is_ok_and(|age| age >= KEPT)
        {
            return Ok(None);
        }
        let going = format!("{GOING}{name}");
        self.renamed(&self.dir, name, &going)?;
        Ok(Some(going))
    }

    fn empty(&self, going: &str, budget: &mut Budget) -> io::Result<bool> {
        let Some(dir) = folder(&self.dir, going)? else {
            return Ok(false);
        };
        let mut apart = false;
        loop {
            let names = some(&dir)?;
            if names.is_empty() {
                break;
            }
            for name in names {
                if !budget.spend() {
                    return Ok(apart);
                }
                apart |= self.put_apart(&dir, &name, owner(going))?;
            }
        }
        match rustix::fs::unlinkat(&self.dir, going, AtFlags::REMOVEDIR) {
            Ok(()) | Err(Errno::NOENT) => Ok(apart),
            Err(error) => Err(error.into()),
        }
    }

    fn put_apart(&self, dir: &File, name: &CString, machine: &str) -> io::Result<bool> {
        match rustix::fs::unlinkat(dir, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(false),
            Err(Errno::ISDIR | Errno::PERM) => {
                let apart = format!("{GOING}{machine}-{NESTED}-{}", Id::generate());
                self.renamed(dir, name, &apart).map(|()| true)
            }
            Err(error) => Err(error.into()),
        }
    }

    fn renamed(&self, from: &File, name: impl Arg + Copy, onto: &str) -> io::Result<()> {
        self.storage.with_room(|| {
            power::step(INTO_THE_TRASH)?;
            Ok(rustix::fs::renameat_with(
                from,
                name,
                &self.dir,
                onto,
                RenameFlags::NOREPLACE,
            )?)
        })
    }
}

impl Storage {
    pub(crate) fn trash(&self, patience: Duration) -> Result<Trash<'_>, AgentOpError> {
        self.locked(patience)
            .map_err(|error| failed(&error))?
            .ok_or_else(|| {
                AgentOpError::new(BUSY, "another call is at work on the trash of the storage")
            })
    }

    pub(crate) fn settled(&self) -> io::Result<()> {
        sync_directory(&self.part(TRASH)?)?;
        sync_directory(&self.part(MACHINES)?)
    }

    pub(crate) fn thrown(&self, machine: Id, number: Id, time: Duration) -> io::Result<u64> {
        let mut measure = Measure {
            until: Instant::now() + time,
            whole: true,
        };
        let found = measure.folder(&self.part(TRASH)?, &entry(machine, number), BELOW)?;
        if !measure.whole {
            tracing::warn!(%machine, %number, "what went to the trash is counted in part");
        }
        Ok(found.unwrap_or(0))
    }

    pub(crate) fn sweep(&self, mut budget: Budget) {
        let swept = self.locked(Duration::ZERO).and_then(|trash| match trash {
            Some(trash) => trash.expire(&mut budget).and_then(|()| self.refill()),
            None => Ok(()),
        });
        if let Err(error) = swept {
            tracing::warn!(%error, "the trash of a storage is not looked through");
        }
    }

    fn locked(&self, patience: Duration) -> io::Result<Option<Trash<'_>>> {
        let dir = self.part(TRASH)?;
        let until = Instant::now() + patience;
        loop {
            match rustix::fs::flock(&dir, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => return Ok(Some(Trash { storage: self, dir })),
                Err(Errno::WOULDBLOCK) if Instant::now() < until => thread::sleep(TRIED_EVERY),
                Err(Errno::WOULDBLOCK) => return Ok(None),
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub(crate) fn usage(&self, time: Duration) -> Result<StorageUsage, AgentOpError> {
        self.measured(time).map_err(|error| failed(&error))
    }

    fn measured(&self, time: Duration) -> io::Result<StorageUsage> {
        let mut measure = Measure {
            until: Instant::now() + time,
            whole: true,
        };
        let mut machines = BTreeMap::<Id, [u64; 2]>::new();
        let mut used = 0;
        let mut trashed = 0;
        for (kind, place) in [self.part(MACHINES)?, self.part(TRASH)?].iter().enumerate() {
            for (name, bytes) in measure.folders(place)? {
                used += bytes;
                trashed += if kind == 0 { 0 } else { bytes };
                if let Ok(machine) = owner(&name).parse::<Id>() {
                    machines.entry(machine).or_default()[kind] += bytes;
                }
            }
        }
        let images = measure.files(&self.images()?, BELOW)?;
        let drafts = measure.folders(&self.work()?)?;
        let work = drafts.iter().map(|(_, bytes)| bytes).sum::<u64>();
        let volume = rustix::fs::fstatvfs(&self.top)?;
        let of_blocks = |blocks: u64| blocks.saturating_mul(volume.f_frsize) / MIB;
        Ok(StorageUsage {
            total_mib: of_blocks(volume.f_blocks),
            free_mib: of_blocks(volume.f_bavail),
            used_mib: (used + images + work).div_ceil(MIB),
            trash_mib: trashed.div_ceil(MIB),
            images_mib: images.div_ceil(MIB),
            work_mib: work.div_ceil(MIB),
            machines: machines
                .into_iter()
                .map(|(machine, [disks, trash])| MachineUsage {
                    machine,
                    disks_mib: disks.div_ceil(MIB),
                    trash_mib: trash.div_ceil(MIB),
                })
                .collect(),
            whole: measure.whole,
        })
    }
}

impl Measure {
    fn late(&mut self) -> bool {
        let late = Instant::now() >= self.until;
        self.whole &= !late;
        late
    }

    fn folders(&mut self, place: &File) -> io::Result<Vec<(String, u64)>> {
        let mut found = Vec::new();
        for name in listed(place)? {
            let name = name?;
            if self.late() {
                break;
            }
            if let Some(bytes) = self.folder(place, &name, BELOW)? {
                found.push((name, bytes));
            }
        }
        Ok(found)
    }

    fn folder(&mut self, at: &File, name: &str, below: usize) -> io::Result<Option<u64>> {
        match folder(at, name) {
            Ok(Some(dir)) => self.files(&dir, below).map(Some),
            Ok(None) => Ok(None),
            Err(error) => {
                tracing::warn!(name, %error, "what lies in a storage is not a folder of the node and is not counted");
                self.whole = false;
                Ok(None)
            }
        }
    }

    fn files(&mut self, dir: &File, below: usize) -> io::Result<u64> {
        let mut bytes = 0_u64;
        for name in listed(dir)? {
            let name = name?;
            if self.late() {
                break;
            }
            let found = match rustix::fs::statat(dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(found) => found,
                Err(Errno::NOENT) => continue,
                Err(error) => return Err(error.into()),
            };
            let blocks = u64::try_from(found.st_blocks).unwrap_or(0);
            bytes = bytes.saturating_add(blocks.saturating_mul(BLOCK));
            if FileType::from_raw_mode(found.st_mode) != FileType::Directory {
                continue;
            }
            match below.checked_sub(1) {
                Some(below) => {
                    let inside = self.folder(dir, &name, below)?;
                    bytes = bytes.saturating_add(inside.unwrap_or(0));
                }
                None => {
                    tracing::warn!(
                        name,
                        "a folder lies deeper in a storage than the node puts any and is not counted"
                    );
                    self.whole = false;
                }
            }
        }
        Ok(bytes)
    }
}

fn entry(machine: Id, number: Id) -> String {
    format!("{machine}-{number}")
}

pub(super) fn owner(name: &str) -> &str {
    let own = name.strip_prefix(GOING).unwrap_or(name);
    own.split_once('-').map_or(own, |(machine, _)| machine)
}

fn dated(dir: &File) -> io::Result<()> {
    power::step("note the time")?;
    dir.set_times(FileTimes::new().set_modified(SystemTime::now()))
}

fn some(dir: &File) -> io::Result<Vec<CString>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(dir)? {
        let name = entry?.file_name().to_owned();
        if name.as_bytes() != b"." && name.as_bytes() != b".." {
            names.push(name);
        }
        if names.len() == AT_ONCE {
            break;
        }
    }
    Ok(names)
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::scope::Site;

    #[test]
    fn a_process_that_took_the_open_trash_along_does_not_keep_it_from_the_next_call() {
        let site = Site::new();
        let storage = Storage::open(&site.policy(), "local").unwrap();
        let trash = storage.trash(Duration::ZERO).unwrap();
        let taken_along = trash.dir.try_clone().unwrap();
        let refused = storage.trash(Duration::ZERO).map(drop).unwrap_err();
        assert_eq!(refused.key(), BUSY);
        drop(trash);
        storage.trash(Duration::ZERO).map(drop).unwrap();
        drop(taken_along);
    }
}
