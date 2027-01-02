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
        "the data directory {0} is a link or not a directory, so root does not become its owner; run the command as the user of the service: runuser -u <user> -- keel …"
    )]
    NotDirectory(PathBuf),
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
    #[error("{path} belongs to the uid {uid}, which is not an account of this host")]
    Unknown { path: PathBuf, uid: u32 },
    #[error("root could not become the user {user} of the service: {step}: {source}")]
    Refused {
        user: String,
        step: &'static str,
        #[source]
        source: Errno,
    },
    #[error("the process became the user {0} and still holds the rights of root; nothing was done")]
    Kept(String),
    #[cfg(not(target_os = "linux"))]
    #[error("becoming the user of the service is a Linux operation; this build refuses it")]
    Unsupported,
}

pub(crate) fn to_service_user(socket: &Path, data_dir: Option<&Path>) -> Result<(), StepDownError> {
    match account(socket, data_dir)? {
        Some(user) => become_user(&user),
        None => Ok(()),
    }
}

pub(crate) fn account(
    socket: &Path,
    data_dir: Option<&Path>,
) -> Result<Option<User>, StepDownError> {
    if !geteuid().is_root() {
        return Ok(None);
    }
    let Some((path, uid)) = service_user(socket, data_dir)? else {
        return Ok(None);
    };
    User::from_uid(Uid::from_raw(uid))
        .map_err(|source| StepDownError::Lookup { uid, source })?
        .ok_or_else(|| StepDownError::Unknown {
            path: path.to_owned(),
            uid,
        })
        .map(Some)
}

fn service_user<'a>(
    socket: &'a Path,
    data_dir: Option<&'a Path>,
) -> Result<Option<(&'a Path, u32)>, StepDownError> {
    if let Some(uid) = owner_of_socket(socket)? {
        return Ok(unless_root(socket, uid));
    }
    let Some(data_dir) = data_dir else {
        return Ok(None);
    };
    Ok(owner_of_directory(data_dir)?.and_then(|uid| unless_root(data_dir, uid)))
}

fn unless_root(path: &Path, uid: u32) -> Option<(&Path, u32)> {
    (uid != ROOT).then_some((path, uid))
}

fn found(path: &Path) -> Result<Option<fs::Metadata>, StepDownError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(StepDownError::Inspect {
            path: path.to_owned(),
            source,
        }),
    }
}

fn owner_of_directory(path: &Path) -> Result<Option<u32>, StepDownError> {
    match found(path)? {
        Some(meta) if meta.is_dir() => Ok(Some(meta.uid())),
        Some(_) => Err(StepDownError::NotDirectory(path.to_owned())),
        None => Ok(None),
    }
}

fn owner_of_socket(socket: &Path) -> Result<Option<u32>, StepDownError> {
    let Some(meta) = found(socket)? else {
        return Ok(None);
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
    agreed(socket, meta.uid(), dir_meta.uid()).map(Some)
}

fn agreed(socket: &Path, owner: u32, dir: u32) -> Result<u32, StepDownError> {
    if owner != ROOT && owner != dir {
        return Err(StepDownError::ForeignDirectory {
            path: socket.to_owned(),
            owner,
            dir,
        });
    }
    Ok(owner)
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
    fn root_becomes_the_owner_and_stays_root_for_a_path_of_root() {
        let path = Path::new("/run/keel/core.sock");
        assert_eq!(unless_root(path, 990), Some((path, 990)));
        assert_eq!(unless_root(path, ROOT), None);
    }

    #[test]
    fn a_socket_in_the_directory_of_another_user_is_refused() {
        let path = Path::new("/tmp/core.sock");
        assert_eq!(agreed(path, 990, 990).unwrap(), 990);
        assert_eq!(agreed(path, ROOT, 990).unwrap(), ROOT);
        let error = agreed(path, 1000, ROOT).unwrap_err();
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
    fn the_socket_names_the_user_and_the_data_directory_does_while_there_is_no_socket() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let run = dir.path().join("run");
        fs::create_dir(&run).unwrap();
        let socket = run.join("core.sock");
        let me = geteuid().as_raw();
        assert_eq!(service_user(&socket, None).unwrap(), None);
        assert_eq!(service_user(&socket, Some(&data)).unwrap(), None);
        fs::create_dir(&data).unwrap();
        assert_eq!(
            service_user(&socket, Some(&data)).unwrap(),
            unless_root(&data, me)
        );
        let _listener = UnixListener::bind(&socket).unwrap();
        assert_eq!(
            service_user(&socket, Some(&data)).unwrap(),
            unless_root(&socket, me)
        );
    }

    #[test]
    fn a_link_is_neither_the_socket_nor_the_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        assert!(matches!(
            owner_of_socket(&link),
            Err(StepDownError::NotSocket(path)) if path == link
        ));
        assert!(matches!(
            owner_of_directory(&link),
            Err(StepDownError::NotDirectory(path)) if path == link
        ));
    }
}
