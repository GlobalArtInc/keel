use std::fs::File;
use std::io::Write;
use std::mem::take;
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::DateTime;
use rand::TryRng;
use rand::rngs::SysRng;
use rustix::fs::{self as at, Access, AtFlags, Dir, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;

use crate::pulse::{Pulse, aside};
use crate::sign::hex;
use crate::target::ensure;
use crate::{
    Body, Download, Entry, Error, Features, FolderPage, Head, Limits, PAGE, Page, Source, Stored,
    name,
};

const PART_AGE: i64 = 24 * 60 * 60;
const SYNC_EVERY: usize = 64 << 20;

#[derive(Clone)]
pub(crate) struct Folder {
    path: Arc<PathBuf>,
    idle: Duration,
}

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn descend<'a>(root: &Path, name: &'a str, make: bool) -> Result<(OwnedFd, &'a str), Error> {
    let mut dir = at::open(root, directory(), Mode::empty())?;
    let mut rest = name;
    while let Some((segment, tail)) = rest.split_once('/') {
        let mut next = at::openat(&dir, segment, directory(), Mode::empty());
        if make && next.as_ref().err() == Some(&Errno::NOENT) {
            match at::mkdirat(&dir, segment, Mode::RWXU) {
                Ok(()) | Err(Errno::EXIST) => at::fsync(&dir)?,
                Err(errno) => return Err(errno.into()),
            }
            next = at::openat(&dir, segment, directory(), Mode::empty());
        }
        dir = next?;
        rest = tail;
    }
    Ok((dir, rest))
}

fn ensure_file(stat: &Stat) -> Result<u64, Error> {
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::RegularFile => Ok(u64::try_from(stat.st_size).unwrap_or_default()),
        FileType::Directory => Err(Error::Missing),
        _ => Err(Error::other("not_a_file")),
    }
}

fn head_of(stat: &Stat) -> Result<Head, Error> {
    Ok(Head {
        size: ensure_file(stat)?,
        modified: DateTime::from_timestamp(stat.st_mtime, 0),
    })
}

impl Folder {
    pub(crate) fn open(path: PathBuf, limits: &Limits) -> Result<Self, Error> {
        let mut parts = path.components();
        let plain = parts.next() == Some(Component::RootDir)
            && parts.all(|part| matches!(part, Component::Normal(_)));
        ensure(plain && path.parent().is_some(), "path")?;
        Ok(Self {
            path: Arc::new(path.components().collect()),
            idle: limits.idle,
        })
    }

    async fn on<T: Send + 'static>(
        &self,
        name: &str,
        work: impl FnOnce(&Path, &str, &Pulse) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let (path, name) = (self.path.clone(), name.to_owned());
        aside(self.idle, move |pulse| work(&path, &name, pulse)).await
    }

    pub(crate) async fn put(&self, name: &str, body: Body, len: u64) -> Result<Stored, Error> {
        self.on(name, move |path, name, pulse| {
            store(path, name, &body, len, pulse)
        })
        .await
    }

    pub(crate) async fn get(&self, name: &str) -> Result<Download, Error> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let (file, size) = self
            .on(name, move |path, name, _| {
                let (dir, last) = descend(path, name, false)?;
                let file = at::openat(&dir, last, flags, Mode::empty())?;
                let size = ensure_file(&at::fstat(&file)?)?;
                Ok((File::from(file), size))
            })
            .await?;
        Ok(Download {
            source: Source::File(file.into()),
            size,
            left: size,
            idle: self.idle,
        })
    }

    pub(crate) async fn head(&self, name: &str) -> Result<Option<Head>, Error> {
        self.on(name, |path, name, _| {
            drop(at::open(path, directory(), Mode::empty())?);
            let found = descend(path, name, false).and_then(|(dir, last)| {
                head_of(&at::statat(&dir, last, AtFlags::SYMLINK_NOFOLLOW)?)
            });
            match found {
                Ok(head) => Ok(Some(head)),
                Err(Error::Missing) => Ok(None),
                Err(error) => Err(error),
            }
        })
        .await
    }

    pub(crate) async fn delete(&self, name: &str) -> Result<(), Error> {
        if self.head(name).await?.is_none() {
            return Ok(());
        }
        self.on(name, |path, name, _| {
            let (dir, last) = descend(path, name, false)?;
            match at::unlinkat(&dir, last, AtFlags::empty()) {
                Ok(()) => Ok(at::fsync(&dir)?),
                Err(Errno::NOENT) => Ok(()),
                Err(errno) => Err(errno.into()),
            }
        })
        .await
    }

    pub(crate) async fn features(&self) -> Result<Features, Error> {
        let writable = self
            .on("", |path, _, _| {
                let root = at::open(path, directory(), Mode::empty())?;
                match at::accessat(&root, ".", Access::WRITE_OK, AtFlags::empty()) {
                    Ok(()) => Ok(true),
                    Err(Errno::ACCESS | Errno::ROFS | Errno::PERM) => Ok(false),
                    Err(errno) => Err(errno.into()),
                }
            })
            .await?;
        Ok(Features {
            versions: Some(false),
            object_lock: Some(false),
            lock: None,
            old_versions: None,
            can_delete: Some(writable),
        })
    }
}

fn store(root: &Path, name: &str, body: &Body, len: u64, pulse: &Pulse) -> Result<Stored, Error> {
    let (dir, last) = descend(root, name, true)?;
    let mut part = Part::create(&dir)?;
    if let Err(error) = sweep(&dir, at::fstat(&part.file)?.st_mtime) {
        tracing::warn!(%error, "the unfinished files of a folder cannot be removed");
    }
    let mut unsynced = 0;
    let sum = body.each(len, pulse, |chunk| {
        part.file.write_all(chunk)?;
        unsynced += chunk.len();
        if unsynced >= SYNC_EVERY {
            part.file.sync_data()?;
            unsynced = 0;
        }
        Ok(())
    })?;
    part.file.sync_all()?;
    pulse.beat()?;
    at::renameat(&dir, &part.name, &dir, last)?;
    part.published = true;
    at::fsync(&dir)?;
    Ok(Stored {
        size: len,
        sha256: hex(&sum),
    })
}

struct Part<'a> {
    dir: &'a OwnedFd,
    name: String,
    file: File,
    published: bool,
}

impl<'a> Part<'a> {
    fn create(dir: &'a OwnedFd) -> Result<Self, Error> {
        let mut mark = [0u8; 16];
        SysRng
            .try_fill_bytes(&mut mark)
            .map_err(|_| Error::other("no_random"))?;
        let name = format!("~{}.part", hex(&mark));
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = at::openat(dir, &name, flags, Mode::RUSR | Mode::WUSR)?;
        Ok(Self {
            dir,
            name,
            file: file.into(),
            published: false,
        })
    }
}

impl Drop for Part<'_> {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        if let Err(error) = at::unlinkat(self.dir, &self.name, AtFlags::empty()) {
            tracing::warn!(%error, "an unfinished file of a folder cannot be removed");
        }
    }
}

fn is_part(name: &str) -> bool {
    name.strip_prefix('~')
        .and_then(|name| name.strip_suffix(".part"))
        .is_some_and(|mark| mark.len() == 32 && mark.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn sweep(dir: &OwnedFd, now: i64) -> Result<(), Errno> {
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        if !entry.file_name().to_str().is_ok_and(is_part) {
            continue;
        }
        let stat = at::statat(dir, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW)?;
        let is_file = FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile;
        if is_file && now.saturating_sub(stat.st_mtime) > PART_AGE {
            at::unlinkat(dir, entry.file_name(), AtFlags::empty())?;
        }
    }
    Ok(())
}

type Left = (String, Option<Head>);

pub(crate) struct Walk {
    folder: Folder,
    left: Option<Vec<Left>>,
    prefix: String,
}

impl Walk {
    pub(crate) fn new(folder: Folder, prefix: String) -> Self {
        Self {
            folder,
            left: Some(vec![(String::new(), None)]),
            prefix,
        }
    }

    pub(crate) async fn next(&mut self) -> Result<Option<Page>, Error> {
        if self.left.as_ref().is_some_and(Vec::is_empty) {
            return Ok(None);
        }
        let mut left = self
            .left
            .take()
            .ok_or_else(|| Error::other("broken_list"))?;
        let work = move |root: &Path, prefix: &str, pulse: &Pulse| {
            let mut page = Page::default();
            while page.entries.len() < PAGE {
                let Some((name, head)) = left.pop() else {
                    break;
                };
                pulse.beat()?;
                match head {
                    None => look(root, &name, prefix, &mut left, &mut page.skipped, pulse)?,
                    Some(Head { size, modified }) => page.entries.push(Entry {
                        name,
                        size,
                        modified,
                    }),
                }
            }
            Ok((page, left))
        };
        let (page, left) = self.folder.on(&self.prefix, work).await?;
        self.left = Some(left);
        Ok(Some(page))
    }
}

fn look(
    root: &Path,
    folder: &str,
    prefix: &str,
    left: &mut Vec<Left>,
    skipped: &mut u64,
    pulse: &Pulse,
) -> Result<(), Error> {
    let (dir, _) = descend(root, folder, false)?;
    let mut found = Vec::new();
    for entry in Dir::read_from(&dir)? {
        pulse.beat()?;
        let entry = entry?;
        let own = entry.file_name().to_string_lossy();
        let name = format!("{folder}{own}");
        let asked = name.starts_with(prefix) || prefix.starts_with(&format!("{name}/"));
        if own == "." || own == ".." || is_part(&own) || !asked {
            continue;
        }
        let stat = match at::statat(&dir, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => continue,
            stat => stat?,
        };
        if !name::admitted(&name) {
            *skipped += 1;
        } else if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            found.push((format!("{name}/"), None));
        } else if let Ok(head) = head_of(&stat) {
            found.extend(name.starts_with(prefix).then_some((name, Some(head))));
        } else {
            *skipped += 1;
        }
    }
    found.sort_by(|one, other| other.0.cmp(&one.0));
    left.append(&mut found);
    Ok(())
}

pub(crate) struct Folders {
    folder: Folder,
    left: Option<Vec<String>>,
    prefix: String,
}

impl Folders {
    pub(crate) fn new(folder: Folder, prefix: String) -> Self {
        Self {
            folder,
            left: None,
            prefix,
        }
    }

    pub(crate) async fn next(&mut self) -> Result<Option<FolderPage>, Error> {
        let mut page = match &mut self.left {
            None => self.folder.on(&self.prefix, folders).await?,
            Some(left) if left.is_empty() => return Ok(None),
            Some(left) => FolderPage {
                names: take(left),
                skipped: 0,
            },
        };
        self.left = Some(page.names.split_off(page.names.len().min(PAGE)));
        Ok(Some(page))
    }
}

fn folders(root: &Path, prefix: &str, pulse: &Pulse) -> Result<FolderPage, Error> {
    drop(at::open(root, directory(), Mode::empty())?);
    let dir = match descend(root, prefix, false) {
        Err(Error::Missing) => return Ok(FolderPage::default()),
        found => found?.0,
    };
    let mut page = FolderPage::default();
    for entry in Dir::read_from(&dir)? {
        pulse.beat()?;
        let entry = entry?;
        let own = entry.file_name().to_string_lossy();
        if own == "." || own == ".." {
            continue;
        }
        let stat = match at::statat(&dir, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => continue,
            stat => stat?,
        };
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile => {}
            FileType::Directory if name::admitted(&format!("{prefix}{own}")) => {
                page.names.push(own.into_owned());
            }
            _ => page.skipped += 1,
        }
    }
    page.names.sort_by_cached_key(|name| format!("{name}/"));
    Ok(page)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::SystemTime;

    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let entries = fs::read_dir(dir).unwrap();
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn a_copy_broken_off_before_the_rename_leaves_nothing_and_the_former_one_stays() {
        let root = tempfile::tempdir().unwrap();
        let body = Body::from(b"former".to_vec());
        store(root.path(), "a/copy", &body, 6, &Pulse::default()).unwrap();
        let stopped = Pulse::default();
        stopped.stop();
        for content in [&b"another"[..], b""] {
            let (body, len) = (Body::from(content.to_vec()), content.len() as u64);
            for name in ["a/copy", "a/new"] {
                let broken = store(root.path(), name, &body, len, &stopped);
                assert_eq!(broken, Err(Error::Unreachable), "{name}");
            }
        }
        assert_eq!(names(&root.path().join("a")), ["copy"]);
        assert_eq!(fs::read(root.path().join("a/copy")).unwrap(), b"former");
    }

    #[test]
    fn an_unfinished_file_of_a_dead_process_goes_a_day_later_with_the_next_copy() {
        let root = tempfile::tempdir().unwrap();
        let part = |letter: &str| format!("~{}.part", letter.repeat(32));
        let old = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
        for (name, at) in [
            (part("a"), old),
            (part("b"), SystemTime::now()),
            ("~notes.part".to_owned(), old),
            ("copy-1".to_owned(), old),
        ] {
            let file = File::create(root.path().join(name)).unwrap();
            file.set_modified(at).unwrap();
        }
        let body = Body::from(b"x".to_vec());
        store(root.path(), "copy-2", &body, 1, &Pulse::default()).unwrap();
        let mut left = names(root.path());
        left.sort();
        assert_eq!(left, ["copy-1", "copy-2", &part("b"), "~notes.part"]);
    }
}
