use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use keel_types::{AgentJob, JobUser};
use nix::fcntl::OFlag;
use nix::unistd::geteuid;
use serde::{Deserialize, Serialize};

use super::unit;
use crate::ops::files::place;
use crate::protocol::{ERROR_EXISTS, ERROR_IO, Failure};

const VERSION: u32 = 1;
const JOB: &str = "job.json";
const CANCELLED: &str = "cancelled";
const ENDED: &str = "ended";
const REPORT: &str = "report";
const HOSTS: &str = "hosts";
const FILES: [&str; 8] = [
    JOB,
    ".job.json.tmp",
    HOSTS,
    ".hosts.tmp",
    REPORT,
    CANCELLED,
    "ended.new",
    ENDED,
];
pub(super) const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;
const HOSTS_MODE: u32 = 0o644;
const WRITABLE_BY_OTHERS: u32 = 0o022;
const READ_LIMIT: u64 = 16 * 1024;

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Started {
    version: u32,
    pub(super) digest: String,
    pub(super) unit: String,
    pub(super) started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) journal: Option<String>,
}

impl Started {
    pub(super) fn now(digest: String, unit: String, journal: Option<String>) -> Self {
        Self {
            version: VERSION,
            digest,
            unit,
            started_at: Utc::now(),
            journal,
        }
    }
}

pub(super) struct Record {
    dir: PathBuf,
}

impl Record {
    pub(super) fn of(jobs: &Path, product: &str, id: &str) -> Self {
        Self {
            dir: jobs.join(product).join(id),
        }
    }

    pub(super) fn exists(&self) -> Result<bool, Failure> {
        for level in levels(&self.dir) {
            if !ours(level)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn create(&self) -> Result<(), Failure> {
        let mut above = levels(&self.dir);
        above.pop();
        for level in above {
            made(level, DIR_MODE)?;
        }
        DirBuilder::new()
            .mode(DIR_MODE)
            .create(&self.dir)
            .map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    Failure::new(
                        ERROR_EXISTS,
                        format!("{} is there already", self.dir.display()),
                    )
                } else {
                    Failure::io(self.dir.display(), &error)
                }
            })
    }

    pub(super) fn begin(&self, started: &Started) -> Result<(), Failure> {
        let path = self.dir.join(JOB);
        let text = serde_json::to_vec(started)
            .map_err(|error| Failure::new(ERROR_IO, format!("{}: {error}", path.display())))?;
        place(&path, &text, FILE_MODE, None)
    }

    pub(super) fn place_hosts(&self, text: &str) -> Result<PathBuf, Failure> {
        let path = self.dir.join(HOSTS);
        place(&path, text.as_bytes(), HOSTS_MODE, None)?;
        Ok(path)
    }

    pub(super) fn started(&self) -> Result<Option<Started>, Failure> {
        if !self.exists()? {
            return Ok(None);
        }
        let path = self.dir.join(JOB);
        let Some((text, _)) = read(&path)? else {
            return Ok(None);
        };
        serde_json::from_str::<Started>(&text)
            .map_err(|error| error.to_string())
            .and_then(|started| {
                if started.version == VERSION {
                    Ok(Some(started))
                } else {
                    Err(format!("the version {} is not known", started.version))
                }
            })
            .map_err(|detail| Failure::new(ERROR_IO, format!("{}: {detail}", path.display())))
    }

    pub(super) fn ended(&self) -> Result<Option<(String, SystemTime)>, Failure> {
        read(&self.dir.join(ENDED))
    }

    pub(super) fn report(&self) -> Result<String, Failure> {
        Ok(read(&self.dir.join(REPORT))?
            .map(|(text, _)| text)
            .unwrap_or_default())
    }

    pub(super) fn cancelled(&self) -> Result<bool, Failure> {
        Ok(read(&self.dir.join(CANCELLED))?.is_some())
    }

    pub(super) fn mark_cancelled(&self) -> Result<bool, Failure> {
        let path = self.dir.join(CANCELLED);
        match written(&path, &[]) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(Failure::io(path.display(), &error)),
        }
    }

    pub(super) fn unmark_cancelled(&self) -> Result<(), Failure> {
        removed(&self.dir.join(CANCELLED))
    }

    pub(super) fn remove(&self) -> Result<(), Failure> {
        for name in FILES {
            removed(&self.dir.join(name))?;
        }
        fs::remove_dir(&self.dir).map_err(|error| Failure::io(self.dir.display(), &error))
    }
}

pub(super) fn ids(jobs: &Path, product: &str) -> Result<Vec<String>, Failure> {
    let dir = jobs.join(product);
    if !ours(jobs)? || !ours(&dir)? {
        return Ok(Vec::new());
    }
    Ok(names(&dir)?
        .into_iter()
        .filter(|name| unit::valid_id(name))
        .collect())
}

pub(super) struct Credentials {
    dir: PathBuf,
}

impl Credentials {
    pub(super) fn dir(root: &Path, label: &str) -> PathBuf {
        root.join(label)
    }

    pub(super) fn place(root: &Path, label: &str, job: &AgentJob) -> Result<Option<Self>, Failure> {
        let of_an_account = matches!(job.user, JobUser::Account { .. });
        if job.credentials.is_empty() && !of_an_account {
            return Ok(None);
        }
        if let Some(parent) = root.parent() {
            made(parent, DIR_MODE)?;
        }
        made(root, DIR_MODE)?;
        let dir = Self::dir(root, label);
        clear(&dir)?;
        made(&dir, DIR_MODE)?;
        let placed = Self { dir };
        for credential in &job.credentials {
            let path = placed.dir.join(&credential.name);
            written(&path, &credential.bytes)
                .map_err(|error| Failure::io(path.display(), &error))?;
        }
        Ok(Some(placed))
    }
}

impl Drop for Credentials {
    fn drop(&mut self) {
        if let Err(failure) = clear(&self.dir) {
            tracing::error!(detail = %failure.detail, "could not delete the credentials of a job");
        }
    }
}

pub(super) fn empty_credentials(root: &Path) -> Result<(), Failure> {
    let Some(parent) = root.parent() else {
        return Ok(());
    };
    if !ours(parent)? || !ours(root)? {
        return Ok(());
    }
    for name in names(root)? {
        if unit::is_label(&name) {
            clear(&root.join(name))?;
        }
    }
    Ok(())
}

fn clear(dir: &Path) -> Result<(), Failure> {
    if !ours(dir)? {
        return Ok(());
    }
    for name in names(dir)? {
        if unit::valid_name(&name) {
            removed(&dir.join(name))?;
        }
    }
    fs::remove_dir(dir).map_err(|error| Failure::io(dir.display(), &error))
}

fn levels(dir: &Path) -> Vec<&Path> {
    let mut levels: Vec<&Path> = dir.ancestors().take(4).collect();
    levels.reverse();
    levels
}

fn ours(dir: &Path) -> Result<bool, Failure> {
    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Failure::io(dir.display(), &error)),
    };
    if meta.is_dir() && meta.uid() == geteuid().as_raw() && meta.mode() & WRITABLE_BY_OTHERS == 0 {
        Ok(true)
    } else {
        Err(Failure::new(
            ERROR_IO,
            format!(
                "{} is not a directory of the agent: it is a link or a file, belongs to another user or others may write it",
                dir.display()
            ),
        ))
    }
}

pub(super) fn made(dir: &Path, mode: u32) -> Result<(), Failure> {
    if ours(dir)? {
        return Ok(());
    }
    match DirBuilder::new().mode(mode).create(dir) {
        Ok(()) => fs::set_permissions(dir, fs::Permissions::from_mode(mode))
            .map_err(|error| Failure::io(dir.display(), &error)),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => ours(dir).map(drop),
        Err(error) => Err(Failure::io(dir.display(), &error)),
    }
}

fn names(dir: &Path) -> Result<Vec<String>, Failure> {
    fs::read_dir(dir)
        .and_then(|entries| {
            entries
                .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
                .collect()
        })
        .map_err(|error| Failure::io(dir.display(), &error))
}

fn written(path: &Path, bytes: &[u8]) -> io::Result<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .custom_flags(OFlag::O_NOFOLLOW.bits())
        .open(path)?
        .write_all(bytes)
}

pub(super) fn removed(path: &Path) -> Result<(), Failure> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(Failure::io(path.display(), &error))
        }
        _ => Ok(()),
    }
}

pub(super) fn read(path: &Path) -> Result<Option<(String, SystemTime)>, Failure> {
    let failed = |error: io::Error| Failure::io(path.display(), &error);
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(error)),
    };
    let modified = file
        .metadata()
        .and_then(|meta| meta.modified())
        .map_err(failed)?;
    let mut bytes = Vec::new();
    file.take(READ_LIMIT)
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    Ok(Some((
        String::from_utf8_lossy(&bytes).into_owned(),
        modified,
    )))
}
