use std::fs::File;
use std::io;

use rustix::fs::{FallocateFlags, OFlags};
use rustix::io::Errno;

use super::Storage;
use crate::files::{created, regular, sync_directory};

pub(super) const FILE: &str = ".keel-reserve";
const WHOLE: u64 = 4 << 20;
const PIECE: u64 = 1 << 20;
const ROOMY: u64 = 64 << 20;

impl Storage {
    pub(super) fn with_room<T>(&self, act: impl Fn() -> io::Result<T>) -> io::Result<T> {
        loop {
            match act() {
                Err(error) if full(&error) && self.gives_a_piece() => {}
                outcome => return outcome,
            }
        }
    }

    pub(super) fn refill(&self) -> io::Result<()> {
        let volume = rustix::fs::fstatvfs(&self.top)?;
        if volume.f_bavail.saturating_mul(volume.f_frsize) < ROOMY {
            return Ok(());
        }
        filled(&self.top)
    }

    fn gives_a_piece(&self) -> bool {
        match shortened(&self.top) {
            Ok(Some(left)) => {
                tracing::warn!(storage = %self.path.display(), left, "a storage is full, and its trash takes a piece of the reserve");
                true
            }
            Ok(None) => {
                tracing::error!(storage = %self.path.display(), "a storage is full, and nothing of its reserve is left");
                false
            }
            Err(error) => {
                tracing::error!(storage = %self.path.display(), %error, "a storage is full, and its reserve cannot be used");
                false
            }
        }
    }
}

pub(super) fn filled(top: &File) -> io::Result<()> {
    let reserve = match regular(top, FILE, OFlags::RDWR)? {
        Some(reserve) => reserve,
        None => created(top, FILE)?,
    };
    let held = reserve.metadata()?.len();
    if held >= WHOLE {
        return Ok(());
    }
    if let Err(error) = rustix::fs::fallocate(&reserve, FallocateFlags::empty(), 0, WHOLE) {
        reserve.set_len(held)?;
        return Err(error.into());
    }
    rustix::fs::fsync(&reserve)?;
    sync_directory(top)
}

fn shortened(top: &File) -> io::Result<Option<u64>> {
    let Some(reserve) = regular(top, FILE, OFlags::RDWR)? else {
        return Ok(None);
    };
    let held = reserve.metadata()?.len();
    if held == 0 {
        return Ok(None);
    }
    let left = held.saturating_sub(PIECE);
    reserve.set_len(left)?;
    Ok(Some(left))
}

fn full(error: &io::Error) -> bool {
    Errno::from_io_error(error) == Some(Errno::NOSPC)
}
