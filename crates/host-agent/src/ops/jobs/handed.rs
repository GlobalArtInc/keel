use std::fs::{Metadata, symlink_metadata};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;

use keel_types::{JobFile, JobFileMode};
use rustix::fs::{self as at, FileType, OFlags};
use rustix::io::Errno;

use crate::protocol::Failure;

const ROOT: u32 = 0;
const WRITABLE_BY_OTHERS: u32 = 0o022;
const STICKY: u32 = 0o1000;

enum Given {
    Descriptor(OwnedFd),
    Path(String),
}

pub(super) struct Handed(Vec<Given>);

impl Handed {
    pub(super) fn open(files: &[JobFile]) -> Result<Self, Failure> {
        files
            .iter()
            .map(|file| match file.mode {
                JobFileMode::Socket => socket(&file.path, ROOT).map(Given::Path),
                _ => opened(&file.path).map(Given::Descriptor),
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub(super) fn paths(&self) -> Vec<String> {
        let agent = std::process::id();
        self.0
            .iter()
            .map(|given| match given {
                Given::Descriptor(descriptor) => {
                    format!("/proc/{agent}/fd/{}", descriptor.as_raw_fd())
                }
                Given::Path(path) => path.clone(),
            })
            .collect()
    }
}

fn socket(path: &Path, owner: u32) -> Result<String, Failure> {
    let refused = |detail: &str| {
        Failure::args(format!(
            "the socket {} of the job is refused: {detail}",
            path.display()
        ))
    };
    let mut steps: Vec<&Path> = path.ancestors().collect();
    steps.reverse();
    for step in steps {
        let entry = match symlink_metadata(step) {
            Ok(entry) => entry,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                return Err(refused("it is not there"));
            }
            Err(error) => return Err(Failure::io(step.display(), &error)),
        };
        if step != path {
            let holds_it = path.parent() == Some(step);
            if !entry.is_dir() || !kept_by(owner, &entry, holds_it) {
                return Err(refused(&format!(
                    "{} is a link, or is not a directory that root alone can change",
                    step.display()
                )));
            }
        } else if !entry.file_type().is_socket() || entry.uid() != owner {
            return Err(refused("it is not a socket that belongs to root"));
        }
    }
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| refused("its path is not a text"))
}

fn kept_by(owner: u32, dir: &Metadata, holds_the_socket: bool) -> bool {
    let sticky = dir.mode() & STICKY != 0 && !holds_the_socket;
    [ROOT, owner].contains(&dir.uid()) && (dir.mode() & WRITABLE_BY_OTHERS == 0 || sticky)
}

fn opened(path: &Path) -> Result<OwnedFd, Failure> {
    let failed = |errno: Errno| Failure::io(path.display(), &io::Error::from(errno));
    let refused = || {
        Failure::args(format!(
            "the file {} of the job is not there, is reached through a link, or is neither a regular file nor a block device",
            path.display()
        ))
    };
    let descriptor = match without_links(path) {
        Ok(descriptor) => descriptor,
        Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP | Errno::OPNOTSUPP) => {
            return Err(refused());
        }
        Err(errno) => return Err(failed(errno)),
    };
    let kind = FileType::from_raw_mode(at::fstat(&descriptor).map_err(failed)?.st_mode);
    if matches!(kind, FileType::RegularFile | FileType::BlockDevice) {
        Ok(descriptor)
    } else {
        Err(refused())
    }
}

#[cfg(target_os = "linux")]
fn without_links(path: &Path) -> Result<OwnedFd, Errno> {
    use rustix::fs::ResolveFlags;

    at::openat2(
        at::CWD,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        at::Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
}

#[cfg(not(target_os = "linux"))]
fn without_links(path: &Path) -> Result<OwnedFd, Errno> {
    at::open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        at::Mode::empty(),
    )
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;

    use super::*;
    use crate::protocol::ERROR_ARGS;

    #[test]
    fn a_socket_is_handed_by_its_path_where_nobody_but_its_owner_can_put_another_in_its_place() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let owner = symlink_metadata(&root).unwrap().uid();
        let dir = root.join("run");
        fs::create_dir(&dir).unwrap();
        let [peer, link, file] = ["peer.sock", "link.sock", "file"].map(|name| dir.join(name));
        let _listener = UnixListener::bind(&peer).unwrap();
        symlink(&peer, &link).unwrap();
        fs::write(&file, "").unwrap();
        symlink(&dir, root.join("elsewhere")).unwrap();
        let mode = |dir: &Path, bits: u32| {
            fs::set_permissions(dir, Permissions::from_mode(bits)).unwrap();
        };
        mode(&dir, 0o711);
        for bits in [0o700, 0o1777] {
            mode(&root, bits);
            assert_eq!(socket(&peer, owner).unwrap(), peer.to_str().unwrap());
        }
        for (path, owner) in [
            (&peer, owner + 1),
            (&link, owner),
            (&file, owner),
            (&dir, owner),
            (&dir.join("absent"), owner),
            (&file.join("peer.sock"), owner),
            (&root.join("elsewhere/peer.sock"), owner),
        ] {
            assert_eq!(socket(path, owner).unwrap_err().key, ERROR_ARGS, "{path:?}");
        }
        for (open, bits) in [(&root, 0o777), (&dir, 0o770), (&dir, 0o777), (&dir, 0o1777)] {
            mode(&root, 0o700);
            mode(open, bits);
            let refused = socket(&peer, owner).unwrap_err();
            assert_eq!(refused.key, ERROR_ARGS, "{open:?} {bits:o}");
        }
    }
}
