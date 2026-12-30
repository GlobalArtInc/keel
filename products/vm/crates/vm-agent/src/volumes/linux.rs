use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, fcntl};
use nix::libc::{F_WRLCK, SEEK_SET, c_short, flock};

use super::Volumes;
use crate::files::impassable;

const XFS: i64 = 0x5846_5342;
const SYSTEM: &str = "/";
const LOCKS_OF_QEMU: i64 = 100;
const LOCKED: i64 = 164;

pub(crate) struct LinuxVolumes;

impl Volumes for LinuxVolumes {
    fn is_xfs(&self, dir: &File) -> io::Result<bool> {
        Ok(rustix::fs::fstatfs(dir)?.f_type == XFS)
    }

    fn is_of_the_system(&self, dir: &File) -> io::Result<bool> {
        Ok(dir.metadata()?.dev() == fs::metadata(SYSTEM)?.dev())
    }

    fn impassable(&self, path: &Path) -> io::Result<Option<String>> {
        impassable(path, None)
    }

    fn clone_file(&self, source: &File, target: &File) -> io::Result<()> {
        Ok(rustix::fs::ioctl_ficlone(target, source)?)
    }

    fn claim(&self, disk: &File) -> io::Result<bool> {
        let whole = flock {
            l_type: F_WRLCK as c_short,
            l_whence: SEEK_SET as c_short,
            l_start: LOCKS_OF_QEMU,
            l_len: LOCKED,
            l_pid: 0,
        };
        match fcntl(disk.as_raw_fd(), FcntlArg::F_OFD_SETLK(&whole)) {
            Ok(_) => Ok(true),
            Err(Errno::EAGAIN | Errno::EACCES) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
}
