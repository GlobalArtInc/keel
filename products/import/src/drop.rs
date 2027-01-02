use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keel::prelude::*;
use rustix::fs::{self as at, AtFlags, Dir, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use sha2::{Digest as _, Sha256};

pub(crate) const DIRECTORY: &str = "import";
pub(crate) const NAME_MAX: usize = 100;
pub(crate) const UPLOAD_PREFIX: &str = ".upload-";
pub(crate) const ERROR_NAME: &str = "import.error.name";
pub(crate) const ERROR_MISSING: &str = "import.error.missing";
pub(crate) const ERROR_NOT_FILE: &str = "import.error.not_file";
pub(crate) const ERROR_LINKS: &str = "import.error.links";
pub(crate) const ERROR_EXISTS: &str = "import.error.exists";
pub(crate) const ERROR_DIRECTORY: &str = "import.error.directory";
pub(crate) const ERROR_IO: &str = "import.error.io";
const ENTRIES_MAX: usize = 10_000;
const CHUNK: usize = 64 * 1024;
const STALE_AFTER: Duration = Duration::from_secs(60 * 60);

pub(crate) fn valid_name(name: &str) -> bool {
    (1..=NAME_MAX).contains(&name.len())
        && name != "."
        && name != ".."
        && !name.starts_with(UPLOAD_PREFIX)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub(crate) fn checked_name(name: &str, field: &str) -> Result<()> {
    if valid_name(name) {
        Ok(())
    } else {
        Err(KeelError::validation(ERROR_NAME)
            .field(field)
            .param("max", NAME_MAX))
    }
}

fn io_error(step: &'static str, error: io::Error) -> KeelError {
    KeelError::internal(ERROR_IO)
        .param("code", step)
        .source(error)
}

pub(crate) fn stopped(error: keel::sdk::tokio::task::JoinError) -> KeelError {
    KeelError::internal(ERROR_IO)
        .param("code", "task")
        .source(error)
}

fn errno(step: &'static str) -> impl Fn(Errno) -> KeelError {
    move |error| io_error(step, error.into())
}

fn directory_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC
}

#[derive(Clone, Debug)]
pub(crate) struct DropDir {
    data_dir: PathBuf,
}

pub(crate) struct Opened {
    pub(crate) file: File,
    pub(crate) size: u64,
    stat: Stat,
}

pub(crate) struct Listed {
    pub(crate) name: String,
    pub(crate) size: u64,
}

pub(crate) struct Written {
    pub(crate) size: u64,
    pub(crate) sha256: String,
}

impl DropDir {
    pub(crate) fn new(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
        }
    }

    pub(crate) fn open(&self) -> Result<OwnedFd> {
        let base = at::open(&self.data_dir, directory_flags(), Mode::empty())
            .map_err(errno("data_dir"))?;
        let own = directory_flags() | OFlags::NOFOLLOW;
        let dir = match at::openat(&base, DIRECTORY, own, Mode::empty()) {
            Ok(dir) => dir,
            Err(Errno::NOENT) => {
                match at::mkdirat(&base, DIRECTORY, Mode::RWXU) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(error) => return Err(io_error("mkdir", error.into())),
                }
                at::openat(&base, DIRECTORY, own, Mode::empty())
                    .map_err(|error| refused_directory(error.into()))?
            }
            Err(error) => return Err(refused_directory(error.into())),
        };
        let stat = at::fstat(&dir).map_err(errno("stat"))?;
        if stat.st_uid != rustix::process::geteuid().as_raw() {
            return Err(KeelError::conflict(ERROR_DIRECTORY).param("code", "owner"));
        }
        if Mode::from_raw_mode(stat.st_mode) != Mode::RWXU {
            at::fchmod(&dir, Mode::RWXU).map_err(errno("chmod"))?;
        }
        Ok(dir)
    }

    pub(crate) fn open_archive(&self, name: &str, field: &str) -> Result<Opened> {
        checked_name(name, field)?;
        let dir = self.open()?;
        open_in(&dir, name, field)
    }

    pub(crate) fn list(&self) -> Result<Vec<Listed>> {
        let dir = self.open()?;
        let mut entries = Dir::read_from(&dir).map_err(errno("list"))?;
        let mut listed = Vec::new();
        for _ in 0..ENTRIES_MAX {
            let Some(entry) = entries.next() else {
                break;
            };
            let entry = entry.map_err(errno("list"))?;
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if !valid_name(name) {
                continue;
            }
            let stat = match at::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => stat,
                Err(Errno::NOENT) => continue,
                Err(error) => return Err(io_error("stat", error.into())),
            };
            if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1
            {
                continue;
            }
            listed.push(Listed {
                name: name.to_owned(),
                size: u64::try_from(stat.st_size).unwrap_or_default(),
            });
        }
        listed.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(listed)
    }

    pub(crate) fn write_new(&self, name: &str, field: &str, bytes: &[u8]) -> Result<Written> {
        checked_name(name, field)?;
        let dir = self.open()?;
        sweep(&dir)?;
        let staged = format!(
            "{UPLOAD_PREFIX}{}",
            Id::generate().to_string().to_lowercase()
        );
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = at::openat(&dir, staged.as_str(), flags, Mode::RUSR | Mode::WUSR)
            .map_err(errno("create"))?;
        at::fchmod(&fd, Mode::RUSR | Mode::WUSR).map_err(errno("chmod"))?;
        let placed = place(&dir, File::from(fd), &staged, name, field, bytes);
        let removed = match at::unlinkat(&dir, staged.as_str(), AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(error) => Err(io_error("unlink", error.into())),
        };
        let written = placed?;
        removed?;
        at::fsync(&dir).map_err(errno("sync"))?;
        Ok(written)
    }

    pub(crate) fn remove_if(&self, name: &str, size: u64, sha256: &[String]) -> Result<bool> {
        if !valid_name(name) {
            return Ok(false);
        }
        let dir = self.open()?;
        let opened = match open_in(&dir, name, "file") {
            Ok(opened) => opened,
            Err(error) if matches!(error.key(), ERROR_MISSING | ERROR_NOT_FILE | ERROR_LINKS) => {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        if opened.size != size {
            return Ok(false);
        }
        let opened_stat = opened.stat;
        let mut reader = Hashing::new(opened.file);
        io::copy(&mut reader, &mut io::sink()).map_err(|error| io_error("read", error))?;
        let (digest, _) = reader.finish();
        if !sha256.contains(&digest) {
            return Ok(false);
        }
        let named = match at::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(named) => named,
            Err(Errno::NOENT) => return Ok(false),
            Err(error) => return Err(io_error("stat", error.into())),
        };
        if named.st_dev != opened_stat.st_dev || named.st_ino != opened_stat.st_ino {
            return Ok(false);
        }
        match at::unlinkat(&dir, name, AtFlags::empty()) {
            Ok(()) => Ok(true),
            Err(Errno::NOENT) => Ok(false),
            Err(error) => Err(io_error("unlink", error.into())),
        }
    }
}

fn open_in(dir: &OwnedFd, name: &str, field: &str) -> Result<Opened> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match at::openat(dir, name, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => {
            return Err(KeelError::not_found(ERROR_MISSING).field(field));
        }
        Err(Errno::LOOP | Errno::MLINK) => {
            return Err(KeelError::validation(ERROR_NOT_FILE).field(field));
        }
        Err(error) => return Err(io_error("open", error.into())),
    };
    let stat = at::fstat(&fd).map_err(errno("stat"))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(KeelError::validation(ERROR_NOT_FILE).field(field));
    }
    if stat.st_nlink != 1 {
        return Err(KeelError::validation(ERROR_LINKS).field(field));
    }
    let size = u64::try_from(stat.st_size)
        .map_err(|_| KeelError::validation(ERROR_NOT_FILE).field(field))?;
    Ok(Opened {
        file: File::from(fd),
        size,
        stat,
    })
}

fn sweep(dir: &OwnedFd) -> Result<()> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let mut stale = Vec::new();
    let mut entries = Dir::read_from(dir).map_err(errno("list"))?;
    for _ in 0..ENTRIES_MAX {
        let Some(entry) = entries.next() else {
            break;
        };
        let entry = entry.map_err(errno("list"))?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if !name.starts_with(UPLOAD_PREFIX) {
            continue;
        }
        let stat = match at::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => continue,
            Err(error) => return Err(io_error("stat", error.into())),
        };
        let modified = Duration::from_secs(u64::try_from(stat.st_mtime).unwrap_or_default());
        if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
            && now.saturating_sub(modified) > STALE_AFTER
        {
            stale.push(name.to_owned());
        }
    }
    for name in stale {
        match at::unlinkat(dir, name.as_str(), AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(error) => return Err(io_error("unlink", error.into())),
        }
    }
    Ok(())
}

pub(crate) fn readable(size: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if size < 1024 {
        return format!("{size} B");
    }
    let mut value = size as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS.get(unit).copied().unwrap_or("TiB"))
}

fn refused_directory(error: io::Error) -> KeelError {
    KeelError::conflict(ERROR_DIRECTORY)
        .param("code", "kind")
        .source(error)
}

fn place(
    dir: &OwnedFd,
    mut file: File,
    staged: &str,
    name: &str,
    field: &str,
    bytes: &[u8],
) -> Result<Written> {
    file.write_all(bytes)
        .map_err(|error| io_error("write", error))?;
    file.sync_all().map_err(|error| io_error("sync", error))?;
    drop(file);
    match at::linkat(dir, staged, dir, name, AtFlags::empty()) {
        Ok(()) => {}
        Err(Errno::EXIST) => {
            return Err(KeelError::conflict(ERROR_EXISTS).field(field));
        }
        Err(error) => return Err(io_error("link", error.into())),
    }
    Ok(Written {
        size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        sha256: hex(&Sha256::digest(bytes)),
    })
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) struct Hashing<R> {
    inner: R,
    sha: Sha256,
    count: u64,
}

impl<R: Read> Hashing<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self {
            inner,
            sha: Sha256::new(),
            count: 0,
        }
    }

    pub(crate) fn finish(self) -> (String, u64) {
        (hex(&self.sha.finalize()), self.count)
    }
}

impl<R: Read> Read for Hashing<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        if let Some(chunk) = buf.get(..read) {
            self.sha.update(chunk);
        }
        self.count = self
            .count
            .saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        Ok(read)
    }
}

pub(crate) fn buffered<R: Read>(reader: R) -> BufReader<R> {
    BufReader::with_capacity(CHUNK, reader)
}

#[cfg(test)]
mod tests {
    use keel_testkit::tokio;

    use super::*;

    #[test]
    fn a_name_is_letters_digits_dots_dashes_and_underscores_up_to_a_hundred() {
        for good in ["old.tar", "A-b_c.1", ".hidden", &"x".repeat(NAME_MAX)] {
            assert!(valid_name(good), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            "a/b",
            "../x",
            "a b",
            "ä.tar",
            "a\0b",
            &"x".repeat(NAME_MAX + 1),
            ".upload-01j",
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_size_reads_in_binary_units_with_one_decimal() {
        assert_eq!(readable(512), "512 B");
        assert_eq!(readable(1536), "1.5 KiB");
        assert_eq!(readable(64 * 1024 * 1024), "64.0 MiB");
    }

    #[tokio::test]
    async fn a_task_that_stops_names_its_step() {
        let task = tokio::spawn(async { panic!("gone") });
        let error = stopped(task.await.unwrap_err());
        assert_eq!(error.params()["code"], "task");
        assert_eq!(
            keel_testkit::unfilled(include_str!("../i18n/en.json"), error.key(), error.params()),
            Some(Vec::new()),
            "{error:?}"
        );
    }
}
