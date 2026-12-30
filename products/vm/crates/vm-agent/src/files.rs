use std::collections::BTreeSet;
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::serde_json;
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags};
use rustix::io::Errno;
use rustix::path::Arg;
use rustix::process::{getegid, geteuid};

use crate::errors::{IO, NOT_FOUND};
use crate::policy::NodePolicy;
use crate::records::{FileSet, MachineRecord};

const ROOT: u32 = 0;
const WRITABLE_BY_OTHERS: u32 = 0o022;
#[cfg(any(target_os = "linux", feature = "testing"))]
const PASSED_BY_OTHERS: u32 = 0o001;
const STICKY: u32 = 0o1000;
const RIGHTS: u32 = 0o777;
const OWNER_ONLY: u32 = 0o700;
const DIRECTORY_MODE: Mode = Mode::RWXU;
pub(crate) const FILE_MODE: Mode = Mode::RUSR.union(Mode::WUSR);
pub(crate) const GROUP_READS: Mode = FILE_MODE.union(Mode::RGRP);
pub(crate) const PASSED_THROUGH: Mode = Mode::RWXU.union(Mode::XGRP).union(Mode::XOTH);
const FILE_LIMIT: usize = 64 * 1024;
const SUFFIX: &str = ".json";
pub(crate) const MACHINES: &str = "machines";
const DISK_SUFFIX: &str = ".qcow2";
pub(crate) const VARIABLES: &str = "nvram.fd";
pub(crate) const SEED: &str = "seed.iso";
const SNAPSHOTS: &str = "snapshots";
const NOTE: &str = "set.json";
const NOTE_VERSION: u32 = 1;

pub(crate) struct Folder {
    state: PathBuf,
    name: &'static str,
}

#[derive(Clone, Copy)]
pub(crate) struct MachineFolder<'a> {
    storage: &'a File,
    path: &'a Path,
    id: Id,
}

#[derive(Clone, Copy)]
pub(crate) struct SetFolder<'a> {
    machine: MachineFolder<'a>,
    set: FileSet,
}

pub(crate) struct MachineFile<'a> {
    folder: SetFolder<'a>,
    name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Note {
    version: u32,
    machine: Id,
    set: Id,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Content {
    Absent,
    Whole(Vec<u8>),
    Damaged(String),
}

impl Folder {
    pub(crate) fn of(policy: &NodePolicy, name: &'static str) -> Self {
        Self {
            state: policy.state.clone(),
            name,
        }
    }

    pub(crate) fn read(&self, name: &str) -> Result<Content, AgentOpError> {
        let Some(dir) = self.found().map_err(|error| self.failed(&error))? else {
            return Ok(Content::Absent);
        };
        Ok(match content(&dir, name) {
            Ok(Some(bytes)) => Content::Whole(bytes),
            Ok(None) => Content::Absent,
            Err(error) => Content::Damaged(error.to_string()),
        })
    }

    pub(crate) fn write(&self, name: &str, bytes: &[u8]) -> Result<(), AgentOpError> {
        self.made()
            .and_then(|dir| replace(&dir, name, bytes))
            .map_err(|error| self.failed(&error))
    }

    pub(crate) fn remove(&self, name: &str) -> Result<(), AgentOpError> {
        self.within(|dir| discard(dir, name))
    }

    pub(crate) fn ids(&self) -> Result<Vec<Id>, AgentOpError> {
        let names = self.within(names)?;
        Ok(names.iter().filter_map(|name| id(name)).collect())
    }

    pub(crate) fn sweep(&self, kept: Duration, most: usize) -> Result<(), AgentOpError> {
        self.within(|dir| {
            let mut left = most;
            for name in names(dir)? {
                if left == 0 {
                    break;
                }
                if owner(&name).is_some() && self.older(&name, kept)? {
                    unlink(dir, &name)?;
                    left -= 1;
                }
            }
            Ok(())
        })
    }

    fn older(&self, name: &str, kept: Duration) -> io::Result<bool> {
        match fs::symlink_metadata(self.state.join(self.name).join(name)) {
            Ok(found) => Ok(found.modified()?.elapsed().is_ok_and(|age| age > kept)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn within<T: Default>(
        &self,
        act: impl FnOnce(&File) -> io::Result<T>,
    ) -> Result<T, AgentOpError> {
        self.found()
            .and_then(|dir| dir.as_ref().map_or_else(|| Ok(T::default()), act))
            .map_err(|error| self.failed(&error))
    }

    fn found(&self) -> io::Result<Option<File>> {
        if !above(&self.state)? {
            return Ok(None);
        }
        let Some(state) = directory(CWD, &self.state)? else {
            return Ok(None);
        };
        private(&state)?;
        let folder = directory(&state, self.name)?;
        folder.as_ref().map(private).transpose()?;
        Ok(folder)
    }

    fn made(&self) -> io::Result<File> {
        let parent = self.state.parent().ok_or_else(nowhere)?;
        if !above(&self.state)? {
            let over = parent.parent().ok_or_else(nowhere)?;
            let over = directory(CWD, over)?.ok_or_else(nowhere)?;
            make(&over, parent.file_name().ok_or_else(nowhere)?)?;
            if !above(&self.state)? {
                return Err(nowhere());
            }
        }
        let parent = directory(CWD, parent)?.ok_or_else(nowhere)?;
        let state = entered(&parent, self.state.file_name().ok_or_else(nowhere)?)?;
        let folder = entered(&state, self.name)?;
        if folder.metadata()?.mode() & RIGHTS != OWNER_ONLY {
            rustix::fs::fchmod(&folder, DIRECTORY_MODE)?;
        }
        Ok(folder)
    }

    fn failed(&self, error: &io::Error) -> AgentOpError {
        AgentOpError::new(IO, format!("the state of the node, {}: {error}", self.name))
    }
}

impl<'a> MachineFolder<'a> {
    pub(crate) fn of(storage: &'a File, path: &'a Path, id: Id) -> Self {
        Self { storage, path, id }
    }

    pub(crate) fn set(self, set: FileSet) -> SetFolder<'a> {
        SetFolder { machine: self, set }
    }

    pub(crate) fn disk(self, set: FileSet, disk: Id) -> MachineFile<'a> {
        self.file(set, disk_file(disk))
    }

    pub(crate) fn variables(self, set: FileSet) -> MachineFile<'a> {
        self.file(set, VARIABLES.to_owned())
    }

    pub(crate) fn seed(self, set: FileSet) -> MachineFile<'a> {
        self.file(set, SEED.to_owned())
    }

    pub(crate) fn found(self) -> io::Result<Option<File>> {
        match folder(self.storage, MACHINES)? {
            Some(machines) => folder(&machines, self.id.to_string()),
            None => Ok(None),
        }
    }

    pub(crate) fn is_empty(self) -> io::Result<bool> {
        Ok(match self.found()? {
            Some(dir) => names(&dir)?.is_empty(),
            None => true,
        })
    }

    pub(crate) fn sets(self) -> io::Result<Vec<(Id, File)>> {
        let Some(dir) = self.found()? else {
            return Ok(Vec::new());
        };
        let mut sets = Vec::new();
        for name in names(&dir)? {
            let Some(set) = number(&name) else {
                continue;
            };
            if !is_a_file(&dir, &name)? {
                sets.extend(folder(&dir, name.as_str())?.map(|found| (set, found)));
            }
        }
        Ok(sets)
    }

    pub(crate) fn has_snapshots(self) -> io::Result<bool> {
        let snapshots = match self.found()? {
            Some(dir) => folder(&dir, SNAPSHOTS)?,
            None => None,
        };
        snapshots.map_or(Ok(false), |dir| Ok(!names(&dir)?.is_empty()))
    }

    pub(crate) fn contents(self) -> io::Result<BTreeSet<String>> {
        let Some(dir) = self.found()? else {
            return Ok(BTreeSet::new());
        };
        let mut found = beside_the_note(&dir)?;
        if !self.has_snapshots()? {
            found.remove(SNAPSHOTS);
        }
        Ok(found)
    }

    pub(crate) fn noted(self) -> io::Result<Option<Id>> {
        match self.found()? {
            Some(dir) => self.note_in(&dir),
            None => Ok(None),
        }
    }

    pub(crate) fn agrees(self, record: &MachineRecord) -> io::Result<bool> {
        match self.noted()? {
            Some(noted) if !record.ran_with(noted) => {
                tracing::warn!(
                    machine = %self.id,
                    set = %record.files(),
                    %noted,
                    "a storage says that the machine runs with a set of files its record has never run with, and goes on saying so"
                );
                Ok(false)
            }
            _ => Ok(true),
        }
    }

    pub(crate) fn note(self, record: &MachineRecord) -> io::Result<bool> {
        if !self.agrees(record)? {
            return Ok(false);
        }
        let dir = self.made()?;
        let set = record.files().id();
        if self.note_in(&dir)? == Some(set) {
            return sync_directory(&dir).map(|()| true);
        }
        let note = Note {
            version: NOTE_VERSION,
            machine: self.id,
            set,
        };
        put(&dir, NOTE, &serde_json::to_vec(&note)?, FILE_MODE).map(|()| true)
    }

    fn note_in(self, dir: &File) -> io::Result<Option<Id>> {
        let Some(bytes) = content(dir, NOTE)? else {
            return Ok(None);
        };
        Ok(match serde_json::from_slice::<Note>(&bytes) {
            Ok(note) if (note.version, note.machine) == (NOTE_VERSION, self.id) => Some(note.set),
            unfit => {
                tracing::warn!(machine = %self.id, ?unfit, "what a storage says of the set a machine runs with cannot be read");
                None
            }
        })
    }

    pub(crate) fn without_seeds(self) -> io::Result<()> {
        for (_, dir) in self.sets()? {
            discard(&dir, SEED)?;
        }
        Ok(())
    }

    pub(crate) fn remove_empty(self, record: &MachineRecord) -> Result<(), AgentOpError> {
        if !self.emptied(record).map_err(|error| failed(&error))? {
            tracing::warn!(
                machine = %self.id,
                "the folder of a machine that is forgotten holds what the node did not put there and stays"
            );
        }
        Ok(())
    }

    fn emptied(self, record: &MachineRecord) -> io::Result<bool> {
        if let Some(dir) = self.found()? {
            for set in record.every() {
                removed_if_empty(&dir, &set.to_string())?;
            }
            removed_if_empty(&dir, SNAPSHOTS)?;
        }
        self.remove_bare()
    }

    pub(crate) fn remove_bare(self) -> io::Result<bool> {
        let Some(machines) = folder(self.storage, MACHINES)? else {
            return Ok(true);
        };
        let name = self.id.to_string();
        if let Some(dir) = folder(&machines, name.as_str())? {
            if !beside_the_note(&dir)?.is_empty() {
                return Ok(false);
            }
            discard(&dir, NOTE)?;
        }
        removed_if_empty(&machines, &name)
    }

    fn made(self) -> io::Result<File> {
        let machines = kept(self.storage, MACHINES, PASSED_THROUGH)?;
        kept(&machines, &self.id.to_string(), PASSED_THROUGH)
    }

    fn file(self, set: FileSet, name: String) -> MachineFile<'a> {
        MachineFile {
            folder: self.set(set),
            name,
        }
    }
}

impl SetFolder<'_> {
    pub(crate) fn found(self) -> io::Result<Option<File>> {
        match self.machine.found()? {
            Some(machine) => folder(&machine, self.set.to_string()),
            None => Ok(None),
        }
    }

    pub(crate) fn made(self) -> io::Result<File> {
        kept(&self.machine.made()?, &self.set.to_string(), PASSED_THROUGH)
    }

    pub(crate) fn enter(self, work: &File) -> io::Result<()> {
        let machine = self.machine.made()?;
        let name = self.set.to_string();
        if let Some(set) = folder(work, name.as_str())? {
            power::step("open the directory")?;
            rustix::fs::fchmod(&set, PASSED_THROUGH)?;
            sync_directory(&set)?;
            power::step("rename")?;
            let flags = RenameFlags::NOREPLACE;
            rustix::fs::renameat_with(work, &name, &machine, &name, flags)?;
        }
        sync_directory(&machine)?;
        sync_directory(work)
    }

    pub(crate) fn erase(self) -> io::Result<()> {
        let Some(machines) = folder(self.machine.storage, MACHINES)? else {
            return Ok(());
        };
        let name = self.machine.id.to_string();
        if let Some(machine) = folder(&machines, name.as_str())? {
            erased(&machine, &self.set.to_string())?;
            removed_if_empty(&machines, &name)?;
        }
        Ok(())
    }
}

impl<'a> MachineFile<'a> {
    pub(crate) fn folder(&self) -> SetFolder<'a> {
        self.folder
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn path(&self) -> PathBuf {
        let SetFolder { machine, set } = self.folder;
        machine
            .path
            .join(MACHINES)
            .join(machine.id.to_string())
            .join(set.to_string())
            .join(&self.name)
    }

    pub(crate) fn write(&self, bytes: &[u8]) -> Result<(), AgentOpError> {
        let dir = self.folder.found().map_err(|error| failed(&error))?;
        let dir = dir.ok_or_else(|| {
            AgentOpError::new(
                NOT_FOUND,
                "the machine has no folder in the storage: its disk is made first",
            )
        })?;
        put(&dir, &self.name, bytes, GROUP_READS).map_err(|error| failed(&error))
    }

    pub(crate) fn holds(&self) -> Result<bool, AgentOpError> {
        self.folder
            .found()
            .and_then(|dir| dir.map_or(Ok(None), |dir| regular(&dir, &self.name, OFlags::RDONLY)))
            .map(|file| file.is_some())
            .map_err(|error| failed(&error))
    }

    pub(crate) fn remove(&self) -> Result<(), AgentOpError> {
        self.folder
            .found()
            .and_then(|dir| dir.map_or(Ok(()), |dir| discard(&dir, &self.name)))
            .map_err(|error| failed(&error))
    }
}

fn failed(error: &io::Error) -> AgentOpError {
    AgentOpError::new(IO, format!("the storage of the machine: {error}"))
}

pub(crate) fn erased(at: &File, name: &str) -> io::Result<()> {
    if let Some(dir) = folder(at, name)? {
        discard(&dir, SEED)?;
        for name in names(&dir)? {
            unlink(&dir, name.as_str())?;
        }
        sync_directory(&dir)?;
    }
    if removed_if_empty(at, name)? {
        Ok(())
    } else {
        Err(io::Error::other(
            "something came into the folder of the set while it was removed",
        ))
    }
}

pub(crate) fn moved(file: &File, from: &File, name: &str, onto: &File) -> io::Result<()> {
    private(file)?;
    sealed(file, GROUP_READS)?;
    power::step("rename")?;
    rustix::fs::renameat_with(from, name, onto, name, RenameFlags::NOREPLACE)?;
    sync_directory(onto)?;
    sync_directory(from)
}

pub(crate) fn removed_if_empty(at: &File, name: &str) -> io::Result<bool> {
    power::step("remove the directory")?;
    match rustix::fs::unlinkat(at, name, AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOENT) => sync_directory(at).map(|()| true),
        Err(Errno::NOTEMPTY) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn top(path: &Path) -> io::Result<Option<File>> {
    if !above(path)? {
        return Ok(None);
    }
    let dir = directory(CWD, path)?;
    dir.as_ref().map(private).transpose()?;
    Ok(dir)
}

pub(crate) fn folder(at: &File, name: impl Arg) -> io::Result<Option<File>> {
    let dir = inside(at, name, OFlags::RDONLY | OFlags::DIRECTORY)?;
    dir.as_ref().map(private).transpose()?;
    Ok(dir)
}

pub(crate) fn kept(at: &File, name: &str, mode: Mode) -> io::Result<File> {
    make(at, name)?;
    let dir = folder(at, name)?.ok_or_else(nowhere)?;
    if Mode::from_raw_mode(rustix::fs::fstat(&dir)?.st_mode) != mode {
        power::step("open the directory")?;
        rustix::fs::fchmod(&dir, mode)?;
    }
    Ok(dir)
}

pub(crate) fn regular(at: &File, name: impl Arg, access: OFlags) -> io::Result<Option<File>> {
    let file = inside(at, name, access)?;
    match &file {
        Some(file) if !file.metadata()?.is_file() => Err(io::Error::other("it is not a file")),
        _ => Ok(file),
    }
}

pub(crate) fn created(at: &File, name: &str) -> io::Result<File> {
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    power::step("create")?;
    Ok(File::from(rustix::fs::openat(at, name, flags, FILE_MODE)?))
}

fn inside(at: &File, name: impl Arg, access: OFlags) -> io::Result<Option<File>> {
    let flags = access | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    match on_the_same_volume(at, name, flags) {
        Ok(found) => Ok(Some(File::from(found))),
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::XDEV) => Err(io::Error::other("it lies on another volume")),
        Err(error) => Err(error.into()),
    }
}

#[cfg(target_os = "linux")]
fn on_the_same_volume(at: &File, name: impl Arg, flags: OFlags) -> Result<OwnedFd, Errno> {
    use rustix::fs::ResolveFlags;

    let within = ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    rustix::fs::openat2(at, name, flags, Mode::empty(), within)
}

#[cfg(not(target_os = "linux"))]
fn on_the_same_volume(at: &File, name: impl Arg, flags: OFlags) -> Result<OwnedFd, Errno> {
    rustix::fs::openat(at, name, flags, Mode::empty())
}

pub(crate) fn disk_file(disk: Id) -> String {
    format!("{disk}{DISK_SUFFIX}")
}

pub(crate) fn number(name: &str) -> Option<Id> {
    name.parse().ok().filter(|id: &Id| id.to_string() == name)
}

fn is_a_file(at: &File, name: &str) -> io::Result<bool> {
    let found = rustix::fs::statat(at, name, AtFlags::SYMLINK_NOFOLLOW)?;
    Ok(FileType::from_raw_mode(found.st_mode) == FileType::RegularFile)
}

pub(crate) fn of_the_note(name: &str) -> bool {
    name == NOTE || name == temporary(NOTE)
}

pub(crate) fn beside_the_note(dir: &File) -> io::Result<BTreeSet<String>> {
    let found = names(dir)?.into_iter();
    Ok(found.filter(|name| !of_the_note(name)).collect())
}

pub(crate) fn file(id: Id) -> String {
    format!("{id}{SUFFIX}")
}

fn id(name: &str) -> Option<Id> {
    name.strip_suffix(SUFFIX)?.parse().ok()
}

fn owner(name: &str) -> Option<Id> {
    let written = name
        .strip_prefix('.')
        .and_then(|name| name.strip_suffix(".tmp"));
    id(written.unwrap_or(name))
}

pub(crate) fn temporary(name: &str) -> String {
    format!(".{name}.tmp")
}

fn nowhere() -> io::Error {
    io::Error::other("the directory it is to lie in is not there")
}

#[cfg(any(target_os = "linux", feature = "testing"))]
pub(crate) fn impassable(path: &Path, below: Option<&Path>) -> io::Result<Option<String>> {
    let levels = path.ancestors().take_while(|level| Some(*level) != below);
    for (height, level) in levels.enumerate() {
        if fs::symlink_metadata(level)?.mode() & PASSED_BY_OTHERS == 0 {
            let name = level.file_name().unwrap_or(level.as_os_str());
            let place = match height {
                0 => "that of the storage itself".to_owned(),
                _ => format!("{height} above the storage"),
            };
            return Ok(Some(format!(
                "the directory {name:?}, {place}, does not let other users pass, and QEMU runs as one of them: give it chmod o+x"
            )));
        }
    }
    Ok(None)
}

fn above(state: &Path) -> io::Result<bool> {
    let levels: Vec<&Path> = state.ancestors().skip(1).collect();
    for (height, level) in levels.into_iter().enumerate().rev() {
        let found = match fs::symlink_metadata(level) {
            Ok(found) => found,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        let shared = found.mode() & WRITABLE_BY_OTHERS != 0 && found.mode() & STICKY == 0;
        if !found.is_dir() || !ours(&found) || shared {
            return Err(io::Error::other(format!(
                "the directory {} above it is a link or a file, belongs to another user or others may write it",
                height + 1
            )));
        }
    }
    Ok(true)
}

pub(crate) fn private(dir: &File) -> io::Result<()> {
    let found = dir.metadata()?;
    if ours(&found) && found.mode() & WRITABLE_BY_OTHERS == 0 {
        Ok(())
    } else {
        Err(io::Error::other(
            "the directory belongs to another user or others may write it",
        ))
    }
}

fn ours(found: &Metadata) -> bool {
    found.uid() == ROOT || found.uid() == geteuid().as_raw()
}

fn directory(at: impl AsFd, name: impl Arg) -> io::Result<Option<File>> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match rustix::fs::openat(at, name, flags, Mode::empty()) {
        Ok(dir) => Ok(Some(File::from(dir))),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn entered(at: &File, name: impl Arg + Copy) -> io::Result<File> {
    make(at, name)?;
    let dir = directory(at, name)?.ok_or_else(nowhere)?;
    private(&dir)?;
    Ok(dir)
}

fn make(at: &File, name: impl Arg) -> io::Result<()> {
    power::step("make a directory")?;
    match rustix::fs::mkdirat(at, name, DIRECTORY_MODE) {
        Ok(()) | Err(Errno::EXIST) => sync_directory(at),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn content(dir: &File, name: &str) -> io::Result<Option<Vec<u8>>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match rustix::fs::openat(dir, name, flags, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("it is not a file"));
    }
    private(&file)?;
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    fits(&bytes)?;
    Ok(Some(bytes))
}

fn fits(bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > FILE_LIMIT {
        Err(io::Error::other(format!("it is over {FILE_LIMIT} bytes")))
    } else {
        Ok(())
    }
}

fn replace(dir: &File, name: &str, bytes: &[u8]) -> io::Result<()> {
    fits(bytes)?;
    put(dir, name, bytes, FILE_MODE)
}

pub(crate) fn put(dir: &File, name: &str, bytes: &[u8], mode: Mode) -> io::Result<()> {
    let temporary = temporary(name);
    unlink(dir, &temporary)?;
    let renamed = fill(dir, &temporary, bytes, mode).and_then(|()| {
        power::step("rename")?;
        Ok(rustix::fs::renameat(dir, &temporary, dir, name)?)
    });
    if let Err(error) = renamed {
        if let Err(left) = unlink(dir, &temporary) {
            tracing::warn!(file = temporary, error = %left, "a file that was not finished stays");
        }
        return Err(error);
    }
    sync_directory(dir)
}

fn fill(dir: &File, temporary: &str, bytes: &[u8], mode: Mode) -> io::Result<()> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    power::step("create")?;
    let mut file = File::from(rustix::fs::openat(dir, temporary, flags, FILE_MODE)?);
    power::step("write")?;
    file.write_all(bytes)?;
    if mode != FILE_MODE {
        closed(&file, mode)?;
    }
    power::step("sync the file")?;
    Ok(rustix::fs::fsync(&file)?)
}

fn closed(file: &File, mode: Mode) -> io::Result<()> {
    rustix::fs::fchown(file, None, Some(getegid()))?;
    Ok(rustix::fs::fchmod(file, mode)?)
}

pub(crate) fn sealed(file: &File, mode: Mode) -> io::Result<()> {
    power::step("close the file")?;
    closed(file, mode)?;
    power::step("sync the file")?;
    Ok(rustix::fs::fsync(file)?)
}

pub(crate) fn unlink(dir: &File, name: impl Arg) -> io::Result<()> {
    power::step("unlink")?;
    match rustix::fs::unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn discard(dir: &File, name: &str) -> io::Result<()> {
    unlink(dir, temporary(name))?;
    unlink(dir, name)?;
    sync_directory(dir)
}

pub(crate) fn sync_directory(dir: &File) -> io::Result<()> {
    power::step("sync the directory")?;
    Ok(rustix::fs::fsync(dir)?)
}

pub(crate) fn names(dir: &File) -> io::Result<Vec<String>> {
    let mut found = Dir::read_from(dir)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<io::Result<Vec<String>>>()?;
    found.retain(|name| name != "." && name != "..");
    Ok(found)
}

pub(crate) fn disks(dir: &File) -> io::Result<Vec<String>> {
    let mut found = names(dir)?;
    found.retain(|name| name.ends_with(DISK_SUFFIX));
    Ok(found)
}

pub(crate) const INTO_THE_TRASH: &str = "move into the trash";

#[cfg(not(all(test, feature = "testing")))]
pub(crate) mod power {
    pub(crate) fn step(_: &str) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(all(test, feature = "testing"))]
pub(crate) mod power {
    use std::cell::RefCell;
    use std::io;

    use rustix::io::Errno;

    use super::INTO_THE_TRASH;

    #[derive(Default)]
    struct Power {
        left: Option<usize>,
        cut: bool,
        taken: Vec<String>,
        full: usize,
    }

    thread_local! {
        static POWER: RefCell<Power> = RefCell::default();
    }

    pub(crate) fn cut_after(steps: usize) {
        POWER.with_borrow_mut(|power| {
            *power = Power {
                left: Some(steps),
                ..Power::default()
            };
        });
    }

    pub(crate) fn restored() -> (bool, Vec<String>) {
        let power = POWER.take();
        (power.cut, power.taken)
    }

    pub(crate) fn no_room_in_the_trash_for(moves: usize) {
        POWER.with_borrow_mut(|power| power.full = moves);
    }

    pub(crate) fn step(name: &str) -> io::Result<()> {
        POWER.with_borrow_mut(|power| {
            if name == INTO_THE_TRASH && power.full > 0 {
                power.full -= 1;
                return Err(Errno::NOSPC.into());
            }
            match &mut power.left {
                Some(0) => {
                    power.cut = true;
                    Err(io::Error::other("the power is cut"))
                }
                left => {
                    if let Some(left) = left {
                        *left -= 1;
                        power.taken.push(name.to_owned());
                    }
                    Ok(())
                }
            }
        })
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;
    use crate::scope::Site;

    const NAME: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV.json";
    const TEMPORARY: &str = ".01ARZ3NDEKTSV4RRFFQ69G5FAV.json.tmp";

    fn folder(site: &Site) -> Folder {
        Folder::of(&site.policy(), "machines")
    }

    fn mode(path: &Path, mode: u32) {
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_file_reaches_the_disk_before_its_name_does_and_nobody_else_reads_it() {
        let site = Site::new();
        let folder = folder(&site);
        folder.write(NAME, b"one").unwrap();
        power::cut_after(usize::MAX);
        folder.write(NAME, b"two").unwrap();
        let (_, steps) = power::restored();
        assert_eq!(
            steps,
            [
                "make a directory",
                "sync the directory",
                "make a directory",
                "sync the directory",
                "unlink",
                "create",
                "write",
                "sync the file",
                "rename",
                "sync the directory",
            ]
        );
        for (name, expected) in [
            ("agent", 0o700),
            ("agent/vm", 0o700),
            ("agent/vm/machines", 0o700),
            (&format!("agent/vm/machines/{NAME}"), 0o600),
        ] {
            let found = fs::metadata(site.path(name)).unwrap().mode() & 0o7777;
            assert_eq!(found, expected, "{name}");
        }
    }

    #[test]
    fn a_power_cut_at_any_step_leaves_the_file_as_it_was_or_as_it_was_to_be() {
        let site = Site::new();
        let folder = folder(&site);
        let whole = |text: &str| Content::Whole(text.as_bytes().to_vec());
        let mut before = Content::Absent;
        for text in ["one", "two"] {
            for steps in 0.. {
                power::cut_after(steps);
                let written = folder.write(NAME, text.as_bytes());
                let (cut, _) = power::restored();
                assert_eq!(written.is_err(), cut, "{steps}");
                let after = folder.read(NAME).unwrap();
                if !cut {
                    assert_eq!(after, whole(text));
                    break;
                }
                assert!(
                    after == before || after == whole(text),
                    "{steps}: {after:?}"
                );
            }
            assert_eq!(site.files("machines").len(), 1);
            before = whole(text);
        }
        let place = site.path("agent/vm/machines");
        fs::write(place.join(TEMPORARY), "tw").unwrap();
        assert_eq!(folder.read(NAME).unwrap(), before);
        assert_eq!(folder.ids().unwrap().len(), 1);
        folder.write(NAME, b"three").unwrap();
        assert_eq!(site.files("machines").len(), 1);
        fs::write(place.join(TEMPORARY), "tw").unwrap();
        folder.remove(NAME).unwrap();
        assert_eq!(folder.read(NAME).unwrap(), Content::Absent);
        assert!(site.files("machines").is_empty());
    }

    #[test]
    fn what_is_not_a_file_of_the_agent_is_damaged_and_never_absent_and_a_write_replaces_it() {
        let site = Site::new();
        let folder = folder(&site);
        folder.write(NAME, b"one").unwrap();
        let path = site.path("agent/vm/machines").join(NAME);
        let elsewhere = site.path("elsewhere");
        fs::write(&elsewhere, "one").unwrap();
        let damaged = |case: &str| {
            let read = folder.read(NAME).unwrap();
            assert!(matches!(read, Content::Damaged(_)), "{case}: {read:?}");
        };
        mode(&path, 0o620);
        damaged("a file others may write");
        fs::write(&path, vec![b'1'; FILE_LIMIT + 1]).unwrap();
        mode(&path, 0o600);
        damaged("a file over the limit");
        fs::remove_file(&path).unwrap();
        for target in [&elsewhere, &site.path("nowhere")] {
            symlink(target, &path).unwrap();
            damaged("a link");
            folder.write(NAME, b"two").unwrap();
            assert_eq!(folder.read(NAME).unwrap(), Content::Whole(b"two".to_vec()));
            fs::remove_file(&path).unwrap();
        }
        assert_eq!(fs::read(&elsewhere).unwrap(), b"one");
        assert!(!site.path("nowhere").exists());
        fs::create_dir(&path).unwrap();
        damaged("a directory");
        assert!(folder.write(NAME, b"two").is_err());
        assert!(folder.write(NAME, &vec![b'1'; FILE_LIMIT + 1]).is_err());
    }

    #[test]
    fn a_state_somebody_else_could_change_is_neither_read_nor_written() {
        let site = Site::new();
        let folder = folder(&site);
        assert_eq!(folder.read(NAME).unwrap(), Content::Absent);
        assert!(folder.ids().unwrap().is_empty());
        assert!(!site.path("agent").exists());
        folder.write(NAME, b"one").unwrap();
        let refused = |case: &str| {
            for refused in [
                folder.read(NAME).map(drop),
                folder.write(NAME, b"two"),
                folder.remove(NAME),
                folder.ids().map(drop),
                folder.sweep(Duration::ZERO, 1),
            ] {
                let error = refused.expect_err(case);
                assert_eq!(error.key(), "host.error.io", "{case}");
                let path = site.path("");
                assert!(!error.detail().contains(path.to_str().unwrap()), "{error}");
            }
        };
        for level in ["agent", "agent/vm", "agent/vm/machines"] {
            let path = site.path(level);
            for open in [0o720, 0o702] {
                mode(&path, open);
                refused(level);
            }
            mode(&path, 0o700);
            let moved = site.path("moved");
            fs::rename(&path, &moved).unwrap();
            symlink(&moved, &path).unwrap();
            refused(level);
            fs::remove_file(&path).unwrap();
            fs::rename(&moved, &path).unwrap();
        }
        mode(&site.path("agent"), 0o1777);
        mode(&site.path("agent/vm"), 0o1777);
        refused("a state everyone may write");
    }

    #[test]
    fn a_state_that_was_there_keeps_its_rights_and_only_the_folders_in_it_are_closed() {
        let site = Site::new();
        for name in ["agent", "agent/vm", "agent/vm/machines"] {
            fs::create_dir(site.path(name)).unwrap();
            mode(&site.path(name), 0o755);
        }
        folder(&site).write(NAME, b"one").unwrap();
        for (name, expected) in [
            ("agent", 0o755),
            ("agent/vm", 0o755),
            ("agent/vm/machines", 0o700),
        ] {
            let found = fs::metadata(site.path(name)).unwrap().mode() & 0o7777;
            assert_eq!(found, expected, "{name}");
        }
    }
}
