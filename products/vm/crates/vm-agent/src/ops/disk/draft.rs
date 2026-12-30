use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::thread;
use std::time::{Duration, Instant};

use keel::prelude::*;
use keel::sdk::serde_json;
use rustix::fs::{Mode, OFlags, RenameFlags};
use rustix::io::Errno;

use super::shrink;
use crate::errors::{BUSY, IO, NOT_FOUND, of_a_job};
use crate::files::{
    FILE_MODE, GROUP_READS, content, created, folder, kept, names, power, put, removed_if_empty,
    sealed, sync_directory, temporary, unlink,
};
use crate::job_id;
use crate::volumes::{Storage, Volumes, WORK, cloned, failed, qcow2, single};

const FILE: &str = "disk.qcow2";
const ORIGIN: &str = "origin.json";
const STEP: &str = "disk";
const PROGRAM: &str = "/usr/bin/qemu-img";
const HANDED: &str = "/proc/self/fd/3";
const MEMORY: u64 = 256 << 20;
const TABLES: u64 = 64 << 20;
const RUN_TIME: Duration = Duration::from_secs(60);
const ASKED_EVERY: Duration = Duration::from_millis(20);
const TOLD_APART: Duration = Duration::from_millis(50);
const FOR_THE_JOB: Mode = Mode::RUSR
    .union(Mode::WUSR)
    .union(Mode::RGRP)
    .union(Mode::WGRP)
    .union(Mode::ROTH)
    .union(Mode::WOTH);

pub(in crate::ops) struct Draft<'a> {
    storage: &'a Storage,
    jobs: &'a dyn AgentJobs,
    patience: Duration,
    number: Id,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(super) struct Origin {
    machine: Id,
    disk: Id,
    boot: Option<String>,
    source: Option<Print>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(super) struct Print {
    volume: u64,
    inode: u64,
    bytes: u64,
    written: (i64, i64),
    changed: (i64, i64),
}

impl Origin {
    pub(super) fn of(
        machine: Id,
        disk: Id,
        boot: Option<String>,
        source: Option<&File>,
    ) -> io::Result<Self> {
        if let Some(source) = source {
            let written = source.metadata()?.modified()?;
            if written.elapsed().is_ok_and(|age| age < TOLD_APART) {
                thread::sleep(TOLD_APART);
            }
        }
        Ok(Self {
            machine,
            disk,
            boot,
            source: source.map(Print::of).transpose()?,
        })
    }

    fn belongs(&self, machine: Id, disk: Option<Id>) -> bool {
        self.machine == machine && disk.is_none_or(|disk| self.disk == disk)
    }
}

impl Print {
    pub(super) fn of(file: &File) -> io::Result<Self> {
        let found = file.metadata()?;
        Ok(Self {
            volume: found.dev(),
            inode: found.ino(),
            bytes: found.size(),
            written: (found.mtime(), found.mtime_nsec()),
            changed: (found.ctime(), found.ctime_nsec()),
        })
    }
}

pub(super) fn drafts<'a>(
    storage: &'a Storage,
    jobs: &'a dyn AgentJobs,
    patience: Duration,
    machine: Id,
    disk: Option<Id>,
) -> Result<Vec<Draft<'a>>, AgentOpError> {
    let found = storage
        .work()
        .and_then(|work| {
            let mut found = Vec::new();
            for name in names(&work)? {
                let Ok(number) = name.parse::<Id>() else {
                    continue;
                };
                match folder(&work, name.as_str())
                    .and_then(|dir| dir.map_or(Ok(None), |dir| origin(&dir)))
                {
                    Ok(Some(origin)) if origin.belongs(machine, disk) => found.push(number),
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(name, %error, "whose draft lies in a storage cannot be read");
                    }
                }
            }
            Ok(found)
        })
        .map_err(|error| failed(&error))?;
    let draft = |number| Draft::of(storage, jobs, patience, number);
    Ok(found.into_iter().map(draft).collect())
}

impl<'a> Draft<'a> {
    pub(in crate::ops) fn of(
        storage: &'a Storage,
        jobs: &'a dyn AgentJobs,
        patience: Duration,
        number: Id,
    ) -> Self {
        Self {
            storage,
            jobs,
            patience,
            number,
        }
    }

    pub(super) fn shaped(
        &self,
        volumes: &dyn Volumes,
        origin: &Origin,
        source: Option<&File>,
        bytes: u64,
    ) -> Result<File, AgentOpError> {
        if let Some(phase) = self.ended(false)? {
            let known = self.origin().map_err(|error| failed(&error))?;
            if phase == JobPhase::Succeeded
                && known.as_ref() == Some(origin)
                && let Some(ready) = self.file(bytes).map_err(|error| failed(&error))?
            {
                return Ok(ready);
            }
            self.forget_the_job()?;
        }
        let file = self.begun(origin).map_err(|error| failed(&error))?;
        if let Some(source) = source {
            cloned(volumes, source, &file)?;
            let size = qcow2::size(&file).map_err(|error| failed(&error))?;
            if size > bytes {
                return Err(shrink());
            }
            if size == bytes {
                return Ok(file);
            }
        }
        self.run(&file, source.is_some(), bytes)?;
        self.file(bytes)
            .map_err(|error| failed(&error))?
            .ok_or_else(|| AgentOpError::new(IO, "qemu-img left a disk of another size"))
    }

    pub(in crate::ops) fn publish(
        &self,
        file: &File,
        onto: &File,
        name: &str,
        flags: RenameFlags,
    ) -> io::Result<()> {
        sealed(file, GROUP_READS)?;
        let dir = self.dir()?.ok_or(Errno::NOENT)?;
        power::step("rename")?;
        rustix::fs::renameat_with(&dir, FILE, onto, name, flags)?;
        sync_directory(onto)?;
        sync_directory(&dir)
    }

    pub(in crate::ops) fn tidy(&self) -> Result<(), AgentOpError> {
        if self.ended(true)?.is_some() {
            self.forget_the_job()?;
        }
        self.removed().map_err(|error| failed(&error))
    }

    pub(in crate::ops) fn tidy_after(&self, machine: Id, disk: Id) -> Result<(), AgentOpError> {
        match self.origin().map_err(|error| failed(&error))? {
            Some(origin) if origin.belongs(machine, Some(disk)) => self.tidy(),
            _ => Ok(()),
        }
    }

    fn begun(&self, origin: &Origin) -> io::Result<File> {
        let dir = kept(&self.storage.work()?, &self.name(), Mode::RWXU)?;
        unlink(&dir, FILE)?;
        put(&dir, ORIGIN, &serde_json::to_vec(origin)?, FILE_MODE)?;
        created(&dir, FILE)
    }

    fn run(&self, file: &File, grown: bool, bytes: u64) -> Result<(), AgentOpError> {
        power::step("open the file to the job")
            .and_then(|()| Ok(rustix::fs::fchmod(file, FOR_THE_JOB)?))
            .map_err(|error| failed(&error))?;
        let known = file.metadata().map_err(|error| failed(&error))?.len();
        let mut limits = JobLimits::new(MEMORY, RUN_TIME);
        limits.file_size = Some(known.saturating_add(TABLES));
        let what = if grown { "resize" } else { "create" };
        let path = self.storage.path().join(WORK).join(self.name()).join(FILE);
        let job = AgentJob::new(self.job(), PROGRAM, limits)
            .args([what, "-q", "-f", "qcow2", HANDED])
            .args([bytes.to_string()])
            .file("disk", path, JobFileMode::ReadWrite);
        self.jobs.start(&job).map_err(|error| not_run(&error))?;
        match self.ended(false)? {
            Some(JobPhase::Succeeded) => Ok(()),
            phase => {
                tracing::error!(number = %self.number, ?phase, "qemu-img did not shape a disk, the log of its job says why");
                Err(AgentOpError::new(
                    IO,
                    "qemu-img did not shape the disk, the log of its job says why",
                ))
            }
        }
    }

    fn ended(&self, cancel: bool) -> Result<Option<JobPhase>, AgentOpError> {
        let until = Instant::now() + self.patience;
        let mut cancel = cancel;
        loop {
            let state = match self.jobs.state(&self.job()) {
                Ok(state) => state,
                Err(error) if error.key() == NOT_FOUND => return Ok(None),
                Err(error) => return Err(not_run(&error)),
            };
            if state.phase != JobPhase::Running {
                return Ok(Some(state.phase));
            }
            if std::mem::take(&mut cancel) {
                self.jobs
                    .cancel(&self.job())
                    .map_err(|error| not_run(&error))?;
            } else if Instant::now() >= until {
                return Err(AgentOpError::new(
                    BUSY,
                    "qemu-img is still at work on the disk",
                ));
            } else {
                thread::sleep(ASKED_EVERY);
            }
        }
    }

    fn forget_the_job(&self) -> Result<(), AgentOpError> {
        match self.jobs.forget(&self.job()) {
            Err(error) if error.key() != NOT_FOUND => Err(not_run(&error)),
            _ => Ok(()),
        }
    }

    fn file(&self, bytes: u64) -> io::Result<Option<File>> {
        let Some(dir) = self.dir()? else {
            return Ok(None);
        };
        match single(&dir, FILE, OFlags::RDONLY)? {
            Some(file) if qcow2::size(&file)? == bytes => Ok(Some(file)),
            _ => Ok(None),
        }
    }

    fn origin(&self) -> io::Result<Option<Origin>> {
        self.dir()?.map_or(Ok(None), |dir| origin(&dir))
    }

    fn removed(&self) -> io::Result<()> {
        let work = self.storage.work()?;
        let Some(dir) = folder(&work, self.name())? else {
            return Ok(());
        };
        unlink(&dir, FILE)?;
        unlink(&dir, temporary(ORIGIN))?;
        unlink(&dir, ORIGIN)?;
        sync_directory(&dir)?;
        removed_if_empty(&work, &self.name()).map(drop)
    }

    fn dir(&self) -> io::Result<Option<File>> {
        folder(&self.storage.work()?, self.name())
    }

    fn name(&self) -> String {
        self.number.to_string()
    }

    fn job(&self) -> String {
        job_id(self.number, STEP)
    }
}

fn origin(dir: &File) -> io::Result<Option<Origin>> {
    let Some(bytes) = content(dir, ORIGIN)? else {
        return Ok(None);
    };
    Ok(Some(serde_json::from_slice(&bytes)?))
}

fn not_run(error: &AgentOpError) -> AgentOpError {
    tracing::warn!(
        key = error.key(),
        detail = error.detail(),
        "the job of a disk"
    );
    AgentOpError::new(
        of_a_job(error.key()),
        "the node cannot run the job that shapes the disk",
    )
}
