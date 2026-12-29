use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{self as at, AtFlags, FlockOperation, Mode, OFlags, RenameFlags};
use rustix::io::Errno;

use crate::faults;
use crate::store::StoreError;

const LIMIT: u64 = 8 << 20;
const STAGED: &str = ".new";
const POLL: Duration = Duration::from_millis(20);

#[derive(Debug)]
pub(crate) struct Dir {
    file: File,
    path: PathBuf,
    owner: u32,
}

#[derive(Debug)]
pub(crate) struct Gate<'a>(&'a Dir);

impl Drop for Gate<'_> {
    fn drop(&mut self) {
        if let Err(error) = at::flock(&self.0.file, FlockOperation::Unlock) {
            tracing::error!(%error, "the gate of the firewall stays shut");
        }
    }
}

pub(crate) fn hold(file: &File, path: &Path, patience: Duration) -> Result<(), StoreError> {
    let deadline = Instant::now() + patience;
    loop {
        match at::flock(file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(()),
            Err(Errno::WOULDBLOCK | Errno::INTR) => {}
            Err(error) => return Err(StoreError::disk(path, error)),
        }
        if Instant::now() >= deadline {
            return Err(StoreError::Busy);
        }
        thread::sleep(POLL);
    }
}

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn opened(path: &Path) -> Result<Option<File>, StoreError> {
    match at::open(path, directory(), Mode::empty()) {
        Ok(fd) => Ok(Some(File::from(fd))),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(StoreError::disk(path, error)),
    }
}

impl Dir {
    pub(crate) fn open(path: &Path, owner: u32) -> Result<Option<Self>, StoreError> {
        opened(path)?
            .map(|file| Self::checked(file, path.to_owned(), owner))
            .transpose()
    }

    pub(crate) fn open_as_it_is(path: &Path) -> Result<Option<Self>, StoreError> {
        let Some(file) = opened(path)? else {
            return Ok(None);
        };
        let owner = file
            .metadata()
            .map_err(|error| StoreError::disk(path, error))?
            .uid();
        Ok(Some(Self {
            file,
            path: path.to_owned(),
            owner,
        }))
    }

    pub(crate) fn ensure(path: &Path, owner: u32) -> Result<Self, StoreError> {
        if let Some(found) = Self::open(path, owner)? {
            return Ok(found);
        }
        match at::mkdir(path, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(error) => return Err(StoreError::disk(path, error)),
        }
        if let Some(parent) = path.parent() {
            File::open(parent)
                .and_then(|parent| parent.sync_all())
                .map_err(|error| StoreError::disk(parent, error))?;
        }
        Self::open(path, owner)?.ok_or_else(|| StoreError::disk(path, Errno::NOENT))
    }

    fn checked(file: File, path: PathBuf, owner: u32) -> Result<Self, StoreError> {
        let meta = file
            .metadata()
            .map_err(|error| StoreError::disk(&path, error))?;
        if meta.uid() != owner || meta.mode() & 0o777 != 0o700 {
            return Err(StoreError::broken(
                &path,
                "it is open to somebody besides root",
            ));
        }
        Ok(Self { file, path, owner })
    }

    pub(crate) fn gate(&self, patience: Duration) -> Result<Gate<'_>, StoreError> {
        hold(&self.file, &self.path, patience).map(|()| Gate(self))
    }

    pub(crate) fn path_of(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn told(&self, name: &str) -> impl Fn(io::Error) -> StoreError {
        let path = self.path_of(name);
        move |error| StoreError::disk(&path, error)
    }

    pub(crate) fn child(&self, name: &str) -> Result<Option<Self>, StoreError> {
        match at::openat(&self.file, name, directory(), Mode::empty()) {
            Ok(fd) => Self::checked(File::from(fd), self.path_of(name), self.owner).map(Some),
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(StoreError::disk(&self.path_of(name), error)),
        }
    }

    pub(crate) fn make(&self, name: &str) -> Result<Self, StoreError> {
        faults::before(&format!("make {name}")).map_err(self.told(name))?;
        at::mkdirat(&self.file, name, Mode::RWXU)
            .map_err(|error| StoreError::disk(&self.path_of(name), error))?;
        self.child(name)?
            .ok_or_else(|| StoreError::disk(&self.path_of(name), Errno::NOENT))
    }

    pub(crate) fn names(&self) -> Result<Vec<String>, StoreError> {
        let failed = |error: Errno| StoreError::disk(&self.path, error);
        let mut names = Vec::new();
        for entry in at::Dir::read_from(&self.file).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name().to_string_lossy();
            if !matches!(&*name, "." | "..") {
                names.push(name.into_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    pub(crate) fn lock_file(&self, name: &str) -> Result<File, StoreError> {
        let flags = OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        at::openat(&self.file, name, flags, Mode::RUSR | Mode::WUSR)
            .map(File::from)
            .map_err(|error| StoreError::disk(&self.path_of(name), error))
    }

    pub(crate) fn still_holds(&self, name: &str, file: &File) -> Result<bool, StoreError> {
        let failed = |error: Errno| StoreError::disk(&self.path_of(name), error);
        let named = match at::statat(&self.file, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(named) => named,
            Err(Errno::NOENT) => return Ok(false),
            Err(error) => return Err(failed(error)),
        };
        let held = at::fstat(file).map_err(failed)?;
        Ok(named.st_dev == held.st_dev && named.st_ino == held.st_ino)
    }

    pub(crate) fn read(&self, name: &str) -> Result<String, StoreError> {
        let path = self.path_of(name);
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = match at::openat(&self.file, name, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) => return Err(StoreError::broken(&path, "it does not exist")),
            Err(error) => return Err(StoreError::disk(&path, error)),
        };
        let meta = file.metadata().map_err(self.told(name))?;
        if !meta.is_file() || meta.uid() != self.owner || meta.mode() & 0o777 != 0o600 {
            return Err(StoreError::broken(&path, "it is not a file of root alone"));
        }
        let mut bytes = Vec::new();
        file.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(self.told(name))?;
        if bytes.len() as u64 > LIMIT {
            return Err(StoreError::broken(&path, "it is too large"));
        }
        String::from_utf8(bytes).map_err(|_| StoreError::broken(&path, "it is not text"))
    }

    pub(crate) fn write(&self, name: &str, text: &str) -> Result<(), StoreError> {
        faults::before(&format!("write {name}")).map_err(self.told(name))?;
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut file = at::openat(&self.file, name, flags, Mode::RUSR | Mode::WUSR)
            .map(File::from)
            .map_err(|error| StoreError::disk(&self.path_of(name), error))?;
        file.write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(self.told(name))
    }

    pub(crate) fn replace(&self, name: &str, text: &str) -> Result<(), StoreError> {
        self.unlink(STAGED)?;
        self.write(STAGED, text)?;
        self.rename(STAGED, name)
    }

    fn stage(&self, target: &str, name: &str) -> Result<(), StoreError> {
        self.unlink(STAGED)?;
        faults::before(&format!("link {name}")).map_err(self.told(name))?;
        at::symlinkat(target, &self.file, STAGED)
            .map_err(|error| StoreError::disk(&self.path_of(name), error))
    }

    pub(crate) fn link(&self, target: &str, name: &str) -> Result<(), StoreError> {
        self.stage(target, name)?;
        self.rename(STAGED, name)
    }

    pub(crate) fn relink(&self, target: &str, name: &str) -> Result<(), StoreError> {
        self.stage(target, name)?;
        faults::before(&format!("swap {name}")).map_err(self.told(name))?;
        at::renameat_with(&self.file, STAGED, &self.file, name, RenameFlags::EXCHANGE)
            .map_err(|error| StoreError::disk(&self.path_of(name), error))?;
        self.unlink(STAGED)?;
        self.sync()
    }

    pub(crate) fn target_of(&self, name: &str) -> Result<Option<String>, StoreError> {
        let path = self.path_of(name);
        match at::readlinkat(&self.file, name, Vec::new()) {
            Ok(target) => match target.into_string() {
                Ok(target) => Ok(Some(target)),
                Err(_) => Err(StoreError::broken(&path, "it leads to no version")),
            },
            Err(Errno::NOENT) => Ok(None),
            Err(Errno::INVAL) => Err(StoreError::broken(&path, "it is not a link")),
            Err(error) => Err(StoreError::disk(&path, error)),
        }
    }

    pub(crate) fn rename(&self, from: &str, to: &str) -> Result<(), StoreError> {
        faults::before(&format!("rename {from} {to}")).map_err(self.told(to))?;
        at::renameat(&self.file, from, &self.file, to)
            .map_err(|error| StoreError::disk(&self.path_of(to), error))?;
        self.sync()
    }

    pub(crate) fn unlink(&self, name: &str) -> Result<bool, StoreError> {
        match at::statat(&self.file, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => {}
            Err(Errno::NOENT) => return Ok(false),
            Err(error) => return Err(StoreError::disk(&self.path_of(name), error)),
        }
        faults::before(&format!("unlink {name}")).map_err(self.told(name))?;
        at::unlinkat(&self.file, name, AtFlags::empty())
            .map_err(|error| StoreError::disk(&self.path_of(name), error))?;
        Ok(true)
    }

    pub(crate) fn remove(&self, name: &str) -> Result<(), StoreError> {
        let Some(dir) = self.child(name)? else {
            return Ok(());
        };
        for file in dir.names()? {
            dir.unlink(&file)?;
        }
        faults::before(&format!("remove {name}")).map_err(self.told(name))?;
        at::unlinkat(&self.file, name, AtFlags::REMOVEDIR)
            .map_err(|error| StoreError::disk(&self.path_of(name), error))?;
        self.sync()
    }

    pub(crate) fn sync(&self) -> Result<(), StoreError> {
        self.file
            .sync_all()
            .map_err(|error| StoreError::disk(&self.path, error))
    }
}
