use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};

use keel_types::{AgentJob, JobFileMode};
use rustix::fs::{self as at, FileType, Mode, OFlags};
use rustix::io::Errno;

use crate::protocol::Failure;

const ROOT: u32 = 0;
const NOT_NAMED: &str =
    "its directory is not one of those the policy names for the sockets of jobs, tools.job_sockets";

pub(super) struct Handed {
    files: Vec<OwnedFd>,
    folder: Option<(PathBuf, u32)>,
}

impl Handed {
    pub(super) fn open(
        job: &AgentJob,
        admitted: u32,
        sockets: &[PathBuf],
    ) -> Result<Self, Failure> {
        let files = job
            .files
            .iter()
            .map(|file| match file.mode {
                JobFileMode::Socket => socket(&file.path, admitted, sockets),
                _ => opened(&file.path),
            })
            .collect::<Result<_, _>>()?;
        let folder = match &job.folder {
            Some(path) => Some((path.clone(), folder(path)?)),
            None => None,
        };
        Ok(Self { files, folder })
    }

    pub(super) fn paths(&self) -> Vec<String> {
        let agent = std::process::id();
        self.files
            .iter()
            .map(|descriptor| format!("/proc/{agent}/fd/{}", descriptor.as_raw_fd()))
            .collect()
    }

    pub(super) fn folder(&self) -> Option<(&Path, u32)> {
        self.folder
            .as_ref()
            .map(|(path, group)| (path.as_path(), *group))
    }
}

struct Entry {
    kind: FileType,
    mode: Mode,
    uid: u32,
    gid: u32,
    one_name: bool,
}

impl Entry {
    fn of(descriptor: &OwnedFd) -> Result<Self, Errno> {
        let stat = at::fstat(descriptor)?;
        Ok(Self {
            kind: FileType::from_raw_mode(stat.st_mode),
            mode: Mode::from_raw_mode(stat.st_mode),
            uid: stat.st_uid,
            gid: stat.st_gid,
            one_name: stat.st_nlink == 1,
        })
    }
}

struct Asked<'a> {
    what: &'static str,
    path: &'a Path,
}

impl Asked<'_> {
    fn refused(&self, detail: &str) -> Failure {
        Failure::args(format!(
            "the {} {} of the job is refused: {detail}",
            self.what,
            self.path.display()
        ))
    }

    fn failed(&self, errno: Errno) -> Failure {
        match errno {
            Errno::NOENT | Errno::NOTDIR | Errno::LOOP | Errno::OPNOTSUPP => {
                self.refused("it is not there, or is reached through a link")
            }
            errno => Failure::io(self.path.display(), &io::Error::from(errno)),
        }
    }
}

fn socket(path: &Path, admitted: u32, dirs: &[PathBuf]) -> Result<OwnedFd, Failure> {
    let asked = Asked {
        what: "socket",
        path,
    };
    let (Some(above), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(asked.refused(NOT_NAMED));
    };
    if !dirs.iter().any(|dir| dir == above) {
        return Err(asked.refused(NOT_NAMED));
    }
    let failed = |errno| asked.failed(errno);
    let dir = without_links(at::CWD, above).map_err(failed)?;
    let socket = without_links(&dir, Path::new(name)).map_err(failed)?;
    let (holder, found) = (
        Entry::of(&dir).map_err(failed)?,
        Entry::of(&socket).map_err(failed)?,
    );
    kept_by_one_account(&holder, &found, admitted).map_err(|detail| asked.refused(detail))?;
    Ok(socket)
}

fn kept_by_one_account(dir: &Entry, socket: &Entry, admitted: u32) -> Result<(), &'static str> {
    if dir.kind != FileType::Directory || socket.kind != FileType::Socket {
        return Err("it is not a socket in a directory");
    }
    if dir.mode.intersects(Mode::WGRP | Mode::WOTH) {
        return Err("its directory is writable by others than its owner");
    }
    if ![ROOT, admitted].contains(&dir.uid) {
        return Err("its directory belongs neither to root nor to the account the agent admits");
    }
    if socket.uid != dir.uid {
        return Err("it does not belong to the owner of its directory");
    }
    if !socket.one_name {
        return Err("it has another name besides this one");
    }
    Ok(())
}

fn folder(path: &Path) -> Result<u32, Failure> {
    let asked = Asked {
        what: "folder",
        path,
    };
    let found = without_links(at::CWD, path)
        .and_then(|dir| Entry::of(&dir))
        .map_err(|errno| asked.failed(errno))?;
    shared_with_a_group(&found).map_err(|detail| asked.refused(detail))
}

fn shared_with_a_group(dir: &Entry) -> Result<u32, &'static str> {
    if dir.kind != FileType::Directory {
        return Err("it is not a directory");
    }
    if dir.mode.intersects(Mode::WOTH) {
        return Err("everybody can write there");
    }
    if dir.uid != ROOT {
        return Err("it does not belong to root");
    }
    if dir.gid == ROOT {
        return Err("its group is root, and the job is given the group of its folder");
    }
    Ok(dir.gid)
}

fn opened(path: &Path) -> Result<OwnedFd, Failure> {
    let failed = |errno: Errno| Failure::io(path.display(), &io::Error::from(errno));
    let refused = || {
        Failure::args(format!(
            "the file {} of the job is not there, is reached through a link, or is neither a regular file nor a block device",
            path.display()
        ))
    };
    let descriptor = match without_links(at::CWD, path) {
        Ok(descriptor) => descriptor,
        Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP | Errno::OPNOTSUPP) => {
            return Err(refused());
        }
        Err(errno) => return Err(failed(errno)),
    };
    let kind = Entry::of(&descriptor).map_err(failed)?.kind;
    if matches!(kind, FileType::RegularFile | FileType::BlockDevice) {
        Ok(descriptor)
    } else {
        Err(refused())
    }
}

#[cfg(target_os = "linux")]
fn without_links(dir: impl AsFd, path: &Path) -> Result<OwnedFd, Errno> {
    use rustix::fs::ResolveFlags;

    at::openat2(
        dir,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
}

#[cfg(not(target_os = "linux"))]
fn without_links(dir: impl AsFd, path: &Path) -> Result<OwnedFd, Errno> {
    at::openat(
        dir,
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
}

#[cfg(test)]
mod tests {
    use rustix::fs::RawMode;

    use super::*;
    use crate::policy::Policy;
    use crate::protocol::ERROR_ARGS;

    const KEEL: u32 = 990;
    const BACKUP: u32 = 34;

    fn entry(kind: FileType, mode: RawMode, uid: u32, gid: u32) -> Entry {
        Entry {
            kind,
            mode: Mode::from_bits_truncate(mode),
            uid,
            gid,
            one_name: true,
        }
    }

    #[test]
    fn a_socket_and_its_directory_belong_to_root_or_both_to_the_admitted_account() {
        let dir = |mode: RawMode, uid: u32| entry(FileType::Directory, mode, uid, uid);
        let socket = |uid: u32| entry(FileType::Socket, 0o777, uid, uid);
        let mut twice = socket(KEEL);
        twice.one_name = false;
        let file = entry(FileType::RegularFile, 0o600, KEEL, KEEL);
        for (dir, socket, handed) in [
            (dir(0o755, ROOT), socket(ROOT), true),
            (dir(0o711, KEEL), socket(KEEL), true),
            (dir(0o755, KEEL), socket(ROOT), false),
            (dir(0o755, ROOT), socket(KEEL), false),
            (dir(0o755, KEEL + 1), socket(KEEL + 1), false),
            (dir(0o775, KEEL), socket(KEEL), false),
            (dir(0o757, KEEL), socket(KEEL), false),
            (dir(0o1777, ROOT), socket(ROOT), false),
            (dir(0o755, KEEL), twice, false),
            (dir(0o755, KEEL), file, false),
            (socket(KEEL), socket(KEEL), false),
        ] {
            let kept = kept_by_one_account(&dir, &socket, KEEL);
            assert_eq!(
                kept.is_ok(),
                handed,
                "{:?} of {} in {:?} of {}: {kept:?}",
                socket.kind,
                socket.uid,
                dir.mode,
                dir.uid
            );
        }
    }

    #[test]
    fn a_socket_is_looked_at_only_in_the_very_directories_the_policy_names() {
        let link: &[&str] = &["/run/keel-link"];
        for (named, path, looked_at) in [
            (link, "/run/keel-link/peer.sock", true),
            (
                &["/run/other", "/run/keel-link/"],
                "/run/keel-link/peer.sock",
                true,
            ),
            (link, "/run/keel-link/deeper/peer.sock", false),
            (link, "/run/keel-linked/peer.sock", false),
            (link, "/run/keel-link", false),
            (link, "/run/keel-link/../keel/agent.sock", false),
            (link, "/run/keel/agent.sock", false),
            (link, "/run/keel/core.sock", false),
            (link, "/run/docker.sock", false),
            (link, "/", false),
            (&[], "/run/keel-link/peer.sock", false),
        ] {
            let dirs: Vec<PathBuf> = named.iter().map(PathBuf::from).collect();
            let refused = socket(Path::new(path), KEEL, &dirs).is_err_and(|failure| {
                failure.key == ERROR_ARGS && failure.detail.contains(NOT_NAMED)
            });
            assert_eq!(refused, !looked_at, "{path} with {named:?}");
        }
    }

    #[test]
    fn the_policy_as_it_comes_lets_no_job_have_a_socket_of_the_agent_the_panel_or_an_engine() {
        let policy = Policy::default();
        let dirs = &policy.tools().job_sockets;
        for path in [
            "/run/keel/agent.sock",
            "/run/keel/core.sock",
            "/run/docker.sock",
            "/run/docker/containerd/containerd.sock",
            "/run/containerd/containerd.sock",
            "/run/podman/podman.sock",
            "/run/keel-containers/podman.sock",
            "/run/postgresql/.s.PGSQL.5432",
            "/run/keel-panel-pg/.s.PGSQL.5432",
            "/run/mysqld/mysqld.sock",
            "/run/systemd/private",
            "/run/dbus/system_bus_socket",
        ] {
            let failure = socket(Path::new(path), KEEL, dirs).unwrap_err();
            assert_eq!(failure.key, ERROR_ARGS, "{path}");
            assert!(failure.detail.contains(NOT_NAMED), "{}", failure.detail);
        }
    }

    #[test]
    fn a_folder_is_a_directory_of_root_that_a_group_other_than_that_of_root_shares() {
        let dir = |mode: RawMode, uid: u32, gid: u32| entry(FileType::Directory, mode, uid, gid);
        for (dir, group) in [
            (dir(0o2770, ROOT, BACKUP), Some(BACKUP)),
            (dir(0o775, ROOT, BACKUP), Some(BACKUP)),
            (dir(0o2770, KEEL, BACKUP), None),
            (dir(0o2770, ROOT, ROOT), None),
            (dir(0o777, ROOT, BACKUP), None),
            (dir(0o1777, ROOT, BACKUP), None),
            (entry(FileType::RegularFile, 0o660, ROOT, BACKUP), None),
        ] {
            let shared = shared_with_a_group(&dir);
            assert_eq!(shared.ok(), group, "{:?} {:?}", dir.mode, shared);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_socket_and_a_folder_are_reached_through_no_link_and_a_socket_stays_itself_once_opened() {
        use std::fs::{Permissions, create_dir, hard_link, metadata, remove_file, rename};
        use std::fs::{set_permissions, write};
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
        use std::os::unix::net::UnixListener;

        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let own = metadata(&root).unwrap().uid();
        let dir = root.join("run");
        create_dir(&dir).unwrap();
        set_permissions(&dir, Permissions::from_mode(0o711)).unwrap();
        let [peer, link, file, second] =
            ["peer.sock", "link.sock", "file", "second.sock"].map(|name| dir.join(name));
        let _listener = UnixListener::bind(&peer).unwrap();
        symlink(&peer, &link).unwrap();
        write(&file, "").unwrap();
        let through = root.join("elsewhere");
        symlink(&dir, &through).unwrap();
        let named = [&root, &dir, &file, &through].map(PathBuf::clone);
        let refused = |path: &Path| {
            let failure = socket(path, own, &named).unwrap_err();
            assert_eq!(failure.key, ERROR_ARGS, "{path:?}: {}", failure.detail);
            assert!(!failure.detail.contains(NOT_NAMED), "{}", failure.detail);
        };
        for path in [
            &link,
            &file,
            &dir,
            &dir.join("absent"),
            &file.join("peer.sock"),
            &through.join("peer.sock"),
        ] {
            refused(path);
        }
        hard_link(&peer, &second).unwrap();
        refused(&peer);
        remove_file(&second).unwrap();
        for mode in [0o771, 0o1777] {
            set_permissions(&dir, Permissions::from_mode(mode)).unwrap();
            refused(&peer);
        }
        set_permissions(&dir, Permissions::from_mode(0o711)).unwrap();
        let pinned = socket(&peer, own, &named).unwrap();
        let first = metadata(&peer).unwrap().ino();
        rename(&peer, &second).unwrap();
        symlink(&file, &peer).unwrap();
        assert_eq!(at::fstat(&pinned).unwrap().st_ino, first);
        for path in [&through, &through.join("."), &root.join("absent"), &file] {
            let failure = folder(path).unwrap_err();
            assert_eq!(failure.key, ERROR_ARGS, "{path:?}: {}", failure.detail);
            assert!(!failure.detail.contains("belong"), "{}", failure.detail);
        }
    }
}
