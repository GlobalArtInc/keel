use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use nix::unistd::geteuid;
use rustix::fs::{self as at, Mode, OFlags};
use rustix::io::Errno;

use crate::protocol::{ERROR_IO, Failure};

pub(crate) fn opened(path: &Path) -> Result<Option<OwnedFd>, Failure> {
    opened_by(geteuid().as_raw(), path)
}

pub(crate) fn made(path: &Path) -> Result<OwnedFd, Failure> {
    match at::mkdir(path, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(errno) => return Err(Failure::io(path.display(), &io::Error::from(errno))),
    }
    opened(path)?.ok_or_else(|| {
        Failure::new(
            ERROR_IO,
            format!("{} is gone right after it was made", path.display()),
        )
    })
}

pub(crate) fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn opened_by(own: u32, path: &Path) -> Result<Option<OwnedFd>, Failure> {
    let failed = |errno: Errno| Failure::io(path.display(), &io::Error::from(errno));
    let dir = match at::open(path, directory(), Mode::empty()) {
        Ok(dir) => dir,
        Err(Errno::NOENT) => return Ok(None),
        Err(errno) => return Err(failed(errno)),
    };
    let stat = at::fstat(&dir).map_err(failed)?;
    let mode = Mode::from_raw_mode(stat.st_mode);
    if stat.st_uid != own || mode.intersects(Mode::WGRP | Mode::WOTH) {
        return Err(Failure::policy(format!(
            "{} belongs to the uid {} or lets others write to it, and the agent keeps what is its own only where nobody else could have put anything",
            path.display(),
            stat.st_uid
        )));
    }
    if mode.intersects(Mode::RWXG | Mode::RWXO) {
        at::fchmod(&dir, Mode::RWXU).map_err(failed)?;
        tracing::warn!(
            dir = %path.display(),
            mode = %format_args!("{:o}", mode.bits()),
            "a directory of the agent let others look into it; it is closed to them now"
        );
    }
    Ok(Some(dir))
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use super::*;
    use crate::protocol::ERROR_POLICY;

    #[test]
    fn a_directory_of_the_agent_is_closed_to_others_and_one_they_could_have_filled_is_refused() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("agent");
        let mode = || fs::metadata(&dir).unwrap().mode() & 0o7777;
        assert!(opened(&dir).unwrap().is_none());
        made(&dir).unwrap();
        assert_eq!(mode(), 0o700);
        let own = fs::metadata(&dir).unwrap().uid();
        for (bits, closed) in [
            (0o700, true),
            (0o711, true),
            (0o750, true),
            (0o755, true),
            (0o770, false),
            (0o707, false),
            (0o1777, false),
        ] {
            for make in [true, false] {
                fs::set_permissions(&dir, Permissions::from_mode(bits)).unwrap();
                let outcome = if make {
                    made(&dir).map(drop)
                } else {
                    opened(&dir).map(drop)
                };
                let key = outcome.err().map(|failure| failure.key);
                assert_eq!(key.is_none(), closed, "{bits:o}: {key:?}");
                assert_eq!(mode(), if closed { 0o700 } else { bits });
            }
        }
        fs::set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
        assert_eq!(opened_by(own + 1, &dir).unwrap_err().key, ERROR_POLICY);
        assert_eq!(mode(), 0o755);
        let link = base.path().join("link");
        symlink(&dir, &link).unwrap();
        assert!(opened(&link).is_err() && made(&link).is_err());
        assert_eq!(mode(), 0o755);
    }
}
