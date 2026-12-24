use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;

use keel_types::JobFile;
use rustix::fs::{self as at, FileType, OFlags};
use rustix::io::Errno;

use crate::protocol::Failure;

pub(super) struct Handed {
    descriptors: Vec<OwnedFd>,
}

impl Handed {
    pub(super) fn open(files: &[JobFile]) -> Result<Self, Failure> {
        Ok(Self {
            descriptors: files
                .iter()
                .map(|file| opened(&file.path))
                .collect::<Result<_, _>>()?,
        })
    }

    pub(super) fn paths(&self) -> Vec<String> {
        let agent = std::process::id();
        self.descriptors
            .iter()
            .map(|descriptor| format!("/proc/{agent}/fd/{}", descriptor.as_raw_fd()))
            .collect()
    }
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
