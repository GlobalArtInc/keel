use std::collections::BTreeSet;
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use nix::unistd::geteuid;
use rustix::fs::{self as at, AtFlags, Dir, FileType, Gid, Mode, OFlags, Stat, Uid};
use rustix::io::Errno;

use crate::protocol::Failure;

const HOME_MODE: Mode = Mode::RWXU;
const SERVED_HOME_MODE: Mode = Mode::RWXU.union(Mode::XGRP);

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

pub(super) struct Root {
    path: PathBuf,
    fd: OwnedFd,
}

impl Root {
    pub(super) fn open(path: &Path) -> Result<Self, Failure> {
        Self::attempt(path)?.map_err(Failure::policy)
    }

    pub(super) fn open_if_safe(path: &Path) -> Result<Option<Self>, Failure> {
        Ok(Self::attempt(path)?.ok())
    }

    fn attempt(path: &Path) -> Result<Result<Self, String>, Failure> {
        let fd = match at::open(path, directory(), Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => {
                return Ok(Err(format!(
                    "the home root {} does not exist",
                    path.display()
                )));
            }
            Err(errno) => return Err(Failure::io(path.display(), &io::Error::from(errno))),
        };
        let stat =
            at::fstat(&fd).map_err(|errno| Failure::io(path.display(), &io::Error::from(errno)))?;
        let shared = Mode::from_raw_mode(stat.st_mode).intersects(Mode::WGRP | Mode::WOTH);
        if stat.st_uid != geteuid().as_raw() || shared {
            return Ok(Err(format!(
                "the home root {} belongs to the uid {} or lets others write to it, and the agent places homes only in a root that it alone writes",
                path.display(),
                stat.st_uid
            )));
        }
        Ok(Ok(Self {
            path: path.to_owned(),
            fd,
        }))
    }

    pub(super) fn path_of(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn lookup(&self, name: &str) -> Result<Option<Stat>, Failure> {
        match at::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(Some(stat)),
            Err(Errno::NOENT) => Ok(None),
            Err(errno) => Err(Failure::io(
                self.path_of(name).display(),
                &io::Error::from(errno),
            )),
        }
    }

    pub(super) fn free(&self, name: &str) -> Result<bool, Failure> {
        Ok(self.lookup(name)?.is_none())
    }

    pub(super) fn owned_by(&self, name: &str, uid: u32) -> Result<bool, Failure> {
        Ok(self.lookup(name)?.is_some_and(|stat| {
            FileType::from_raw_mode(stat.st_mode) == FileType::Directory && stat.st_uid == uid
        }))
    }
}

pub(super) fn entry_owners(path: &Path) -> Result<BTreeSet<u32>, Failure> {
    match at::open(path, directory(), Mode::empty()) {
        Ok(fd) => owners_of(&fd, path),
        Err(Errno::NOENT) => Ok(BTreeSet::new()),
        Err(errno) => Err(Failure::io(path.display(), &io::Error::from(errno))),
    }
}

fn owners_of(fd: &OwnedFd, path: &Path) -> Result<BTreeSet<u32>, Failure> {
    let failed = |errno: Errno| Failure::io(path.display(), &io::Error::from(errno));
    let mut owners = BTreeSet::new();
    for entry in Dir::read_from(fd).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name();
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        match at::statat(fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => {
                owners.insert(stat.st_uid);
            }
            Err(Errno::NOENT) => {}
            Err(errno) => return Err(failed(errno)),
        }
    }
    Ok(owners)
}

type Opener = fn(&OwnedFd, &str) -> Result<(OwnedFd, Stat), Errno>;

fn open_made(root: &OwnedFd, name: &str) -> Result<(OwnedFd, Stat), Errno> {
    let dir = at::openat(root, name, directory(), Mode::empty())?;
    let made = at::fstat(&dir)?;
    Ok((dir, made))
}

pub(super) struct Fresh {
    root: Root,
    name: String,
    dir: OwnedFd,
    made: Stat,
}

impl Fresh {
    pub(super) fn make(root: Root, name: &str) -> Result<Self, Failure> {
        Self::make_with(root, name, open_made)
    }

    fn make_with(root: Root, name: &str, open: Opener) -> Result<Self, Failure> {
        let path = root.path_of(name);
        match at::mkdirat(&root.fd, name, Mode::RWXU) {
            Ok(()) => {}
            Err(Errno::EXIST) => {
                return Err(Failure::policy(format!(
                    "{} exists, and the agent makes a home only where nothing is",
                    path.display()
                )));
            }
            Err(errno) => return Err(Failure::io(path.display(), &io::Error::from(errno))),
        }
        let (dir, made) = match open(&root.fd, name) {
            Ok(opened) => opened,
            Err(errno) => {
                let failure = Failure::io(path.display(), &io::Error::from(errno));
                return Err(match at::unlinkat(&root.fd, name, AtFlags::REMOVEDIR) {
                    Ok(()) => failure,
                    Err(kept) => Failure::new(
                        &failure.key,
                        format!(
                            "{}; the directory it made stays: {}",
                            failure.detail,
                            io::Error::from(kept)
                        ),
                    ),
                });
            }
        };
        if made.st_uid != geteuid().as_raw() {
            return Err(Failure::policy(format!(
                "{} was replaced before the agent could settle it",
                path.display()
            )));
        }
        Ok(Self {
            root,
            name: name.to_owned(),
            dir,
            made,
        })
    }

    pub(super) fn path(&self) -> PathBuf {
        self.root.path_of(&self.name)
    }

    pub(super) fn settle(&self, uid: u32, gid: u32, server: Option<u32>) -> Result<(), Failure> {
        let failed = |errno: Errno| Failure::io(self.path().display(), &io::Error::from(errno));
        let (group, mode) = match server {
            Some(server) => (server, SERVED_HOME_MODE),
            None => (gid, HOME_MODE),
        };
        at::fchown(
            &self.dir,
            Some(Uid::from_raw(uid)),
            Some(Gid::from_raw(group)),
        )
        .map_err(failed)?;
        at::fchmod(&self.dir, mode).map_err(failed)
    }

    pub(super) fn discard(self) -> Result<(), Failure> {
        let path = self.path();
        let same = self.root.lookup(&self.name)?.is_some_and(|current| {
            current.st_dev == self.made.st_dev && current.st_ino == self.made.st_ino
        });
        if !same {
            return Err(Failure::policy(format!(
                "{} is no longer the directory this call made, and the agent leaves it",
                path.display()
            )));
        }
        at::unlinkat(&self.root.fd, self.name.as_str(), AtFlags::REMOVEDIR)
            .map_err(|errno| Failure::io(path.display(), &io::Error::from(errno)))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use super::*;

    fn root() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let www = dir.path().join("www");
        fs::create_dir(&www).unwrap();
        fs::set_permissions(&www, fs::Permissions::from_mode(0o755)).unwrap();
        let www = www.canonicalize().unwrap();
        (dir, www)
    }

    #[test]
    fn a_home_is_made_where_nothing_is_settled_on_its_descriptor_and_discarded_while_empty() {
        let (_dir, www) = root();
        let meta = fs::metadata(&www).unwrap();
        let fresh = Fresh::make(Root::open(&www).unwrap(), "alice").unwrap();
        assert_eq!(fresh.path(), www.join("alice"));
        fresh.settle(meta.uid(), meta.gid(), None).unwrap();
        let made = fs::symlink_metadata(www.join("alice")).unwrap();
        assert!(made.is_dir());
        assert_eq!(made.mode() & 0o7777, 0o700);
        assert_eq!((made.uid(), made.gid()), (meta.uid(), meta.gid()));
        fresh.discard().unwrap();
        assert!(!www.join("alice").exists());
    }

    #[test]
    fn a_home_the_web_server_serves_gets_its_group_with_search_and_nothing_else() {
        let (_dir, www) = root();
        let meta = fs::metadata(&www).unwrap();
        let fresh = Fresh::make(Root::open(&www).unwrap(), "dora").unwrap();
        fresh
            .settle(meta.uid(), meta.gid() + 1, Some(meta.gid()))
            .unwrap();
        let made = fs::symlink_metadata(www.join("dora")).unwrap();
        assert_eq!(made.mode() & 0o7777, 0o710);
        assert_eq!((made.uid(), made.gid()), (meta.uid(), meta.gid()));
    }

    #[test]
    fn a_home_that_is_not_empty_or_was_swapped_is_never_discarded() {
        let (_dir, www) = root();
        let fresh = Fresh::make(Root::open(&www).unwrap(), "bob").unwrap();
        fs::write(www.join("bob/kept"), "x").unwrap();
        assert!(fresh.discard().is_err());
        assert_eq!(fs::read_to_string(www.join("bob/kept")).unwrap(), "x");
        let fresh = Fresh::make(Root::open(&www).unwrap(), "carol").unwrap();
        fs::rename(www.join("carol"), www.join("carol-made")).unwrap();
        fs::create_dir(www.join("carol")).unwrap();
        let failure = fresh.discard().unwrap_err();
        assert_eq!(failure.key(), crate::protocol::ERROR_POLICY);
        assert!(www.join("carol").is_dir());
        assert!(www.join("carol-made").is_dir());
    }

    #[test]
    fn anything_already_at_the_name_refuses_the_home_and_stays_as_it_was() {
        let (dir, www) = root();
        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        fs::create_dir(www.join("html")).unwrap();
        fs::write(www.join("html/index.html"), "site").unwrap();
        fs::write(www.join("file"), "data").unwrap();
        symlink(&other, www.join("link")).unwrap();
        symlink(dir.path().join("missing"), www.join("dangling")).unwrap();
        for name in ["html", "file", "link", "dangling"] {
            let failure = Fresh::make(Root::open(&www).unwrap(), name)
                .err()
                .unwrap_or_else(|| panic!("{name} was taken"));
            assert_eq!(failure.key(), crate::protocol::ERROR_POLICY, "{name}");
            assert!(!Root::open(&www).unwrap().free(name).unwrap(), "{name}");
        }
        assert_eq!(
            fs::read_to_string(www.join("html/index.html")).unwrap(),
            "site"
        );
        assert_eq!(fs::read_to_string(www.join("file")).unwrap(), "data");
        assert_eq!(fs::read_link(www.join("link")).unwrap(), other);
        assert!(fs::read_dir(&other).unwrap().next().is_none());
        assert!(!dir.path().join("missing").exists());
    }

    #[test]
    fn a_home_the_agent_cannot_open_after_making_it_is_removed_again() {
        let (_dir, www) = root();
        let refuse: Opener = |_, _| Err(Errno::ACCESS);
        let failure = Fresh::make_with(Root::open(&www).unwrap(), "erin", refuse)
            .err()
            .unwrap();
        assert_eq!(failure.key(), crate::protocol::ERROR_IO);
        assert!(!www.join("erin").exists());
        assert!(Root::open(&www).unwrap().free("erin").unwrap());
    }

    #[test]
    fn the_owners_of_the_entries_of_a_root_are_read_without_following_links() {
        let (dir, www) = root();
        let uid = fs::metadata(&www).unwrap().uid();
        assert!(entry_owners(&www).unwrap().is_empty());
        fs::create_dir(www.join("old")).unwrap();
        symlink("/", www.join("link")).unwrap();
        assert_eq!(entry_owners(&www).unwrap(), BTreeSet::from([uid]));
        assert!(
            entry_owners(&dir.path().join("missing"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_root_others_may_write_to_holds_no_home() {
        let (_dir, www) = root();
        fs::set_permissions(&www, fs::Permissions::from_mode(0o777)).unwrap();
        let failure = Root::open(&www).err().unwrap();
        assert_eq!(failure.key(), crate::protocol::ERROR_POLICY);
        assert!(
            failure.detail().contains("lets others write"),
            "{}",
            failure.detail()
        );
        assert!(Root::open_if_safe(&www).unwrap().is_none());
        assert!(Root::open_if_safe(&www.join("missing")).unwrap().is_none());
    }

    #[test]
    fn a_home_counts_as_owned_only_when_it_is_a_directory_of_that_uid() {
        let (dir, www) = root();
        let uid = fs::metadata(&www).unwrap().uid();
        fs::create_dir(www.join("mine")).unwrap();
        fs::write(www.join("plain"), "x").unwrap();
        symlink(dir.path(), www.join("link")).unwrap();
        let root = Root::open(&www).unwrap();
        assert!(root.owned_by("mine", uid).unwrap());
        assert!(!root.owned_by("mine", uid + 1).unwrap());
        assert!(!root.owned_by("plain", uid).unwrap());
        assert!(!root.owned_by("link", uid).unwrap());
        assert!(!root.owned_by("absent", uid).unwrap());
    }
}
