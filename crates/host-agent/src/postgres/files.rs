use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};

use nix::unistd::geteuid;
use rustix::fs::{self as at, AtFlags, Dir, FileType, Gid, Mode, OFlags, Stat, Uid};
use rustix::io::Errno;
use rustix::path::Arg;

use crate::protocol::{ERROR_IO, Failure};

pub(super) const PUBLIC: Mode = Mode::from_raw_mode(0o644);
pub(super) const SHARED: Mode = Mode::from_raw_mode(0o640);
const FOLDER: Mode = Mode::from_raw_mode(0o755);
const READ_LIMIT: u64 = 64 * 1024;
const DEEPEST: usize = 64;

pub(super) struct Folder {
    path: PathBuf,
    fd: OwnedFd,
}

pub(super) enum Found {
    Nothing,
    Odd,
    File { text: String, own: bool },
}

impl Folder {
    pub(super) fn open(path: &Path) -> Result<Option<Self>, Failure> {
        match at::open(path, directory(), Mode::empty()) {
            Ok(fd) => Ok(Some(Self {
                path: path.to_owned(),
                fd,
            })),
            Err(Errno::NOENT) => Ok(None),
            Err(errno) => Err(failed(path, errno)),
        }
    }

    pub(super) fn make(path: &Path) -> Result<Self, Failure> {
        std::fs::create_dir_all(path).map_err(|error| Failure::io(path.display(), &error))?;
        Self::open(path)?.ok_or_else(|| gone(path))
    }

    pub(super) fn inner<N: Arg + Copy>(&self, name: N) -> Result<Option<Self>, Failure> {
        let path = self.at(name);
        match at::openat(&self.fd, name, directory(), Mode::empty()) {
            Ok(fd) => Ok(Some(Self { path, fd })),
            Err(Errno::NOENT) => Ok(None),
            Err(errno) => Err(failed(&path, errno)),
        }
    }

    pub(super) fn make_inner(&self, name: &str) -> Result<Self, Failure> {
        let path = self.path.join(name);
        match at::mkdirat(&self.fd, name, FOLDER) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(errno) => return Err(failed(&path, errno)),
        }
        self.inner(name)?.ok_or_else(|| gone(&path))
    }

    pub(super) fn find(&self, name: &str) -> Result<Found, Failure> {
        let path = self.path.join(name);
        let file = match at::openat(
            &self.fd,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(file) => file,
            Err(Errno::NOENT) => return Ok(Found::Nothing),
            Err(Errno::LOOP | Errno::NXIO) => return Ok(Found::Odd),
            Err(errno) => return Err(failed(&path, errno)),
        };
        let stat = at::fstat(&file).map_err(|errno| failed(&path, errno))?;
        if kind(&stat) != FileType::RegularFile {
            return Ok(Found::Odd);
        }
        let mut bytes = Vec::new();
        File::from(file)
            .take(READ_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| Failure::io(path.display(), &error))?;
        if bytes.len() as u64 > READ_LIMIT {
            return Ok(Found::Odd);
        }
        Ok(Found::File {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            own: stat.st_uid == geteuid().as_raw(),
        })
    }

    pub(super) fn put(&self, name: &str, text: &str, mode: Mode) -> Result<(), Failure> {
        let temporary = format!(".{name}.tmp");
        self.remove(&temporary)?;
        let path = self.path.join(&temporary);
        let file = at::openat(
            &self.fd,
            &temporary,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|errno| failed(&path, errno))?;
        let group = at::fstat(&self.fd)
            .map_err(|errno| failed(&self.path, errno))?
            .st_gid;
        let mut file = File::from(file);
        file.write_all(text.as_bytes())
            .and_then(|()| settle(&file, group, mode).map_err(io::Error::from))
            .and_then(|()| file.sync_all())
            .map_err(|error| Failure::io(path.display(), &error))?;
        at::renameat(&self.fd, &temporary, &self.fd, name)
            .and_then(|()| at::fsync(&self.fd))
            .map_err(|errno| failed(&self.path.join(name), errno))
    }

    pub(super) fn remove<N: Arg + Copy>(&self, name: N) -> Result<(), Failure> {
        self.unlink(name, AtFlags::empty())
    }

    pub(super) fn stat<N: Arg + Copy>(&self, name: N) -> Result<Option<Stat>, Failure> {
        match at::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(Some(stat)),
            Err(Errno::NOENT) => Ok(None),
            Err(errno) => Err(failed(&self.at(name), errno)),
        }
    }

    pub(super) fn names(&self) -> Result<Vec<String>, Failure> {
        let entries = self.entries()?;
        Ok(entries
            .iter()
            .map(|name| name.to_string_lossy().into_owned())
            .collect())
    }

    pub(super) fn sealed(&self) -> Result<bool, Failure> {
        self.sealed_by(geteuid().as_raw())
    }

    fn sealed_by(&self, root: u32) -> Result<bool, Failure> {
        let own = at::fstat(&self.fd).map_err(|errno| failed(&self.path, errno))?;
        if !kept(&own, root) {
            return Ok(false);
        }
        for name in self.entries()? {
            let Some(stat) = self.stat(name.as_c_str())? else {
                continue;
            };
            if !kept(&stat, root) {
                return Ok(false);
            }
            if is_directory(&stat)
                && let Some(inner) = self.inner(name.as_c_str())?
                && !inner.sealed_by(root)?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn hand_over(&self, group: u32) -> Result<(), Failure> {
        for name in self.entries()? {
            let name = name.as_c_str();
            let Some(stat) = self.stat(name)? else {
                continue;
            };
            match kind(&stat) {
                FileType::Directory => self
                    .inner(name)?
                    .ok_or_else(|| gone(&self.at(name)))?
                    .hand_over(group)?,
                FileType::RegularFile => self.hand_over_file(name, group)?,
                _ if stat.st_uid == geteuid().as_raw() => {}
                _ => return Err(odd(&self.at(name))),
            }
        }
        settle(&self.fd, group, FOLDER).map_err(|errno| failed(&self.path, errno))
    }

    fn hand_over_file<N: Arg + Copy>(&self, name: N, group: u32) -> Result<(), Failure> {
        let path = self.at(name);
        let file = at::openat(
            &self.fd,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|errno| failed(&path, errno))?;
        let stat = at::fstat(&file).map_err(|errno| failed(&path, errno))?;
        if kind(&stat) != FileType::RegularFile {
            return Err(odd(&path));
        }
        settle(&file, group, SHARED).map_err(|errno| failed(&path, errno))
    }

    pub(super) fn keep_only(&self, kept: &[&str]) -> Result<(), Failure> {
        for name in self.entries()? {
            if !kept.iter().any(|kept| kept.as_bytes() == name.to_bytes()) {
                self.erased(name.as_c_str(), DEEPEST)?;
            }
        }
        Ok(())
    }

    pub(super) fn erase(&self, name: &str) -> Result<(), Failure> {
        self.erased(name, DEEPEST)
    }

    fn erased<N: Arg + Copy>(&self, name: N, deeper: usize) -> Result<(), Failure> {
        let Some(stat) = self.stat(name)? else {
            return Ok(());
        };
        if !is_directory(&stat) {
            return self.remove(name);
        }
        let Some(rest) = deeper.checked_sub(1) else {
            return Err(Failure::new(
                ERROR_IO,
                format!("{} lies too deep to be removed", self.at(name).display()),
            ));
        };
        let Some(inner) = self.inner(name)? else {
            return Ok(());
        };
        for entry in inner.entries()? {
            inner.erased(entry.as_c_str(), rest)?;
        }
        self.unlink(name, AtFlags::REMOVEDIR)
    }

    fn unlink<N: Arg + Copy>(&self, name: N, flags: AtFlags) -> Result<(), Failure> {
        match at::unlinkat(&self.fd, name, flags) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(errno) => Err(failed(&self.at(name), errno)),
        }
    }

    fn entries(&self) -> Result<Vec<CString>, Failure> {
        let mut entries = Vec::new();
        for entry in Dir::read_from(&self.fd).map_err(|errno| failed(&self.path, errno))? {
            let entry = entry.map_err(|errno| failed(&self.path, errno))?;
            let name = entry.file_name();
            if name.to_bytes() != b"." && name.to_bytes() != b".." {
                entries.push(name.to_owned());
            }
        }
        Ok(entries)
    }

    fn at<N: Arg + Copy>(&self, name: N) -> PathBuf {
        self.path.join(&*name.to_string_lossy())
    }
}

pub(super) fn look(path: &Path) -> Result<Option<Stat>, Failure> {
    match at::lstat(path) {
        Ok(stat) => Ok(Some(stat)),
        Err(Errno::NOENT) => Ok(None),
        Err(errno) => Err(failed(path, errno)),
    }
}

pub(super) fn is_directory(stat: &Stat) -> bool {
    kind(stat) == FileType::Directory
}

pub(super) fn is_link(stat: &Stat) -> bool {
    kind(stat) == FileType::Symlink
}

pub(super) fn drop_if_empty(path: &Path) -> Result<(), Failure> {
    match at::rmdir(path) {
        Ok(()) | Err(Errno::NOENT | Errno::NOTEMPTY | Errno::EXIST) => Ok(()),
        Err(errno) => Err(failed(path, errno)),
    }
}

fn kept(stat: &Stat, root: u32) -> bool {
    let open = Mode::from_raw_mode(stat.st_mode).intersects(Mode::WGRP | Mode::WOTH);
    stat.st_uid == root && (is_link(stat) || !open)
}

pub(super) fn guarded(path: &Path, owner: u32) -> Result<Option<String>, Failure> {
    let Some(stat) = look(path)? else {
        return Ok(Some(format!("{} is missing", path.display())));
    };
    let mode = Mode::from_raw_mode(stat.st_mode);
    let wrong = if !is_directory(&stat) {
        "is not a directory"
    } else if stat.st_uid != owner {
        "belongs to another user than the owner of the server"
    } else if mode.intersects(Mode::WGRP | Mode::WOTH) {
        "may be written to by others than its owner"
    } else if !mode.contains(Mode::ROTH | Mode::XOTH) {
        "is closed to the panel"
    } else {
        return Ok(None);
    };
    Ok(Some(format!("{} {wrong}", path.display())))
}

fn settle(fd: impl AsFd, group: u32, mode: Mode) -> Result<(), Errno> {
    let root = Uid::from_raw(geteuid().as_raw());
    at::fchown(&fd, Some(root), Some(Gid::from_raw(group)))?;
    at::fchmod(&fd, mode)
}

fn kind(stat: &Stat) -> FileType {
    FileType::from_raw_mode(stat.st_mode)
}

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn failed(path: &Path, errno: Errno) -> Failure {
    Failure::io(path.display(), &io::Error::from(errno))
}

fn odd(path: &Path) -> Failure {
    Failure::policy(format!(
        "{} is neither a file nor a directory, and the agent does not take it over",
        path.display()
    ))
}

fn gone(path: &Path) -> Failure {
    Failure::new(
        ERROR_IO,
        format!("{} is gone right after it was made", path.display()),
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use super::*;

    #[test]
    fn a_link_in_a_folder_of_another_user_is_neither_read_nor_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        fs::write(&outside, "secret").unwrap();
        let path = dir.path().join("clients");
        fs::create_dir(&path).unwrap();
        symlink(&outside, path.join("start.conf")).unwrap();
        symlink(dir.path(), path.join("conf.d")).unwrap();
        let folder = Folder::open(&path).unwrap().unwrap();
        assert!(matches!(folder.find("start.conf").unwrap(), Found::Odd));
        assert!(folder.inner("conf.d").is_err());
        folder.put("start.conf", "auto\n", PUBLIC).unwrap();
        assert_eq!(fs::read_to_string(&outside).unwrap(), "secret");
        let placed = fs::symlink_metadata(path.join("start.conf")).unwrap();
        assert!(placed.is_file());
        assert_eq!(placed.mode() & 0o777, 0o644);
        assert!(Folder::open(&path.join("conf.d")).is_err());
        assert_eq!(folder.names().unwrap().len(), 2);
    }

    #[test]
    fn a_directory_of_a_socket_is_trusted_only_while_its_owner_alone_may_write_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run");
        let owner = geteuid().as_raw();
        let refused = |path: &Path, owner| guarded(path, owner).unwrap().unwrap_or_default();
        assert!(refused(&path, owner).ends_with("is missing"));
        fs::create_dir(&path).unwrap();
        for (allowed, wrong) in [
            (0o755, ""),
            (0o775, "may be written to by others than its owner"),
            (0o757, "may be written to by others than its owner"),
            (0o1777, "may be written to by others than its owner"),
            (0o750, "is closed to the panel"),
        ] {
            loosen(&path, allowed);
            let said = refused(&path, owner);
            assert!(said.ends_with(wrong), "{allowed:o}: {said}");
            assert_eq!(said.is_empty(), wrong.is_empty(), "{allowed:o}: {said}");
        }
        loosen(&path, 0o755);
        assert!(refused(&path, owner + 1).contains("belongs to another user"));
        let link = dir.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(refused(&link, owner).ends_with("is not a directory"));
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o7777
    }

    fn loosen(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_tree_is_sealed_only_while_root_owns_all_of_it_and_nobody_else_writes_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clients");
        let inner = path.join("conf.d");
        fs::create_dir_all(&inner).unwrap();
        let file = inner.join("keel-panel.conf");
        fs::write(&file, "port = 1\n").unwrap();
        let folder = Folder::open(&path).unwrap().unwrap();
        let root = geteuid().as_raw();
        let group = fs::metadata(&path).unwrap().gid();
        for loose in [&path, &inner, &file] {
            loosen(loose, 0o777);
            assert!(!folder.sealed().unwrap(), "{}", loose.display());
            folder.hand_over(group).unwrap();
            assert!(folder.sealed().unwrap(), "{}", loose.display());
        }
        assert_eq!(
            [mode(&path), mode(&inner), mode(&file)],
            [0o755, 0o755, 0o640]
        );
        assert!(!folder.sealed_by(root + 1).unwrap());
    }

    #[test]
    fn a_removal_takes_the_links_in_a_tree_and_never_what_they_point_to() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("main");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("PG_VERSION"), "17").unwrap();
        let data = dir.path().join("clients");
        fs::create_dir_all(data.join("base/1")).unwrap();
        fs::write(data.join("base/1/112"), "").unwrap();
        symlink(&outside, data.join("pg_wal")).unwrap();
        symlink(&outside, data.join("base/1/pg_tblspc")).unwrap();
        symlink(outside.join("PG_VERSION"), data.join("PG_VERSION")).unwrap();
        symlink(&outside, dir.path().join("log")).unwrap();
        let folder = Folder::open(dir.path()).unwrap().unwrap();
        for name in ["clients", "log", "absent"] {
            folder.erase(name).unwrap();
        }
        assert_eq!(folder.names().unwrap(), ["main"]);
        assert_eq!(fs::read(outside.join("PG_VERSION")).unwrap(), b"17");
    }
}
