use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use nix::errno::Errno;
use nix::unistd::{Uid, User, geteuid};

const ROOT: u32 = 0;

#[derive(Debug, thiserror::Error)]
pub enum StepDownError {
    #[error("could not read the owner of {path}: {source}")]
    Inspect {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{0} is not a socket")]
    NotSocket(PathBuf),
    #[error(
        "the socket {path} belongs to the uid {owner} and its directory to the uid {dir}, so root does not become its owner; run the command as the user of the service: runuser -u <user> -- keel …"
    )]
    ForeignDirectory { path: PathBuf, owner: u32, dir: u32 },
    #[error("could not look up the uid {uid}: {source}")]
    Lookup {
        uid: u32,
        #[source]
        source: Errno,
    },
    #[error("the socket {path} belongs to the uid {uid}, which is not an account of this host")]
    Unknown { path: PathBuf, uid: u32 },
    #[error(
        "root could not become the user {user}, the owner of the control socket: {step}: {source}"
    )]
    Refused {
        user: String,
        step: &'static str,
        #[source]
        source: Errno,
    },
    #[error("the process became the user {0} and still holds the rights of root; nothing was done")]
    Kept(String),
    #[cfg(not(target_os = "linux"))]
    #[error("becoming the owner of the control socket is a Linux operation; this build refuses it")]
    Unsupported,
}

pub(crate) fn to_owner_of(socket: &Path) -> Result<(), StepDownError> {
    if !geteuid().is_root() {
        return Ok(());
    }
    let Some(uid) = owner_of(socket)? else {
        return Ok(());
    };
    let user = User::from_uid(Uid::from_raw(uid))
        .map_err(|source| StepDownError::Lookup { uid, source })?
        .ok_or_else(|| StepDownError::Unknown {
            path: socket.to_owned(),
            uid,
        })?;
    become_user(&user)
}

fn owner_of(socket: &Path) -> Result<Option<u32>, StepDownError> {
    let meta = match fs::symlink_metadata(socket) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(StepDownError::Inspect {
                path: socket.to_owned(),
                source,
            });
        }
    };
    if !meta.file_type().is_socket() {
        return Err(StepDownError::NotSocket(socket.to_owned()));
    }
    let dir = match socket.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let dir_meta = fs::metadata(dir).map_err(|source| StepDownError::Inspect {
        path: dir.to_owned(),
        source,
    })?;
    choose(socket, meta.uid(), dir_meta.uid())
}

fn choose(socket: &Path, owner: u32, dir: u32) -> Result<Option<u32>, StepDownError> {
    if owner == ROOT {
        return Ok(None);
    }
    if owner != dir {
        return Err(StepDownError::ForeignDirectory {
            path: socket.to_owned(),
            owner,
            dir,
        });
    }
    Ok(Some(owner))
}

#[cfg(target_os = "linux")]
fn become_user(user: &User) -> Result<(), StepDownError> {
    let held = change(user).map_err(|(step, source)| StepDownError::Refused {
        user: user.name.clone(),
        step,
        source,
    })?;
    if held {
        return Err(StepDownError::Kept(user.name.clone()));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn change(user: &User) -> Result<bool, (&'static str, Errno)> {
    use std::ffi::CString;

    use nix::unistd::{getresgid, getresuid, initgroups, setresgid, setresuid, setuid};

    let (uid, gid) = (user.uid, user.gid);
    let name =
        CString::new(user.name.as_str()).map_err(|_| ("the name of the user", Errno::EINVAL))?;
    initgroups(&name, gid).map_err(|source| ("initgroups", source))?;
    setresgid(gid, gid, gid).map_err(|source| ("setresgid", source))?;
    setresuid(uid, uid, uid).map_err(|source| ("setresuid", source))?;
    let uids = getresuid().map_err(|source| ("getresuid", source))?;
    let gids = getresgid().map_err(|source| ("getresgid", source))?;
    let became = [uids.real, uids.effective, uids.saved] == [uid; 3]
        && [gids.real, gids.effective, gids.saved] == [gid; 3];
    Ok(!became || setuid(Uid::from_raw(ROOT)).is_ok())
}

#[cfg(not(target_os = "linux"))]
fn become_user(_user: &User) -> Result<(), StepDownError> {
    Err(StepDownError::Unsupported)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn root_becomes_the_owner_of_the_socket_and_stays_root_for_a_socket_of_root() {
        let socket = Path::new("/run/keel/core.sock");
        assert_eq!(choose(socket, 990, 990).unwrap(), Some(990));
        assert_eq!(choose(socket, ROOT, ROOT).unwrap(), None);
        assert_eq!(choose(socket, ROOT, 990).unwrap(), None);
    }

    #[test]
    fn a_socket_in_the_directory_of_another_user_is_refused() {
        let error = choose(Path::new("/tmp/core.sock"), 1000, ROOT).unwrap_err();
        assert!(
            matches!(
                error,
                StepDownError::ForeignDirectory {
                    owner: 1000,
                    dir: ROOT,
                    ..
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn the_owner_is_read_from_a_socket_alone_and_never_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("core.sock");
        assert_eq!(owner_of(&socket).unwrap(), None);
        let _listener = UnixListener::bind(&socket).unwrap();
        let me = geteuid().as_raw();
        assert_eq!(owner_of(&socket).unwrap(), (me != ROOT).then_some(me));
        let link = dir.path().join("link.sock");
        std::os::unix::fs::symlink(&socket, &link).unwrap();
        assert!(matches!(
            owner_of(&link),
            Err(StepDownError::NotSocket(path)) if path == link
        ));
    }
}
