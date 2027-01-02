use std::fs::{File, Metadata, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};

use keel::prelude::*;
use rustix::fs::{self as at, AtFlags, Dir, Mode, OFlags};
use rustix::io::Errno;
use rustix::process::geteuid;

use super::ERROR_IO;

const ABOVE: &str = "var/lib";
const LIB: &str = "keel-access";
const OF_OTHERS: u32 = 0o022;
const READ_BY_ITS_GROUP: u32 = 0o640;
const PASSED_BY_ALL: u32 = 0o755;

pub(super) struct Folder {
    file: File,
    path: PathBuf,
}

impl Folder {
    pub(super) fn of(base: &Path, name: &str) -> Result<Option<Self>, AgentOpError> {
        let path = base.join(ABOVE);
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let opened = found(at::open(&path, flags, Mode::empty()));
        let file = opened.map_err(|error| failed(&path, &error))?;
        match file.map(|file| Self { file, path }) {
            Some(above) => match above.child(LIB)? {
                Some(lib) => lib.child(name),
                None => Ok(None),
            },
            None => Ok(None),
        }
    }

    pub(super) fn child(&self, name: &str) -> Result<Option<Self>, AgentOpError> {
        let path = self.path.join(name);
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let opened = at::openat(&self.file, name, flags, Mode::empty());
        let Some(file) = found(opened).map_err(|error| failed(&path, &error))? else {
            return Ok(None);
        };
        let meta = file.metadata().map_err(|error| failed(&path, &error))?;
        if !is_of_root(&meta) || meta.mode() & OF_OTHERS != 0 {
            return Err(broken(
                &path,
                "it is not a directory that root alone may change",
            ));
        }
        Ok(Some(Self { file, path }))
    }

    pub(super) fn with(&self, name: &str) -> Result<Self, AgentOpError> {
        let failed = |error: io::Error| failed(&self.path.join(name), &error);
        let folder = match self.child(name)? {
            Some(folder) => folder,
            None => {
                at::mkdirat(&self.file, name, Mode::RWXU).map_err(|error| failed(error.into()))?;
                let made = self.child(name)?;
                made.ok_or_else(|| failed(Errno::NOENT.into()))?
            }
        };
        let passed = Permissions::from_mode(PASSED_BY_ALL);
        folder.file.set_permissions(passed).map_err(failed)?;
        Ok(folder)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn names(&self) -> Result<Vec<String>, AgentOpError> {
        let unread = |error: Errno| failed(&self.path, &error.into());
        let mut names = Vec::new();
        for entry in Dir::read_from(&self.file).map_err(unread)? {
            let entry = entry.map_err(unread)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if ![".", ".."].contains(&name.as_str()) {
                names.push(name);
            }
        }
        Ok(names)
    }

    pub(super) fn read(
        &self,
        name: &str,
        most: u64,
    ) -> Result<Option<(Vec<u8>, u32)>, AgentOpError> {
        let path = self.path.join(name);
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let opened = found(at::openat(&self.file, name, flags, Mode::empty()));
        let Some(file) = opened.map_err(|error| failed(&path, &error))? else {
            return Ok(None);
        };
        let meta = file.metadata().map_err(|error| failed(&path, &error))?;
        let is_ours = is_of_root(&meta) && meta.mode() & 0o7777 == READ_BY_ITS_GROUP;
        if !meta.is_file() || !is_ours || meta.nlink() != 1 {
            return Err(broken(&path, "it is not a file the agent has written"));
        }
        whole(file, most)
            .map(|bytes| Some((bytes, meta.gid())))
            .map_err(|error| failed(&path, &error))
    }

    pub(super) fn replace(&self, name: &str, text: &[u8], group: u32) -> Result<(), AgentOpError> {
        let new = staged(name);
        let written = || -> io::Result<()> {
            self.unlink(&new)?;
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mode = Mode::RUSR | Mode::WUSR;
            let mut file = File::from(at::openat(&self.file, new.as_str(), flags, mode)?);
            file.write_all(text)?;
            fchown(&file, Some(geteuid().as_raw()), Some(group))?;
            file.set_permissions(Permissions::from_mode(READ_BY_ITS_GROUP))?;
            file.sync_all()?;
            Ok(at::renameat(&self.file, new.as_str(), &self.file, name)?)
        };
        let path = self.path.join(name);
        if let Err(error) = written() {
            let mut why = error.to_string();
            if let Err(stuck) = self.unlink(&new) {
                why = format!("{why}; {new} is left beside it: {stuck}");
            }
            return Err(broken(&path, &why));
        }
        self.settled()
    }

    pub(super) fn take_away(&self, name: &str) -> Result<(), AgentOpError> {
        for name in [name, &staged(name)] {
            self.unlink(name)
                .map_err(|error| failed(&self.path.join(name), &error))?;
        }
        self.settled()
    }

    pub(super) fn take_away_empty(&self, name: &str) -> Result<(), AgentOpError> {
        match at::unlinkat(&self.file, name, AtFlags::REMOVEDIR) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(error) => Err(failed(&self.path.join(name), &error.into())),
        }
    }

    fn settled(&self) -> Result<(), AgentOpError> {
        self.file
            .sync_all()
            .map_err(|error| failed(&self.path, &error))
    }

    fn unlink(&self, name: &str) -> io::Result<()> {
        match at::unlinkat(&self.file, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(Errno::ISDIR) => {
                let path = self.path.join(name);
                tracing::warn!(path = %path.display(), "a directory lies where the keys of an account belong; it lets nobody in and stays");
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }
}

fn staged(name: &str) -> String {
    format!(".{name}.new")
}

fn is_of_root(meta: &Metadata) -> bool {
    meta.uid() == geteuid().as_raw()
}

fn whole(file: File, most: u64) -> io::Result<Vec<u8>> {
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

pub(super) fn broken(path: &Path, why: &str) -> AgentOpError {
    AgentOpError::new(ERROR_IO, format!("{}: {why}", path.display()))
}

pub(super) fn failed(path: &Path, error: &io::Error) -> AgentOpError {
    broken(path, &error.to_string())
}
