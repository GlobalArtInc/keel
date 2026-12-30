use std::collections::BTreeSet;
use std::fs::{self, File, Permissions};
use std::io::{self, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rustix::io::Errno;

use super::held;
use crate::files::impassable;
use crate::ops::disk::Volumes;

#[derive(Clone, Default)]
pub struct FakeVolumes(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    foreign: bool,
    of_the_system: bool,
    open_from: Option<PathBuf>,
    refusal: Option<Errno>,
    open: BTreeSet<u64>,
}

impl FakeVolumes {
    pub fn are_not_xfs(&self) {
        held(&self.0).foreign = true;
    }

    pub fn are_of_the_system(&self, are: bool) {
        held(&self.0).of_the_system = are;
    }

    pub fn have_to_be_open_below(&self, dir: &Path) {
        held(&self.0).open_from = Some(dir.to_owned());
    }

    pub fn refuse_clones(&self, error: Option<Errno>) {
        held(&self.0).refusal = error;
    }

    pub fn open_by_a_process(&self, disk: &Path) {
        held(&self.0).open.insert(inode(disk));
    }

    pub fn closed_again(&self, disk: &Path) {
        held(&self.0).open.remove(&inode(disk));
    }
}

impl Volumes for FakeVolumes {
    fn is_xfs(&self, _: &File) -> io::Result<bool> {
        Ok(!held(&self.0).foreign)
    }

    fn is_of_the_system(&self, _: &File) -> io::Result<bool> {
        Ok(held(&self.0).of_the_system)
    }

    fn impassable(&self, path: &Path) -> io::Result<Option<String>> {
        match &held(&self.0).open_from {
            Some(dir) => impassable(path, Some(dir)),
            None => Ok(None),
        }
    }

    fn clone_file(&self, mut source: &File, mut target: &File) -> io::Result<()> {
        if let Some(error) = held(&self.0).refusal {
            return Err(error.into());
        }
        source.seek(SeekFrom::Start(0))?;
        target.set_len(0)?;
        target.seek(SeekFrom::Start(0))?;
        io::copy(&mut source, &mut target).map(drop)
    }

    fn claim(&self, disk: &File) -> io::Result<bool> {
        let open = held(&self.0).open.contains(&disk.metadata()?.ino());
        Ok(!open && locked(disk)?)
    }
}

#[cfg(target_os = "linux")]
fn locked(disk: &File) -> io::Result<bool> {
    crate::volumes::LinuxVolumes.claim(disk)
}

#[cfg(not(target_os = "linux"))]
fn locked(_: &File) -> io::Result<bool> {
    Ok(true)
}

pub(crate) fn new_directory(path: &Path) {
    fs::create_dir(path).expect("a directory of the test");
    fs::set_permissions(path, Permissions::from_mode(0o755)).expect("the mode of a directory");
}

fn inode(disk: &Path) -> u64 {
    fs::metadata(disk).expect("the disk").ino()
}
