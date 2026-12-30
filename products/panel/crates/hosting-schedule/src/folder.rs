use std::fs::{File, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};

use keel::prelude::*;
use rustix::fs::{self as at, AtFlags, Dir, Mode, OFlags};
use rustix::io::Errno;
use rustix::process::{getegid, geteuid};

use crate::ops::ERROR_IO;

const ABOVE: &str = "var/lib";
const ROOT: &str = "keel-schedule";
const STAGED: &str = ".new";
const ALONE: u32 = 0o600;

pub(crate) struct Folder {
    file: File,
    path: PathBuf,
}

impl Folder {
    pub(crate) fn of(base: &Path, name: &str) -> Result<Option<Self>, AgentOpError> {
        let Some(root) = Self::root(base)? else {
            return Ok(None);
        };
        let folder = root.closed()?.child(name)?;
        folder.map(Self::closed).transpose()
    }

    pub(crate) fn of_any_mode(base: &Path, name: &str) -> Result<Option<Self>, AgentOpError> {
        match Self::root(base)? {
            Some(root) => root.child(name),
            None => Ok(None),
        }
    }

    pub(crate) fn made(base: &Path, name: &str) -> Result<Self, AgentOpError> {
        let path = base.join(ABOVE);
        let above = Self::above(base)?.ok_or_else(|| broken(&path, "it is not there"))?;
        above.with(ROOT)?.with(name)
    }

    fn root(base: &Path) -> Result<Option<Self>, AgentOpError> {
        match Self::above(base)? {
            Some(above) => above.child(ROOT),
            None => Ok(None),
        }
    }

    fn above(base: &Path) -> Result<Option<Self>, AgentOpError> {
        let path = base.join(ABOVE);
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let opened = found(at::open(&path, flags, Mode::empty()));
        let file = opened.map_err(|error| failed(&path, &error))?;
        Ok(file.map(|file| Self { file, path }))
    }

    fn child(&self, name: &str) -> Result<Option<Self>, AgentOpError> {
        let path = self.path.join(name);
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let opened = at::openat(&self.file, name, flags, Mode::empty());
        let file = found(opened).map_err(|error| failed(&path, &error))?;
        Ok(file.map(|file| Self { file, path }))
    }

    fn with(&self, name: &str) -> Result<Self, AgentOpError> {
        if let Some(folder) = self.child(name)? {
            return folder.closed();
        }
        let failed = |error: io::Error| failed(&self.path.join(name), &error);
        match at::mkdirat(&self.file, name, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(error) => return Err(failed(error.into())),
        }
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

    pub(crate) fn names(&self) -> Result<Vec<String>, AgentOpError> {
        let unread = |error: Errno| failed(&self.path, &error.into());
        let mut names = Vec::new();
        for entry in Dir::read_from(&self.file).map_err(unread)? {
            let entry = entry.map_err(unread)?;
            names.extend(entry.file_name().to_str().ok().map(str::to_owned));
        }
        Ok(names)
    }

    pub(crate) fn size(&self, name: &str) -> Result<u64, AgentOpError> {
        let seen = at::statat(&self.file, name, AtFlags::SYMLINK_NOFOLLOW);
        let seen = seen.map_err(|error| failed(&self.path.join(name), &error.into()))?;
        u64::try_from(seen.st_size).map_err(|_| self.refused(name, "its size is below zero"))
    }

    pub(crate) fn read(&self, name: &str, most: u64) -> Result<Option<Vec<u8>>, AgentOpError> {
        let path = self.path.join(name);
        let opened = opened(&self.file, name).map_err(|error| failed(&path, &error))?;
        let Some(file) = opened else {
            return Ok(None);
        };
        let meta = file.metadata().map_err(|error| failed(&path, &error))?;
        let is_ours = meta.uid() == geteuid().as_raw() && meta.mode() & 0o777 == ALONE;
        if !meta.is_file() || !is_ours || meta.nlink() != 1 {
            return Err(broken(&path, "it is not a plain file of root alone"));
        }
        whole(file, most)
            .map(Some)
            .map_err(|error| failed(&path, &error))
    }

    pub(crate) fn replace(&self, name: &str, text: &[u8]) -> Result<(), AgentOpError> {
        let new = format!("{name}{STAGED}");
        let staged = || -> io::Result<()> {
            self.unlink(&new)?;
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mode = Mode::RUSR | Mode::WUSR;
            let mut file = File::from(at::openat(&self.file, new.as_str(), flags, mode)?);
            file.set_permissions(Permissions::from_mode(ALONE))?;
            file.write_all(text)?;
            file.sync_all()?;
            Ok(at::renameat(&self.file, new.as_str(), &self.file, name)?)
        };
        let path = self.path.join(name);
        if let Err(error) = staged() {
            let mut why = error.to_string();
            if let Err(stuck) = self.unlink(&new) {
                why = format!("{why}; {new} is left beside it: {stuck}");
            }
            return Err(broken(&path, &why));
        }
        self.file.sync_all().map_err(|error| failed(&path, &error))
    }

    pub(crate) fn set_aside(&self, name: &str, aside: &str) -> Result<(), AgentOpError> {
        let path = self.path.join(name);
        let failed = |error: io::Error| failed(&path, &error);
        let Some(file) = opened(&self.file, name).map_err(failed)? else {
            return Ok(());
        };
        let meta = file.metadata().map_err(failed)?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(broken(&path, "it is not a plain file, remove it by hand"));
        }
        fchown(&file, Some(geteuid().as_raw()), Some(getegid().as_raw()))
            .and_then(|()| file.set_permissions(Permissions::from_mode(ALONE)))
            .and_then(|()| Ok(at::renameat(&self.file, name, &self.file, aside)?))
            .and_then(|()| self.file.sync_all())
            .map_err(failed)
    }

    pub(crate) fn take_away(&self, name: &str) -> Result<(), AgentOpError> {
        let new = format!("{name}{STAGED}");
        for name in [name, &new] {
            self.unlink(name)
                .map_err(|error| failed(&self.path.join(name), &error))?;
        }
        self.settled()
    }

    pub(crate) fn drop_all<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), AgentOpError> {
        let mut dropped = false;
        for name in names {
            self.unlink(name)
                .map_err(|error| failed(&self.path.join(name), &error))?;
            dropped = true;
        }
        if dropped { self.settled() } else { Ok(()) }
    }

    pub(crate) fn drop_staged(&self) -> Result<(), AgentOpError> {
        let files = self.names()?;
        let staged = files.iter().filter(|file| file.ends_with(STAGED));
        self.drop_all(staged.map(String::as_str))
    }

    fn settled(&self) -> Result<(), AgentOpError> {
        self.file
            .sync_all()
            .map_err(|error| failed(&self.path, &error))
    }

    pub(crate) fn refused(&self, name: &str, why: &str) -> AgentOpError {
        broken(&self.path.join(name), why)
    }

    fn unlink(&self, name: &str) -> io::Result<()> {
        match at::unlinkat(&self.file, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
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

pub(crate) fn broken(path: &Path, why: &str) -> AgentOpError {
    AgentOpError::new(ERROR_IO, format!("{}: {why}", path.display()))
}

pub(crate) fn failed(path: &Path, error: &io::Error) -> AgentOpError {
    broken(path, &error.to_string())
}
