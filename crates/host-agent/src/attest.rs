use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use hmac::{Hmac, KeyInit, Mac};
use nix::unistd::geteuid;
use rustix::fs::{self as at, AtFlags, FileType, FlockOperation, Mode, OFlags};
use rustix::io::{Errno, retry_on_intr};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::protocol::{ERROR_IO, Failure};

const KEY: &str = "archive.key";
const TEMPORARY: &str = ".archive.key.tmp";
const PARENT: &str = "..";
const LENGTH: usize = 32;
const TAG: usize = 32;
const RANDOM: &str = "/dev/urandom";
const ROOT_UID: u32 = 0;

pub(crate) struct Message<'a> {
    pub(crate) product: &'a str,
    pub(crate) class: &'a str,
    pub(crate) purpose: &'a str,
    pub(crate) bytes: &'a [u8],
}

struct Key(Zeroizing<[u8; LENGTH]>);

struct Keeping {
    path: PathBuf,
    dir: OwnedFd,
}

pub(crate) fn authenticate(path: &Path, message: &Message<'_>) -> Result<[u8; TAG], Failure> {
    let keeping = Keeping::create(path)?;
    keeping.lock()?;
    let key = match keeping.key()? {
        Some(key) => key,
        None => keeping.make()?,
    };
    let mut tag = [0_u8; TAG];
    tag.copy_from_slice(&message.under(&key)?.finalize().into_bytes());
    Ok(tag)
}

pub(crate) fn is_authentic(
    path: &Path,
    message: &Message<'_>,
    tag: &[u8],
) -> Result<bool, Failure> {
    let Some(keeping) = Keeping::open(path)? else {
        return Ok(false);
    };
    let Some(key) = keeping.key()? else {
        return Ok(false);
    };
    Ok(message.under(&key)?.verify_slice(tag).is_ok())
}

impl Message<'_> {
    // https://www.rfc-editor.org/rfc/rfc2104
    fn under(&self, key: &Key) -> Result<Hmac<Sha256>, Failure> {
        let mut mac = Hmac::<Sha256>::new_from_slice(key.0.as_slice())
            .map_err(|_| Failure::new(ERROR_IO, "the HMAC key was refused"))?;
        for part in [
            self.product.as_bytes(),
            self.class.as_bytes(),
            self.purpose.as_bytes(),
            self.bytes,
        ] {
            mac.update(&(part.len() as u64).to_be_bytes());
            mac.update(part);
        }
        Ok(mac)
    }
}

impl Keeping {
    fn open(path: &Path) -> Result<Option<Self>, Failure> {
        let failed = |errno: Errno| Failure::io(path.display(), &io::Error::from(errno));
        let dir = match at::open(path, directory(), Mode::empty()) {
            Ok(dir) => dir,
            Err(Errno::NOENT) => return Ok(None),
            Err(errno) => return Err(failed(errno)),
        };
        let own = geteuid().as_raw();
        let stat = at::fstat(&dir).map_err(failed)?;
        if stat.st_uid != own
            || Mode::from_raw_mode(stat.st_mode).intersects(Mode::RWXG | Mode::RWXO)
        {
            return Err(Failure::policy(format!(
                "{} belongs to the uid {} or is open to others, and the agent keeps its key only where it alone may look",
                path.display(),
                stat.st_uid
            )));
        }
        let parent = at::statat(&dir, PARENT, AtFlags::SYMLINK_NOFOLLOW).map_err(failed)?;
        let mode = Mode::from_raw_mode(parent.st_mode);
        if ![ROOT_UID, own].contains(&parent.st_uid)
            || (mode.intersects(Mode::WGRP | Mode::WOTH) && !mode.contains(Mode::SVTX))
        {
            return Err(Failure::policy(format!(
                "the directory that holds {} belongs to the uid {} or lets others write to it",
                path.display(),
                parent.st_uid
            )));
        }
        Ok(Some(Self {
            path: path.to_owned(),
            dir,
        }))
    }

    fn create(path: &Path) -> Result<Self, Failure> {
        match at::mkdir(path, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(errno) => return Err(Failure::io(path.display(), &io::Error::from(errno))),
        }
        Self::open(path)?.ok_or_else(|| {
            Failure::new(
                ERROR_IO,
                format!("{} is gone right after it was made", path.display()),
            )
        })
    }

    fn lock(&self) -> Result<(), Failure> {
        retry_on_intr(|| at::flock(&self.dir, FlockOperation::LockExclusive))
            .map_err(|errno| Failure::io(self.path.display(), &io::Error::from(errno)))
    }

    fn key(&self) -> Result<Option<Key>, Failure> {
        let file = match at::openat(
            &self.dir,
            KEY,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(file) => file,
            Err(Errno::NOENT) => return Ok(None),
            Err(Errno::LOOP) => return Err(self.spoilt()),
            Err(errno) => return Err(self.failed_at(KEY, errno)),
        };
        let stat = at::fstat(&file).map_err(|errno| self.failed_at(KEY, errno))?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
            || stat.st_uid != geteuid().as_raw()
            || Mode::from_raw_mode(stat.st_mode) != Mode::RUSR | Mode::WUSR
            || usize::try_from(stat.st_size) != Ok(LENGTH)
        {
            return Err(self.spoilt());
        }
        let mut key = Key(Zeroizing::new([0; LENGTH]));
        File::from(file)
            .read_exact(key.0.as_mut_slice())
            .map_err(|error| Failure::io(self.path.join(KEY).display(), &error))?;
        Ok(Some(key))
    }

    fn make(&self) -> Result<Key, Failure> {
        let mut key = Key(Zeroizing::new([0; LENGTH]));
        File::open(RANDOM)
            .and_then(|mut source| source.read_exact(key.0.as_mut_slice()))
            .map_err(|error| Failure::io(RANDOM, &error))?;
        match at::unlinkat(&self.dir, TEMPORARY, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(errno) => return Err(self.failed_at(TEMPORARY, errno)),
        }
        let mut file = at::openat(
            &self.dir,
            TEMPORARY,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map(File::from)
        .map_err(|errno| self.failed_at(TEMPORARY, errno))?;
        file.write_all(key.0.as_slice())
            .and_then(|()| file.sync_all())
            .map_err(|error| Failure::io(self.path.join(TEMPORARY).display(), &error))?;
        at::renameat(&self.dir, TEMPORARY, &self.dir, KEY)
            .and_then(|()| at::fsync(&self.dir))
            .and_then(|()| at::openat(&self.dir, PARENT, directory(), Mode::empty()))
            .and_then(at::fsync)
            .map_err(|errno| self.failed_at(KEY, errno))?;
        tracing::info!(file = %self.path.join(KEY).display(), "the agent made its key");
        Ok(key)
    }

    fn spoilt(&self) -> Failure {
        Failure::policy(format!(
            "{} is not the key the agent wrote, a file of its own with the mode 0600 and {LENGTH} bytes, and the agent does not replace it",
            self.path.join(KEY).display()
        ))
    }

    fn failed_at(&self, name: &str, errno: Errno) -> Failure {
        Failure::io(self.path.join(name).display(), &io::Error::from(errno))
    }
}

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::thread;

    use super::*;
    use crate::protocol::ERROR_POLICY;

    const MESSAGE: Message<'static> = Message {
        product: "panel",
        class: "backup",
        purpose: "keel archive v1",
        bytes: b"digest",
    };

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn the_first_messages_at_once_make_one_key_that_the_agent_alone_may_read_and_later_ones_keep() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("agent");
        let tags: Vec<_> = thread::scope(|scope| {
            let asked: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| authenticate(&dir, &MESSAGE).unwrap()))
                .collect();
            asked.into_iter().map(|tag| tag.join().unwrap()).collect()
        });
        assert!(tags.iter().all(|tag| *tag == tags[0]));
        assert_eq!((mode(&dir), mode(&dir.join(KEY))), (0o700, 0o600));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        let key = fs::read(dir.join(KEY)).unwrap();
        assert_eq!(key.len(), LENGTH);
        assert!(key.iter().any(|byte| *byte != key[0]));
        assert!(is_authentic(&dir, &MESSAGE, &tags[0]).unwrap());
        assert_eq!(fs::read(dir.join(KEY)).unwrap(), key);
    }

    #[test]
    fn a_tag_holds_for_its_product_class_purpose_and_bytes_alone() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("agent");
        let tag = authenticate(&dir, &MESSAGE).unwrap();
        for (what, other) in [
            (
                "a product",
                Message {
                    product: "dns",
                    ..MESSAGE
                },
            ),
            (
                "a class",
                Message {
                    class: "note",
                    ..MESSAGE
                },
            ),
            (
                "a purpose",
                Message {
                    purpose: "keel archive v2",
                    ..MESSAGE
                },
            ),
            (
                "bytes",
                Message {
                    bytes: b"digesT",
                    ..MESSAGE
                },
            ),
            (
                "a boundary",
                Message {
                    product: "panelb",
                    class: "ackup",
                    ..MESSAGE
                },
            ),
        ] {
            assert!(!is_authentic(&dir, &other, &tag).unwrap(), "{what}");
        }
        for cut in [&tag[..0], &tag[..TAG - 1]] {
            assert!(!is_authentic(&dir, &MESSAGE, cut).unwrap());
        }
    }

    #[test]
    fn without_a_key_no_tag_is_authentic_and_none_is_made() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("agent");
        assert!(!is_authentic(&dir, &MESSAGE, &[0; TAG]).unwrap());
        assert!(!dir.exists());
        drop(Keeping::create(&dir).unwrap());
        assert!(!is_authentic(&dir, &MESSAGE, &[0; TAG]).unwrap());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn a_spoilt_key_or_an_open_directory_is_refused_and_left_as_it_is() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("agent");
        let tag = authenticate(&dir, &MESSAGE).unwrap();
        let key = dir.join(KEY);
        let refused = |what: &str| {
            for failure in [
                authenticate(&dir, &MESSAGE).unwrap_err(),
                is_authentic(&dir, &MESSAGE, &tag).unwrap_err(),
            ] {
                assert_eq!(failure.key(), ERROR_POLICY, "{what}: {}", failure.detail());
            }
        };

        fs::set_permissions(&key, Permissions::from_mode(0o640)).unwrap();
        refused("a key the group may read");
        assert_eq!(mode(&key), 0o640);
        fs::set_permissions(&key, Permissions::from_mode(0o600)).unwrap();

        fs::set_permissions(&dir, Permissions::from_mode(0o750)).unwrap();
        refused("a directory the group may enter");
        fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
        assert!(is_authentic(&dir, &MESSAGE, &tag).unwrap());

        let moved = dir.join("moved");
        fs::rename(&key, &moved).unwrap();
        symlink(&moved, &key).unwrap();
        refused("a link to the key");
        assert!(fs::symlink_metadata(&key).unwrap().is_symlink());
        fs::remove_file(&key).unwrap();

        fs::write(&key, [7_u8; LENGTH - 1]).unwrap();
        fs::set_permissions(&key, Permissions::from_mode(0o600)).unwrap();
        refused("a short key");
        assert_eq!(fs::read(&key).unwrap(), [7; LENGTH - 1]);
    }
}
