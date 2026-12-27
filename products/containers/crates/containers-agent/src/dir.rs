use std::fs::{File, Permissions};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};
use std::path::{Component, Path, PathBuf};

use rustix::fs::{self as at, AtFlags, FileType, Mode, OFlags, RenameFlags};
use rustix::io::Errno;

use crate::error::Error;
use crate::rights::Rights;

pub(crate) const STATE_MODE: u32 = 0o600;

const STAGED: &str = ".new";
const PRIVATE_MODE: u32 = 0o700;
const PUBLIC_MODE: u32 = 0o755;
const A_FILE: &str = "a file";
const A_DIRECTORY: &str = "a directory";

type Rename = fn(&File, &str, &str) -> Result<(), Errno>;

#[derive(Debug)]
pub(crate) struct Dir {
    file: File,
    path: PathBuf,
    place: String,
    owner: u32,
}

#[derive(Debug)]
pub(crate) struct Walk {
    pub(crate) dir: Dir,
    pub(crate) above: Vec<Rights>,
}

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn reading() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC
}

fn creating() -> OFlags {
    OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn locking() -> OFlags {
    OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC
}

#[cfg(target_os = "linux")]
fn open_beneath(dir: &File, name: &str, flags: OFlags, mode: Mode) -> Result<OwnedFd, Errno> {
    use rustix::fs::ResolveFlags;

    let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS;
    match at::openat2(dir, name, flags, mode, resolve) {
        Err(Errno::NOSYS) => at::openat(dir, name, flags, mode),
        opened => opened,
    }
}

#[cfg(not(target_os = "linux"))]
fn open_beneath(dir: &File, name: &str, flags: OFlags, mode: Mode) -> Result<OwnedFd, Errno> {
    at::openat(dir, name, flags, mode)
}

fn rename_over(dir: &File, from: &str, to: &str) -> Result<(), Errno> {
    at::renameat(dir, from, dir, to)
}

fn refused(path: PathBuf, expected: &'static str, error: Errno) -> Error {
    match error {
        Errno::LOOP | Errno::MLINK | Errno::NOTDIR | Errno::ISDIR | Errno::NXIO => {
            Error::Kind { path, expected }
        }
        error => Error::io(path, error),
    }
}

pub(crate) fn descend(base: &Path, path: &Path, owner: u32) -> Result<Walk, Error> {
    if !path.is_absolute() {
        return Err(Error::NotPlain);
    }
    let mut dir = Dir::open(base, Path::new("/"), owner)?;
    let mut above = Vec::new();
    for component in path.components() {
        let name = match component {
            Component::RootDir => continue,
            Component::Normal(name) => name.to_str().ok_or(Error::NotPlain)?,
            Component::CurDir | Component::ParentDir | Component::Prefix(_) => {
                return Err(Error::NotPlain);
            }
        };
        let next = dir.expect_child(name)?;
        above.push(dir.rights()?);
        dir = next;
    }
    Ok(Walk { dir, above })
}

impl Dir {
    pub(crate) fn open(base: &Path, shown: &Path, owner: u32) -> Result<Self, Error> {
        let fd = at::open(base, directory(), Mode::empty())
            .map_err(|error| refused(shown.to_owned(), A_DIRECTORY, error))?;
        Ok(Self {
            file: File::from(fd),
            path: shown.to_owned(),
            place: String::new(),
            owner,
        })
    }

    pub(crate) fn top(mut self) -> Self {
        self.place.clear();
        self
    }

    pub(crate) fn file(&self) -> &File {
        &self.file
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn place_of(&self, name: &str) -> String {
        format!("{}{name}", self.place)
    }

    pub(crate) fn path_of(&self, name: &str) -> Result<PathBuf, Error> {
        if matches!(name, "" | "." | "..") || name.contains(['/', '\0']) {
            return Err(Error::NotPlain);
        }
        Ok(self.path.join(name))
    }

    pub(crate) fn rights(&self) -> Result<Rights, Error> {
        let meta = self
            .file
            .metadata()
            .map_err(|error| Error::io(&self.path, error))?;
        Ok(Rights::of(self.path.clone(), &meta))
    }

    pub(crate) fn private(self) -> Result<Self, Error> {
        let rights = self.rights()?;
        if rights.is_private(self.owner) {
            Ok(self)
        } else {
            Err(rights.refused(self.owner, "0700"))
        }
    }

    pub(crate) fn child(&self, name: &str) -> Result<Option<Self>, Error> {
        let path = self.path_of(name)?;
        match open_beneath(&self.file, name, directory(), Mode::empty()) {
            Ok(fd) => Ok(Some(Self {
                file: File::from(fd),
                path,
                place: format!("{}{name}/", self.place),
                owner: self.owner,
            })),
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(refused(path, A_DIRECTORY, error)),
        }
    }

    pub(crate) fn expect_child(&self, name: &str) -> Result<Self, Error> {
        self.child(name)?.ok_or_else(|| Error::Missing {
            path: self.path.join(name),
        })
    }

    pub(crate) fn ensure_private(&self, name: &str) -> Result<Self, Error> {
        self.ensure(name, PRIVATE_MODE)?.private()
    }

    pub(crate) fn ensure_public(&self, name: &str) -> Result<Self, Error> {
        self.ensure(name, PUBLIC_MODE)
    }

    fn ensure(&self, name: &str, mode: u32) -> Result<Self, Error> {
        if let Some(found) = self.child(name)? {
            return Ok(found);
        }
        match at::mkdirat(&self.file, name, Mode::RWXU) {
            Ok(()) => {
                let dir = self.expect_child(name)?;
                dir.file
                    .set_permissions(Permissions::from_mode(mode))
                    .map_err(|error| Error::io(&dir.path, error))?;
                self.sync()?;
                Ok(dir)
            }
            Err(Errno::EXIST) => self.expect_child(name),
            Err(error) => Err(Error::io(self.path.join(name), error)),
        }
    }

    pub(crate) fn make(&self, name: &str, mode: u32, uid: u32, gid: u32) -> Result<Self, Error> {
        let path = self.path_of(name)?;
        self.clear_staged()?;
        let made = self.stage_dir(mode, uid, gid).and_then(|()| {
            at::renameat_with(&self.file, STAGED, &self.file, name, RenameFlags::NOREPLACE)
                .map_err(|error| Error::io(path, error))
        });
        if let Err(error) = made {
            self.drop_staged();
            return Err(error);
        }
        self.sync()?;
        self.expect_child(name)
    }

    fn stage_dir(&self, mode: u32, uid: u32, gid: u32) -> Result<(), Error> {
        at::mkdirat(&self.file, STAGED, Mode::RWXU)
            .map_err(|error| Error::io(self.path.join(STAGED), error))?;
        let dir = self.expect_child(STAGED)?;
        fchown(&dir.file, Some(uid), Some(gid))
            .and_then(|()| dir.file.set_permissions(Permissions::from_mode(mode)))
            .and_then(|()| dir.file.sync_all())
            .map_err(|error| Error::io(&dir.path, error))
    }

    pub(crate) fn names(&self) -> Result<Vec<String>, Error> {
        let failed = |error: Errno| Error::io(&self.path, error);
        let mut names = Vec::new();
        for entry in at::Dir::read_from(&self.file).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name().to_string_lossy();
            if !matches!(&*name, "." | ".." | STAGED) {
                names.push(name.into_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    pub(crate) fn has(&self, name: &str) -> Result<bool, Error> {
        Ok(self.kind_of(name)?.is_some())
    }

    fn kind_of(&self, name: &str) -> Result<Option<FileType>, Error> {
        let path = self.path_of(name)?;
        match at::statat(&self.file, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode))),
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(Error::io(path, error)),
        }
    }

    pub(crate) fn still_holds(&self, name: &str, file: &File) -> Result<bool, Error> {
        let path = self.path_of(name)?;
        let named = match at::statat(&self.file, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(named) => named,
            Err(Errno::NOENT) => return Ok(false),
            Err(error) => return Err(Error::io(path, error)),
        };
        let held = at::fstat(file).map_err(|error| Error::io(path, error))?;
        Ok(named.st_dev == held.st_dev && named.st_ino == held.st_ino)
    }

    pub(crate) fn open_lock(&self, name: &str) -> Result<File, Error> {
        let path = self.path_of(name)?;
        let file = open_beneath(&self.file, name, locking(), Mode::RUSR | Mode::WUSR)
            .map(File::from)
            .map_err(|error| refused(path.clone(), A_FILE, error))?;
        self.checked(path, file, Some(STATE_MODE))
    }

    fn open_file(&self, name: &str, mode: Option<u32>) -> Result<Option<File>, Error> {
        let path = self.path_of(name)?;
        match open_beneath(&self.file, name, reading(), Mode::empty()) {
            Ok(fd) => self.checked(path, File::from(fd), mode).map(Some),
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(refused(path, A_FILE, error)),
        }
    }

    fn checked(&self, path: PathBuf, file: File, mode: Option<u32>) -> Result<File, Error> {
        let meta = file.metadata().map_err(|error| Error::io(&path, error))?;
        if !meta.is_file() {
            return Err(Error::Kind {
                path,
                expected: A_FILE,
            });
        }
        if let Some(mode) = mode
            && (meta.uid() != self.owner || meta.mode() & 0o7777 != mode)
        {
            return Err(Rights::of(path, &meta).refused(self.owner, &format!("{mode:04o}")));
        }
        Ok(file)
    }

    pub(crate) fn read(&self, name: &str, mode: u32, limit: u64) -> Result<Option<Vec<u8>>, Error> {
        match self.open_file(name, Some(mode))? {
            Some(file) => self.content(name, &file, limit).map(Some),
            None => Ok(None),
        }
    }

    pub(crate) fn read_of_any_owner(
        &self,
        name: &str,
        limit: u64,
    ) -> Result<Option<Vec<u8>>, Error> {
        match self.open_file(name, None)? {
            Some(file) => self.content(name, &file, limit).map(Some),
            None => Ok(None),
        }
    }

    fn content(&self, name: &str, file: &File, limit: u64) -> Result<Vec<u8>, Error> {
        let path = self.path_of(name)?;
        let mut bytes = Vec::new();
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| Error::io(&path, error))?;
        if bytes.len() as u64 > limit {
            return Err(Error::TooLarge { path, limit });
        }
        Ok(bytes)
    }

    pub(crate) fn write(&self, name: &str, bytes: &[u8], mode: u32) -> Result<(), Error> {
        self.write_with(name, bytes, mode, rename_over)
    }

    pub(crate) fn replace(&self, name: &str, bytes: &[u8], mode: u32) -> Result<(), Error> {
        self.open_file(name, None)?;
        self.put(name, bytes, mode, rename_over)
    }

    fn write_with(&self, name: &str, bytes: &[u8], mode: u32, rename: Rename) -> Result<(), Error> {
        self.open_file(name, Some(mode))?;
        self.put(name, bytes, mode, rename)
    }

    fn put(&self, name: &str, bytes: &[u8], mode: u32, rename: Rename) -> Result<(), Error> {
        let path = self.path_of(name)?;
        self.clear_staged()?;
        let placed = self.stage_file(bytes, mode).and_then(|()| {
            rename(&self.file, STAGED, name).map_err(|error| Error::io(path, error))
        });
        if let Err(error) = placed {
            self.drop_staged();
            return Err(error);
        }
        self.sync()
    }

    fn stage_file(&self, bytes: &[u8], mode: u32) -> Result<(), Error> {
        let path = self.path.join(STAGED);
        let mut file = open_beneath(&self.file, STAGED, creating(), Mode::RUSR | Mode::WUSR)
            .map(File::from)
            .map_err(|error| Error::io(&path, error))?;
        file.write_all(bytes)
            .and_then(|()| file.set_permissions(Permissions::from_mode(mode)))
            .and_then(|()| file.sync_all())
            .map_err(|error| Error::io(&path, error))
    }

    pub(crate) fn unlink(&self, name: &str) -> Result<bool, Error> {
        let path = self.path_of(name)?;
        match at::unlinkat(&self.file, name, AtFlags::empty()) {
            Ok(()) => Ok(true),
            Err(Errno::NOENT) => Ok(false),
            Err(error) => Err(Error::io(path, error)),
        }
    }

    pub(crate) fn remove(&self, name: &str) -> Result<bool, Error> {
        let removed = self.unlink(name)?;
        self.sync()?;
        Ok(removed)
    }

    pub(crate) fn remove_dir_of_files(&self, name: &str) -> Result<bool, Error> {
        let Some(dir) = self.child(name)? else {
            return Ok(false);
        };
        let dir = dir.private()?;
        for file in dir.names()? {
            dir.unlink(&file)?;
        }
        dir.clear_staged()?;
        at::unlinkat(&self.file, name, AtFlags::REMOVEDIR)
            .map_err(|error| Error::io(&dir.path, error))?;
        self.sync()?;
        Ok(true)
    }

    pub(crate) fn clear_staged(&self) -> Result<(), Error> {
        let flags = match self.kind_of(STAGED)? {
            None => return Ok(()),
            Some(FileType::Directory) => AtFlags::REMOVEDIR,
            Some(_) => AtFlags::empty(),
        };
        at::unlinkat(&self.file, STAGED, flags)
            .map_err(|error| Error::io(self.path.join(STAGED), error))
    }

    fn drop_staged(&self) {
        if let Err(error) = self.clear_staged() {
            tracing::warn!(%error, "an unfinished file of the container state stays until the next write");
        }
    }

    pub(crate) fn sync(&self) -> Result<(), Error> {
        self.file
            .sync_all()
            .map_err(|error| Error::io(&self.path, error))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    const LIMIT: u64 = 16;

    struct Room {
        temporary: tempfile::TempDir,
        dir: Dir,
    }

    fn room() -> Room {
        let temporary = tempfile::tempdir().unwrap();
        let owner = nix::unistd::geteuid().as_raw();
        let dir = Dir::open(temporary.path(), Path::new("/state"), owner).unwrap();
        Room { temporary, dir }
    }

    impl Room {
        fn at(&self, name: &str) -> PathBuf {
            self.temporary.path().join(name)
        }

        fn read(&self, name: &str) -> Result<Option<Vec<u8>>, Error> {
            self.dir.read(name, STATE_MODE, LIMIT)
        }
    }

    #[test]
    fn a_failed_rename_leaves_the_previous_file_and_nothing_beside_it() {
        let room = room();
        room.dir.write("5.json", b"before", STATE_MODE).unwrap();
        let failed = room
            .dir
            .write_with("5.json", b"after", STATE_MODE, |_, _, _| Err(Errno::IO));
        assert!(matches!(failed, Err(Error::Io { .. })), "{failed:?}");
        assert_eq!(room.read("5.json").unwrap().unwrap(), b"before");
        assert!(!room.at(STAGED).exists());
    }

    #[test]
    fn a_file_left_by_a_crash_is_not_listed_and_does_not_stop_the_next_write() {
        let room = room();
        fs::write(room.at(STAGED), b"half of a rec").unwrap();
        assert!(room.dir.names().unwrap().is_empty());
        room.dir.write("5.json", b"whole", STATE_MODE).unwrap();
        assert_eq!(room.read("5.json").unwrap().unwrap(), b"whole");
        assert!(!room.at(STAGED).exists());
    }

    #[test]
    fn a_link_is_neither_read_nor_written_through() {
        let room = room();
        let target = tempfile::NamedTempFile::new().unwrap();
        fs::write(target.path(), b"foreign").unwrap();
        symlink(target.path(), room.at("5.json")).unwrap();
        for refused in [
            room.read("5.json").map(drop),
            room.dir.write("5.json", b"ours", STATE_MODE),
            room.dir.open_lock("5.json").map(drop),
        ] {
            assert!(matches!(refused, Err(Error::Kind { .. })), "{refused:?}");
        }
        symlink(target.path(), room.at(STAGED)).unwrap();
        room.dir.write("6.json", b"ours", STATE_MODE).unwrap();
        assert_eq!(fs::read(target.path()).unwrap(), b"foreign");
        assert!(room.at("6.json").symlink_metadata().unwrap().is_file());
    }

    #[test]
    fn a_name_that_is_a_path_reaches_no_call() {
        let room = room();
        for name in ["", ".", "..", "a/b", "/etc", "a\0"] {
            for refused in [
                room.read(name).map(drop),
                room.dir.write(name, b"x", STATE_MODE),
                room.dir.child(name).map(drop),
                room.dir.make(name, 0o750, 0, 0).map(drop),
                room.dir.remove(name).map(drop),
            ] {
                assert!(matches!(refused, Err(Error::NotPlain)), "{name:?}");
            }
        }
    }

    #[test]
    fn a_file_is_read_up_to_its_limit_and_with_its_own_rights_only() {
        let room = room();
        room.dir.write("a", &[b'x'; 16], STATE_MODE).unwrap();
        assert_eq!(room.read("a").unwrap().unwrap().len(), 16);
        room.dir.write("a", &[b'x'; 17], STATE_MODE).unwrap();
        assert!(matches!(
            room.read("a"),
            Err(Error::TooLarge { limit: 16, .. })
        ));
        room.dir.write("b", b"x", STATE_MODE).unwrap();
        fs::set_permissions(room.at("b"), Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            room.read("b"),
            Err(Error::Open { mode: 0o644, .. })
        ));
        assert!(matches!(room.read("c"), Ok(None)));
    }
}
