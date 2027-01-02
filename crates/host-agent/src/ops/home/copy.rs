use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use keel_types::copy::TooLarge;
use rustix::fs::fstatvfs;

use crate::protocol::{ERROR_NO_SPACE, Failure};

const SPARE_SHARE: u64 = 10;
const SPARE_LEAST: u64 = 1024 * 1024 * 1024;
const SPARE_MOST: u64 = 20 * 1024 * 1024 * 1024;
const STEP: u64 = 8 * 1024 * 1024;
const BLOCK: usize = 64 * 1024;

type Room<'a> = &'a dyn Fn(&File) -> io::Result<u64>;

pub(super) fn room(copy: &File) -> io::Result<u64> {
    let volume = fstatvfs(copy)?;
    let bytes = |blocks: u64| blocks.saturating_mul(volume.f_frsize);
    Ok(bytes(volume.f_bavail).saturating_sub(spare(bytes(volume.f_blocks))))
}

fn spare(volume: u64) -> u64 {
    (volume / SPARE_SHARE).clamp(SPARE_LEAST, SPARE_MOST)
}

pub(super) struct Intake<'a> {
    file: &'a File,
    room: Room<'a>,
    limit: u64,
    asked: u64,
    placed: u64,
    block: Vec<u8>,
}

impl<'a> Intake<'a> {
    pub(super) fn new(file: &'a File, most: u64, room: Room<'a>) -> Result<Self, Failure> {
        Ok(Self {
            file,
            room,
            limit: room(file).map_err(|error| lost(&error))?.min(most),
            asked: STEP,
            placed: 0,
            block: Vec::with_capacity(BLOCK),
        })
    }

    pub(super) fn limit(&self) -> u64 {
        self.limit
    }

    pub(super) fn take(&mut self, mut bytes: &[u8]) -> Result<(), Failure> {
        let taken = self.placed + (self.block.len() + bytes.len()) as u64;
        if taken > self.asked {
            let room = (self.room)(self.file).map_err(|error| lost(&error))?;
            self.limit = self.limit.min(self.placed.saturating_add(room));
            self.asked = taken + STEP;
        }
        if taken > self.limit {
            let refused = TooLarge {
                size: taken,
                limit: self.limit,
            };
            return Err(Failure::new(ERROR_NO_SPACE, refused.to_string()));
        }
        while !bytes.is_empty() {
            let (now, later) = bytes.split_at(bytes.len().min(BLOCK - self.block.len()));
            self.block.extend_from_slice(now);
            if self.block.len() == BLOCK {
                self.place().map_err(|error| lost(&error))?;
            }
            bytes = later;
        }
        Ok(())
    }

    pub(super) fn end(mut self) -> Result<(), Failure> {
        self.place()
            .and_then(|()| self.file.set_len(self.placed))
            .map_err(|error| lost(&error))
    }

    fn place(&mut self) -> io::Result<()> {
        if self.block.iter().any(|byte| *byte != 0) {
            self.file.write_all_at(&self.block, self.placed)?;
        }
        self.placed += self.block.len() as u64;
        self.block.clear();
        Ok(())
    }
}

fn lost(error: &io::Error) -> Failure {
    Failure::io("the copy of the file", error)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    fn refused(failure: &Failure) -> TooLarge {
        assert_eq!(failure.key, ERROR_NO_SPACE, "{failure:?}");
        failure.detail.parse().unwrap()
    }

    #[test]
    fn bytes_past_the_ceiling_or_the_free_room_are_refused_zeros_among_them() {
        for (most, free) in [(100, 500), (500, 100)] {
            let file = tempfile::tempfile().unwrap();
            let room = |_: &File| Ok(free);
            let mut copy = Intake::new(&file, most, &room).unwrap();
            assert_eq!(copy.limit(), 100, "{most} {free}");
            copy.take(&[0; 60]).unwrap();
            copy.take(&[7; 40]).unwrap();
            let told = TooLarge {
                size: 101,
                limit: 100,
            };
            assert_eq!(refused(&copy.take(&[0]).unwrap_err()), told);
            copy.end().unwrap();
            assert_eq!(file.metadata().unwrap().len(), 100, "{most} {free}");
        }
        assert_eq!(spare(0), SPARE_LEAST);
        assert_eq!(spare(50 * SPARE_LEAST), 5 * SPARE_LEAST);
        assert_eq!(spare(u64::MAX), SPARE_MOST);
    }

    #[test]
    fn a_copy_is_refused_once_others_take_the_room_it_began_with() {
        let file = tempfile::tempfile().unwrap();
        let room = |copy: &File| {
            let begun = copy.metadata()?.len() > 0;
            Ok(if begun { 5 } else { 4 * STEP })
        };
        let mut copy = Intake::new(&file, u64::MAX, &room).unwrap();
        let bytes = vec![7; BLOCK];
        let failure = (0..)
            .find_map(|_| copy.take(&bytes).err())
            .expect("a refusal");
        let told = TooLarge {
            size: STEP + BLOCK as u64,
            limit: STEP + 5,
        };
        assert_eq!(refused(&failure), told);
    }

    #[test]
    fn a_file_with_a_hole_takes_no_more_of_the_volume_than_its_data() {
        let file = tempfile::tempfile().unwrap();
        let room = |_: &File| Ok(u64::MAX);
        let mut copy = Intake::new(&file, u64::MAX, &room).unwrap();
        let (hole, data) = (64 * BLOCK, b"behind the hole");
        for part in vec![0; hole].chunks(BLOCK - 1) {
            copy.take(part).unwrap();
        }
        copy.take(data).unwrap();
        copy.take(&vec![0; hole]).unwrap();
        copy.end().unwrap();
        let meta = file.metadata().unwrap();
        assert_eq!(meta.len(), (2 * hole + data.len()) as u64);
        assert!(meta.blocks() * 512 <= BLOCK as u64, "{}", meta.blocks());
        let mut behind = vec![1; data.len() + 1];
        file.read_exact_at(&mut behind, hole as u64).unwrap();
        assert_eq!(behind, b"behind the hole\0");
    }
}
