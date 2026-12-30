use std::collections::BTreeSet;
use std::fs::{File, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use keel::prelude::*;
use keel::sdk::serde_json;
use keel::types::without_value;
use rustix::fs::{self as at, AtFlags, Dir, Mode, OFlags};
use rustix::io::Errno;
use rustix::process::geteuid;

use crate::ops::ERROR_IO;
use crate::tasks::{Kind, List, Task};

const ABOVE: &str = "var/lib";
const ROOT: &str = "keel-schedule";
const ACCOUNTS: &str = "accounts";
const SUFFIX: &str = ".json";
const STAGED: &str = ".new";
const VERSION: u32 = 1;
const FILE_MAX: u64 = 4 * 1024 * 1024;
const NAME_MAX: usize = 32;

#[derive(Clone, Debug)]
pub(crate) struct Store {
    base: PathBuf,
}

#[derive(Debug)]
pub(crate) struct Kept {
    pub(crate) uid: u32,
    pub(crate) list: List,
}

struct Folder {
    file: File,
    path: PathBuf,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Head {
    version: u32,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Saved {
    #[serde(rename = "version")]
    _version: u32,
    account: String,
    uid: u32,
    closed: bool,
    tasks: Vec<Task>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Written<'a> {
    version: u32,
    account: &'a str,
    uid: u32,
    closed: bool,
    tasks: Vec<Line<'a>>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Line<'a> {
    id: Id,
    enabled: bool,
    kind: Kind,
    command: &'a str,
    schedule: &'a str,
    timezone: &'a str,
    run_seconds: u64,
    memory_mb: Option<u64>,
}

impl<'a> Line<'a> {
    fn of(task: &'a Task) -> Self {
        Self {
            id: task.id,
            enabled: task.enabled,
            kind: task.kind,
            command: task.command.expose(),
            schedule: &task.schedule,
            timezone: &task.timezone,
            run_seconds: task.run_seconds,
            memory_mb: task.memory_mb,
        }
    }
}

impl Store {
    pub(crate) fn at(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    pub(crate) fn names(&self) -> Result<BTreeSet<String>, AgentOpError> {
        let Some(folder) = self.accounts()? else {
            return Ok(BTreeSet::new());
        };
        let names = folder.names()?;
        let named = |file: String| file.strip_suffix(SUFFIX).map(str::to_owned);
        Ok(names
            .into_iter()
            .filter_map(named)
            .filter(|name| is_name(name))
            .collect())
    }

    pub(crate) fn read(&self, name: &str) -> Result<Option<Kept>, AgentOpError> {
        let file = file_of(name)?;
        let Some(folder) = self.accounts()? else {
            return Ok(None);
        };
        let Some(bytes) = folder.read(&file)? else {
            return Ok(None);
        };
        kept(name, &bytes)
            .map(Some)
            .map_err(|why| broken(&folder.path.join(&file), &why))
    }

    pub(crate) fn write(&self, name: &str, kept: &Kept) -> Result<(), AgentOpError> {
        let file = file_of(name)?;
        let text = serde_json::to_vec(&Written {
            version: VERSION,
            account: name,
            uid: kept.uid,
            closed: kept.list.is_closed(),
            tasks: kept.list.tasks().iter().map(Line::of).collect(),
        })
        .map_err(|error| AgentOpError::new(ERROR_IO, without_value(&error)))?;
        let folder = self.above()?.made(ROOT)?.made(ACCOUNTS)?;
        folder.replace(&file, &text)
    }

    pub(crate) fn remove(&self, name: &str) -> Result<(), AgentOpError> {
        let file = file_of(name)?;
        match self.accounts()? {
            Some(folder) => folder.take_away(&[&file]),
            None => Ok(()),
        }
    }

    pub(crate) fn forget(&self, name: &str) -> Result<(), AgentOpError> {
        let file = file_of(name)?;
        let Some(root) = self.above()?.child(ROOT)? else {
            return Ok(());
        };
        match root.child(ACCOUNTS)? {
            Some(folder) => folder.take_away(&[&file, STAGED]),
            None => Ok(()),
        }
    }

    fn accounts(&self) -> Result<Option<Folder>, AgentOpError> {
        let Some(root) = self.above()?.child(ROOT)? else {
            return Ok(None);
        };
        let accounts = root.closed()?.child(ACCOUNTS)?;
        accounts.map(Folder::closed).transpose()
    }

    fn above(&self) -> Result<Folder, AgentOpError> {
        let path = self.base.join(ABOVE);
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let opened = at::open(&path, flags, Mode::empty());
        let file = opened.map_err(|error| failed(&path, &error.into()))?.into();
        Ok(Folder { file, path })
    }
}

impl Folder {
    fn child(&self, name: &str) -> Result<Option<Self>, AgentOpError> {
        let path = self.path.join(name);
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let opened = at::openat(&self.file, name, flags, Mode::empty());
        let file = found(opened).map_err(|error| failed(&path, &error))?;
        Ok(file.map(|file| Self { file, path }))
    }

    fn made(&self, name: &str) -> Result<Self, AgentOpError> {
        if let Some(folder) = self.child(name)? {
            return folder.closed();
        }
        let failed = |error: io::Error| failed(&self.path.join(name), &error);
        at::mkdirat(&self.file, name, Mode::RWXU).map_err(|error| failed(error.into()))?;
        self.file.sync_all().map_err(failed)?;
        self.child(name)?
            .ok_or_else(|| failed(Errno::NOENT.into()))?
            .closed()
    }

    fn closed(self) -> Result<Self, AgentOpError> {
        let meta = self
            .file
            .metadata()
            .map_err(|error| failed(&self.path, &error))?;
        if meta.uid() != geteuid().as_raw() || meta.mode() & 0o777 != 0o700 {
            return Err(broken(&self.path, "it is not a directory of root alone"));
        }
        Ok(self)
    }

    fn names(&self) -> Result<Vec<String>, AgentOpError> {
        let unread = |error: Errno| failed(&self.path, &error.into());
        let mut names = Vec::new();
        for entry in Dir::read_from(&self.file).map_err(unread)? {
            let entry = entry.map_err(unread)?;
            names.extend(entry.file_name().to_str().ok().map(str::to_owned));
        }
        Ok(names)
    }

    fn read(&self, name: &str) -> Result<Option<Vec<u8>>, AgentOpError> {
        let path = self.path.join(name);
        let opened = opened(&self.file, name).map_err(|error| failed(&path, &error))?;
        let Some(file) = opened else {
            return Ok(None);
        };
        let meta = file.metadata().map_err(|error| failed(&path, &error))?;
        let is_ours = meta.uid() == geteuid().as_raw() && meta.mode() & 0o777 == 0o600;
        if !meta.is_file() || !is_ours || meta.nlink() != 1 {
            return Err(broken(&path, "it is not a plain file of root alone"));
        }
        whole(file, FILE_MAX)
            .map(Some)
            .map_err(|error| failed(&path, &error))
    }

    fn replace(&self, name: &str, text: &[u8]) -> Result<(), AgentOpError> {
        let staged = || -> io::Result<()> {
            self.unlink(STAGED)?;
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mode = Mode::RUSR | Mode::WUSR;
            let mut file = File::from(at::openat(&self.file, STAGED, flags, mode)?);
            file.set_permissions(Permissions::from_mode(0o600))?;
            file.write_all(text)?;
            file.sync_all()?;
            Ok(at::renameat(&self.file, STAGED, &self.file, name)?)
        };
        let path = self.path.join(name);
        if let Err(error) = staged() {
            let mut why = error.to_string();
            if let Err(stuck) = self.unlink(STAGED) {
                why = format!("{why}; {STAGED} is left beside it: {stuck}");
            }
            return Err(broken(&path, &why));
        }
        self.file.sync_all().map_err(|error| failed(&path, &error))
    }

    fn take_away(&self, names: &[&str]) -> Result<(), AgentOpError> {
        for name in names {
            self.unlink(name)
                .map_err(|error| failed(&self.path.join(name), &error))?;
        }
        self.file
            .sync_all()
            .map_err(|error| failed(&self.path, &error))
    }

    fn unlink(&self, name: &str) -> io::Result<()> {
        match at::unlinkat(&self.file, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

pub(crate) fn is_name(name: &str) -> bool {
    let is_plain = |byte: u8| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
    };
    (1..=NAME_MAX).contains(&name.len())
        && name.bytes().all(is_plain)
        && name.starts_with(|first: char| first.is_ascii_lowercase() || first == '_')
}

pub(crate) fn opened(folder: &File, name: &str) -> io::Result<Option<File>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    found(at::openat(folder, name, flags, Mode::empty()))
}

pub(crate) fn whole(file: File, most: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(most + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > most {
        let why = format!("it is over {most} bytes");
        return Err(io::Error::new(io::ErrorKind::InvalidData, why));
    }
    Ok(bytes)
}

fn found(opened: Result<OwnedFd, Errno>) -> io::Result<Option<File>> {
    match opened {
        Ok(opened) => Ok(Some(File::from(opened))),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn file_of(name: &str) -> Result<String, AgentOpError> {
    if is_name(name) {
        Ok(format!("{name}{SUFFIX}"))
    } else {
        Err(AgentOpError::new(
            ERROR_IO,
            "a schedule is kept by the name of an account, and this is none",
        ))
    }
}

fn kept(name: &str, bytes: &[u8]) -> Result<Kept, String> {
    let unread = |error: serde_json::Error| without_value(&error);
    let head: Head = serde_json::from_slice(bytes).map_err(unread)?;
    if head.version != VERSION {
        return Err(format!("it has the version {}", head.version));
    }
    let saved: Saved = serde_json::from_slice(bytes).map_err(unread)?;
    if saved.account != name {
        return Err("it was written for another account".to_owned());
    }
    Ok(Kept {
        uid: saved.uid,
        list: List::of(saved.closed, saved.tasks)?,
    })
}

fn broken(path: &Path, why: &str) -> AgentOpError {
    AgentOpError::new(ERROR_IO, format!("{}: {why}", path.display()))
}

fn failed(path: &Path, error: &io::Error) -> AgentOpError {
    broken(path, &error.to_string())
}
