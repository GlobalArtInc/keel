use std::io::{self, Write};
use std::os::fd::AsFd;
use std::path::Path;

use rustix::fs::{fstatvfs, statvfs};
use rustix::io::Errno;

pub(crate) const ROOM: Room = Room {
    spare: 1024 * 1024 * 1024,
    step: 64 * 1024 * 1024,
};

#[derive(Clone, Copy)]
pub(crate) struct Room {
    pub(crate) spare: u64,
    pub(crate) step: u64,
}

impl Room {
    pub(crate) fn left_on(self, place: impl AsFd) -> io::Result<()> {
        self.leaves(free(place)?)
    }

    fn leaves(self, free: u64) -> io::Result<()> {
        let spare = self.spare;
        if free < spare {
            Err(io::Error::new(
                io::ErrorKind::StorageFull,
                Full { spare, free },
            ))
        } else {
            Ok(())
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("unpacking it has to leave {spare} bytes free on the disk, and {free} are free")]
struct Full {
    spare: u64,
    free: u64,
}

pub(crate) struct Sparing<W, F> {
    inner: W,
    free: F,
    room: Room,
    unasked: u64,
}

impl<W, F: FnMut() -> io::Result<u64>> Sparing<W, F> {
    pub(crate) fn new(inner: W, room: Room, free: F) -> Self {
        Self {
            inner,
            free,
            room,
            unasked: 0,
        }
    }

    fn ask(&mut self) -> io::Result<()> {
        self.room.leaves((self.free)()?)?;
        self.unasked = self.room.step;
        Ok(())
    }
}

impl<W: Write, F: FnMut() -> io::Result<u64>> Write for Sparing<W, F> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.unasked == 0 {
            self.ask()?;
        }
        let most =
            usize::try_from(self.unasked).map_or(buf.len(), |unasked| buf.len().min(unasked));
        let written = self.inner.write(&buf[..most])?;
        self.unasked -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub(crate) fn free(place: impl AsFd) -> io::Result<u64> {
    let vfs = fstatvfs(place)?;
    Ok(vfs.f_bavail.saturating_mul(vfs.f_frsize))
}

pub(crate) fn free_under(path: &Path) -> io::Result<u64> {
    for folder in path.ancestors().skip(1) {
        match statvfs(folder) {
            Ok(vfs) => return Ok(vfs.f_bavail.saturating_mul(vfs.f_frsize)),
            Err(Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(io::ErrorKind::NotFound.into())
}

pub(crate) fn lacking(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<Full>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_asks_for_the_free_space_before_it_starts_and_after_every_step() {
        let room = Room {
            spare: 100,
            step: 4,
        };
        for (answers, copied, enough) in [
            (vec![100, 100, 100], "0123456789", true),
            (vec![100, 99], "0123", false),
            (vec![99], "", false),
        ] {
            let mut answers = answers.into_iter();
            let mut copy = Vec::new();
            let result = Sparing::new(&mut copy, room, || Ok(answers.next().unwrap()))
                .write_all(b"0123456789");
            assert_eq!(copy, copied.as_bytes());
            assert_eq!(answers.len(), 0, "{copied}");
            match result {
                Ok(()) => assert!(enough, "{copied}"),
                Err(error) => assert!(!enough && lacking(&error), "{copied}: {error}"),
            }
        }
    }
}
