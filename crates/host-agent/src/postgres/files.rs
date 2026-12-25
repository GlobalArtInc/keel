use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use nix::unistd::geteuid;
use rustix::fs::{self as at, AtFlags, Dir, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;

use crate::protocol::{ERROR_IO, Failure};

const READ_LIMIT: u64 = 64 * 1024;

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

    pub(super) fn inner(&self, name: &str) -> Result<Option<Self>, Failure> {
        let path = self.path.join(name);
        match at::openat(&self.fd, name, directory(), Mode::empty()) {
            Ok(fd) => Ok(Some(Self { path, fd })),
            Err(Errno::NOENT) => Ok(None),
            Err(errno) => Err(failed(&path, errno)),
        }
    }

    pub(super) fn make_inner(&self, name: &str) -> Result<Self, Failure> {
        let path = self.path.join(name);
        match at::mkdirat(&self.fd, name, Mode::from_raw_mode(0o755)) {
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

    pub(super) fn put(&self, name: &str, text: &str) -> Result<(), Failure> {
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
        let mut file = File::from(file);
        file.write_all(text.as_bytes())
            .and_then(|()| at::fchmod(&file, Mode::from_raw_mode(0o644)).map_err(io::Error::from))
            .and_then(|()| file.sync_all())
            .map_err(|error| Failure::io(path.display(), &error))?;
        at::renameat(&self.fd, &temporary, &self.fd, name)
            .and_then(|()| at::fsync(&self.fd))
            .map_err(|errno| failed(&self.path.join(name), errno))
    }

    pub(super) fn remove(&self, name: &str) -> Result<(), Failure> {
        match at::unlinkat(&self.fd, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(errno) => Err(failed(&self.path.join(name), errno)),
        }
    }

    pub(super) fn stat(&self, name: &str) -> Result<Option<Stat>, Failure> {
        match at::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(Some(stat)),
            Err(Errno::NOENT) => Ok(None),
            Err(errno) => Err(failed(&self.path.join(name), errno)),
        }
    }

    pub(super) fn names(&self) -> Result<Vec<String>, Failure> {
        let mut names = Vec::new();
        for entry in Dir::read_from(&self.fd).map_err(|errno| failed(&self.path, errno))? {
            let entry = entry.map_err(|errno| failed(&self.path, errno))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != "." && name != ".." {
                names.push(name);
            }
        }
        Ok(names)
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

fn kind(stat: &Stat) -> FileType {
    FileType::from_raw_mode(stat.st_mode)
}

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn failed(path: &Path, errno: Errno) -> Failure {
    Failure::io(path.display(), &io::Error::from(errno))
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
    use std::os::unix::fs::{MetadataExt, symlink};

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
        folder.put("start.conf", "auto\n").unwrap();
        assert_eq!(fs::read_to_string(&outside).unwrap(), "secret");
        let placed = fs::symlink_metadata(path.join("start.conf")).unwrap();
        assert!(placed.is_file());
        assert_eq!(placed.mode() & 0o777, 0o644);
        assert!(Folder::open(&path.join("conf.d")).is_err());
        assert_eq!(folder.names().unwrap().len(), 2);
    }
}
