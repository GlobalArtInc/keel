use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use keel_types::Id;
use nix::unistd::geteuid;
use rustix::fs::{self as at, AtFlags, Dir, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::apt::{Action, Holder};
use crate::protocol::{ERROR_IO, Failure};

const ID_LEN: usize = 16;
const ID_TIME: usize = 10;
const RANDOM: &str = "/dev/urandom";
const JOB: &str = ".job.json";
const STATE: &str = ".state.json";
const LOG: &str = ".log";
const TEMPORARY: &str = ".tmp";
const PARTS: [&str; 5] = [LOG, ".state.json.tmp", STATE, ".job.json.tmp", JOB];
const RECORD_LIMIT: u64 = 256 * 1024;
const DETAIL_LIMIT: usize = 4 * 1024;
const KEPT_JOBS: usize = 20;
const ROOT_UID: u32 = 0;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Job {
    pub(crate) id: String,
    pub(crate) action: Action,
    pub(crate) program: String,
    pub(crate) modules: Vec<String>,
    #[serde(default)]
    pub(crate) port: Option<u16>,
    pub(crate) created: u64,
    pub(crate) actor: String,
    pub(crate) level: String,
    pub(crate) request_id: String,
    pub(crate) product: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) node: Option<Id>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Phase {
    Running,
    Done,
    Failed,
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Step {
    Check,
    Packages,
    Configure,
    Start,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StepPhase {
    Pending,
    Running,
    Done,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct StepState {
    pub(crate) step: Step,
    pub(crate) state: StepPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Space {
    pub(crate) needed: u64,
    pub(crate) free: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Services {
    pub(crate) running: Vec<String>,
    pub(crate) resting: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct State {
    pub(crate) state: Phase,
    pub(crate) started: u64,
    pub(crate) finished: Option<u64>,
    pub(crate) steps: Vec<StepState>,
    pub(crate) waiting: Option<Holder>,
    pub(crate) space: Option<Space>,
    pub(crate) error: Option<Failure>,
    #[serde(default)]
    pub(crate) services: Option<Services>,
}

impl State {
    pub(crate) fn begun(started: u64) -> Self {
        Self {
            state: Phase::Running,
            started,
            finished: None,
            steps: [Step::Check, Step::Packages, Step::Configure, Step::Start]
                .map(|step| StepState {
                    step,
                    state: StepPhase::Pending,
                })
                .to_vec(),
            waiting: None,
            space: None,
            error: None,
            services: None,
        }
    }

    pub(crate) fn mark(&mut self, step: Step, phase: StepPhase) {
        for entry in &mut self.steps {
            if entry.step == step {
                entry.state = phase;
            }
        }
    }

    pub(crate) fn end(&mut self, phase: Phase, finished: u64, error: Option<Failure>) {
        self.state = phase;
        self.finished = Some(finished);
        self.waiting = None;
        self.error = error.map(clipped);
        if phase != Phase::Done {
            for entry in &mut self.steps {
                if entry.state == StepPhase::Running {
                    entry.state = StepPhase::Failed;
                }
            }
        }
    }
}

fn clipped(mut failure: Failure) -> Failure {
    let mut end = failure.detail.len().min(DETAIL_LIMIT);
    while !failure.detail.is_char_boundary(end) {
        end -= 1;
    }
    failure.detail.truncate(end);
    failure
}

pub(crate) struct Page {
    pub(crate) lines: Vec<String>,
    pub(crate) next: u64,
    pub(crate) more: bool,
}

pub(crate) struct Store {
    path: PathBuf,
    dir: OwnedFd,
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == ID_LEN
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Option<Self>, Failure> {
        let failed = |errno: Errno| Failure::io(path.display(), &io::Error::from(errno));
        let dir = match at::open(path, directory(), Mode::empty()) {
            Ok(dir) => dir,
            Err(Errno::NOENT) => return Ok(None),
            Err(errno) => return Err(failed(errno)),
        };
        let stat = at::fstat(&dir).map_err(failed)?;
        let parent = at::statat(&dir, "..", AtFlags::SYMLINK_NOFOLLOW).map_err(failed)?;
        let sticky = Mode::from_raw_mode(parent.st_mode).contains(Mode::SVTX);
        if stat.st_uid != geteuid().as_raw() || shared(&stat) {
            return Err(Failure::policy(format!(
                "{} belongs to the uid {} or lets others write to it, and the agent keeps its software jobs only where it alone writes",
                path.display(),
                stat.st_uid
            )));
        }
        if ![ROOT_UID, geteuid().as_raw()].contains(&parent.st_uid) || (shared(&parent) && !sticky)
        {
            return Err(Failure::policy(format!(
                "the directory that holds {} belongs to the uid {} or lets others write to it",
                path.display(),
                parent.st_uid
            )));
        }
        Ok(Some(Self {
            path: path.to_owned(),
            dir,
        }))
    }

    pub(crate) fn create(path: &Path) -> Result<Self, Failure> {
        match at::mkdir(path, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(errno) => return Err(Failure::io(path.display(), &io::Error::from(errno))),
        }
        Self::open(path)?.ok_or_else(|| {
            Failure::new(
                ERROR_IO,
                format!("{} is gone right after it was made", path.display()),
            )
        })
    }

    pub(crate) fn new_id(&self) -> Result<String, Failure> {
        let mut random = [0_u8; (ID_LEN - ID_TIME) / 2];
        File::open(RANDOM)
            .and_then(|mut source| source.read_exact(&mut random))
            .map_err(|error| Failure::io(RANDOM, &error))?;
        let tail: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let time = now().max(self.last_time()?);
        Ok(format!("{time:010x}{tail}"))
    }

    fn last_time(&self) -> Result<u64, Failure> {
        Ok(self
            .ids()?
            .last()
            .and_then(|id| u64::from_str_radix(&id[..ID_TIME], 16).ok())
            .map_or(0, |time| time.saturating_add(1)))
    }

    pub(crate) fn ids(&self) -> Result<Vec<String>, Failure> {
        let mut ids = Vec::new();
        for entry in Dir::read_from(&self.dir).map_err(|errno| self.failed(errno))? {
            let entry = entry.map_err(|errno| self.failed(errno))?;
            if let Some(id) = entry
                .file_name()
                .to_str()
                .ok()
                .and_then(|name| name.strip_suffix(JOB))
                .filter(|id| valid_id(id))
            {
                ids.push(id.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }

    pub(crate) fn job(&self, id: &str) -> Result<Option<Job>, Failure> {
        self.record(&named(id, JOB)?)
    }

    pub(crate) fn state(&self, id: &str) -> Result<Option<State>, Failure> {
        self.record(&named(id, STATE)?)
    }

    pub(crate) fn save_job(&self, job: &Job) -> Result<(), Failure> {
        self.write(&named(&job.id, JOB)?, job)
    }

    pub(crate) fn save_state(&self, id: &str, state: &State) -> Result<(), Failure> {
        self.write(&named(id, STATE)?, state)
    }

    pub(crate) fn flag(&self, name: &str) -> Result<(), Failure> {
        self.write(name, &true)
    }

    pub(crate) fn flagged(&self, name: &str) -> Result<bool, Failure> {
        Ok(self.record::<bool>(name)?.is_some())
    }

    pub(crate) fn unflag(&self, name: &str) -> Result<(), Failure> {
        match at::unlinkat(&self.dir, name, AtFlags::empty()) {
            Ok(()) => at::fsync(&self.dir).map_err(|errno| self.failed(errno)),
            Err(Errno::NOENT) => Ok(()),
            Err(errno) => Err(self.failed_at(name, errno)),
        }
    }

    pub(crate) fn start_log(&self, id: &str) -> Result<File, Failure> {
        let name = named(id, LOG)?;
        at::openat(
            &self.dir,
            &name,
            OFlags::WRONLY
                | OFlags::APPEND
                | OFlags::CREATE
                | OFlags::EXCL
                | OFlags::NOFOLLOW
                | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map(File::from)
        .map_err(|errno| self.failed_at(&name, errno))
    }

    pub(crate) fn page(&self, id: &str, from: u64, limit: u64) -> Result<Page, Failure> {
        let name = named(id, LOG)?;
        let Some((mut file, size)) = self.read(&name)? else {
            return Ok(Page {
                lines: Vec::new(),
                next: 0,
                more: false,
            });
        };
        let from = from.min(size);
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(from))
            .and_then(|_| file.take(limit).read_to_end(&mut bytes))
            .map_err(|error| Failure::io(self.path.join(&name).display(), &error))?;
        let whole = bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1);
        bytes.truncate(whole);
        let next = from + whole as u64;
        Ok(Page {
            lines: String::from_utf8_lossy(&bytes)
                .lines()
                .map(str::to_owned)
                .collect(),
            next,
            more: whole > 0 && next < size,
        })
    }

    pub(crate) fn last_sign(&self, id: &str) -> Result<Option<u64>, Failure> {
        let mut last = None;
        for part in [JOB, STATE, LOG] {
            let name = named(id, part)?;
            match at::statat(&self.dir, &name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => last = last.max(u64::try_from(stat.st_mtime).ok()),
                Err(Errno::NOENT) => {}
                Err(errno) => return Err(self.failed_at(&name, errno)),
            }
        }
        Ok(last)
    }

    pub(crate) fn prune(&self) -> Result<(), Failure> {
        let ids = self.ids()?;
        for id in &ids[..ids.len().saturating_sub(KEPT_JOBS)] {
            for part in PARTS {
                let name = named(id, part)?;
                match at::unlinkat(&self.dir, &name, AtFlags::empty()) {
                    Ok(()) | Err(Errno::NOENT) => {}
                    Err(errno) => tracing::warn!(
                        file = %self.path.join(&name).display(),
                        %errno,
                        "a file of an old software job could not be removed"
                    ),
                }
            }
        }
        Ok(())
    }

    fn record<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, Failure> {
        let Some((file, size)) = self.read(name)? else {
            return Ok(None);
        };
        let path = self.path.join(name);
        if size > RECORD_LIMIT {
            return Err(Failure::new(
                ERROR_IO,
                format!("{} is over {RECORD_LIMIT} bytes", path.display()),
            ));
        }
        let mut text = String::new();
        file.take(RECORD_LIMIT)
            .read_to_string(&mut text)
            .map_err(|error| Failure::io(path.display(), &error))?;
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|error| Failure::new(ERROR_IO, format!("{}: {error}", path.display())))
    }

    fn read(&self, name: &str) -> Result<Option<(File, u64)>, Failure> {
        let file = match at::openat(
            &self.dir,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(file) => file,
            Err(Errno::NOENT) => return Ok(None),
            Err(errno) => return Err(self.failed_at(name, errno)),
        };
        let stat = at::fstat(&file).map_err(|errno| self.failed_at(name, errno))?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
            || stat.st_uid != geteuid().as_raw()
            || shared(&stat)
        {
            return Err(Failure::policy(format!(
                "{} is not a file of the agent: it belongs to another user or others may write it",
                self.path.join(name).display()
            )));
        }
        let size = u64::try_from(stat.st_size).unwrap_or_default();
        Ok(Some((File::from(file), size)))
    }

    fn write<T: Serialize>(&self, name: &str, record: &T) -> Result<(), Failure> {
        let bytes = serde_json::to_vec(record)
            .map_err(|error| Failure::io(self.path.join(name).display(), &error.into()))?;
        if bytes.len() as u64 > RECORD_LIMIT {
            return Err(Failure::new(
                ERROR_IO,
                format!(
                    "{} would be over {RECORD_LIMIT} bytes",
                    self.path.join(name).display()
                ),
            ));
        }
        let temporary = format!("{name}{TEMPORARY}");
        match at::unlinkat(&self.dir, &temporary, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(errno) => return Err(self.failed_at(&temporary, errno)),
        }
        let file = at::openat(
            &self.dir,
            &temporary,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|errno| self.failed_at(&temporary, errno))?;
        let mut file = File::from(file);
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|error| Failure::io(self.path.join(&temporary).display(), &error))?;
        at::renameat(&self.dir, &temporary, &self.dir, name)
            .and_then(|()| at::fsync(&self.dir))
            .map_err(|errno| self.failed_at(name, errno))
    }

    fn failed(&self, errno: Errno) -> Failure {
        Failure::io(self.path.display(), &io::Error::from(errno))
    }

    fn failed_at(&self, name: &str, errno: Errno) -> Failure {
        Failure::io(self.path.join(name).display(), &io::Error::from(errno))
    }
}

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn shared(stat: &Stat) -> bool {
    Mode::from_raw_mode(stat.st_mode).intersects(Mode::WGRP | Mode::WOTH)
}

fn named(id: &str, part: &str) -> Result<String, Failure> {
    if valid_id(id) {
        Ok(format!("{id}{part}"))
    } else {
        Err(Failure::args("the job is not an id the agent gives"))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use super::*;

    fn job(id: &str) -> Job {
        Job {
            id: id.to_owned(),
            action: Action::Install,
            program: "php".to_owned(),
            modules: vec!["gd".to_owned()],
            port: None,
            created: 1,
            actor: "alice".to_owned(),
            level: "admin".to_owned(),
            request_id: "req-1".to_owned(),
            product: "panel".to_owned(),
            node: Some("01J9Q3W6B1R8N5X2K4T7M0V9Z3".parse().unwrap()),
        }
    }

    fn mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn records_are_private_to_the_agent_and_come_back_as_they_were_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs");
        assert!(Store::open(&path).unwrap().is_none());
        let store = Store::create(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o700);
        let id = store.new_id().unwrap();
        assert!(valid_id(&id), "{id}");
        store.save_job(&job(&id)).unwrap();
        let later = store.new_id().unwrap();
        assert!(later > id, "{later} after {id}");
        assert_eq!(store.job(&id).unwrap(), Some(job(&id)));
        assert_eq!(store.state(&id).unwrap(), None);
        let mut state = State::begun(5);
        state.mark(Step::Check, StepPhase::Running);
        store.save_state(&id, &state).unwrap();
        state.end(Phase::Failed, 9, Some(Failure::policy("no")));
        store.save_state(&id, &state).unwrap();
        assert_eq!(store.state(&id).unwrap(), Some(state));
        for entry in fs::read_dir(&path).unwrap() {
            let entry = entry.unwrap();
            assert_eq!(entry.metadata().unwrap().mode() & 0o777, 0o600, "{entry:?}");
            assert!(!entry.file_name().to_string_lossy().ends_with(TEMPORARY));
        }
        for bad in ["", "..", "../../etc/passwd", "ABCDEF0123456789", "0123"] {
            assert_eq!(store.job(bad).unwrap_err().key, "host.error.args", "{bad}");
        }
    }

    #[test]
    fn a_record_is_never_written_longer_than_it_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::create(&dir.path().join("jobs")).unwrap();
        let id = store.new_id().unwrap();
        let mut state = State::begun(1);
        state.end(
            Phase::Failed,
            2,
            Some(Failure::policy(format!("x{}", "é".repeat(200_000)))),
        );
        store.save_state(&id, &state).unwrap();
        let detail = store.state(&id).unwrap().unwrap().error.unwrap().detail;
        assert_eq!(detail, format!("x{}", "é".repeat(2047)));
        let mut long = job(&id);
        long.actor = "a".repeat(300 * 1024);
        assert_eq!(store.save_job(&long).unwrap_err().key, "host.error.io");
        assert_eq!(store.job(&id).unwrap(), None);
    }

    #[test]
    fn a_directory_others_can_write_or_reach_through_a_link_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs");
        Store::create(&path).unwrap();
        mode(&path, 0o770);
        assert_eq!(Store::open(&path).err().unwrap().key, "host.error.policy");
        assert_eq!(Store::create(&path).err().unwrap().key, "host.error.policy");
        mode(&path, 0o700);
        mode(dir.path(), 0o777);
        assert_eq!(Store::open(&path).err().unwrap().key, "host.error.policy");
        mode(dir.path(), 0o1777);
        assert!(Store::open(&path).unwrap().is_some());
        mode(dir.path(), 0o700);
        let link = dir.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(Store::open(&link).is_err());
        assert!(Store::create(&link).is_err());
    }

    #[test]
    fn a_record_that_is_a_link_or_writable_by_others_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs");
        let store = Store::create(&path).unwrap();
        let id = store.new_id().unwrap();
        store.save_job(&job(&id)).unwrap();
        let file = path.join(format!("{id}{JOB}"));
        mode(&file, 0o622);
        assert_eq!(store.job(&id).unwrap_err().key, "host.error.policy");
        let elsewhere = dir.path().join("elsewhere");
        fs::rename(&file, &elsewhere).unwrap();
        mode(&elsewhere, 0o600);
        symlink(&elsewhere, &file).unwrap();
        assert!(store.job(&id).is_err());
        let log = path.join(format!("{id}{LOG}"));
        symlink(&elsewhere, &log).unwrap();
        assert!(store.start_log(&id).is_err());
        assert!(store.page(&id, 0, 10).is_err());
    }

    #[test]
    fn a_log_is_read_in_pages_of_whole_lines_from_an_offset() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::create(&dir.path().join("jobs")).unwrap();
        let id = store.new_id().unwrap();
        let empty = store.page(&id, 7, 100).unwrap();
        assert!(empty.lines.is_empty() && empty.next == 0 && !empty.more);
        store
            .start_log(&id)
            .unwrap()
            .write_all(b"one\ntwo\nthree\nhal")
            .unwrap();
        let page = store.page(&id, 0, 9).unwrap();
        assert_eq!(
            (page.lines, page.next, page.more),
            (vec!["one".to_owned(), "two".to_owned()], 8, true)
        );
        let page = store.page(&id, 8, 100).unwrap();
        assert_eq!(page.lines, ["three"]);
        assert_eq!(page.next, 14);
        let page = store.page(&id, 14, 100).unwrap();
        assert_eq!((page.lines.len(), page.next, page.more), (0, 14, false));
        assert_eq!(store.page(&id, 9_999, 100).unwrap().next, 17);
    }

    #[test]
    fn only_the_last_jobs_are_kept_with_their_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs");
        let store = Store::create(&path).unwrap();
        for number in 0..KEPT_JOBS + 2 {
            let id = format!("{number:016x}");
            store.save_job(&job(&id)).unwrap();
            store.save_state(&id, &State::begun(1)).unwrap();
            store.start_log(&id).unwrap();
        }
        store.prune().unwrap();
        let ids = store.ids().unwrap();
        assert_eq!(ids.len(), KEPT_JOBS);
        assert_eq!(ids[0], format!("{:016x}", 2));
        assert_eq!(fs::read_dir(&path).unwrap().count(), KEPT_JOBS * 3);
    }
}
