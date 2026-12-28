use std::path::{Path, PathBuf};

use keel_containers_engine::{Info, Kind};

use crate::dir::{Walk, descend};
use crate::error::Error;
use crate::folders::Remap;
use crate::paths::real_path;
use crate::rights::{can_hold_closed, closed_by_engine};

const CONTAINERD: &str = "/var/lib/containerd";
const MEMORY: &str = "meminfo";
const MEMORY_LIMIT: u64 = 64 << 10;

#[derive(Clone, Debug)]
pub struct Host {
    pub(crate) base: PathBuf,
    pub(crate) owner: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Storage {
    pub kind: Kind,
    pub root_dir: PathBuf,
    pub containerd_images: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
}

impl From<&Info> for Storage {
    fn from(info: &Info) -> Self {
        Self {
            kind: info.kind,
            root_dir: PathBuf::from(&info.root_dir),
            containerd_images: info.containerd_images,
        }
    }
}

impl Default for Host {
    fn default() -> Self {
        Self::new("/", 0)
    }
}

impl Host {
    pub fn new(base: impl Into<PathBuf>, owner: u32) -> Self {
        Self {
            base: base.into(),
            owner,
        }
    }

    pub fn engine_is_closed(&self, storage: &Storage, remap: Option<Remap>) -> Result<(), Error> {
        let containerd = match storage.kind {
            Kind::Docker => self.containerd()?,
            Kind::Podman => None,
        };
        for walk in [Some(self.walk(&storage.root_dir)?), containerd]
            .into_iter()
            .flatten()
        {
            let mut steps = walk.above;
            steps.push(walk.dir.rights()?);
            closed_by_engine(&steps, self.owner, remap.map(|remap| remap.gid))?;
        }
        Ok(())
    }

    pub fn can_hold_an_engine(&self, above: &Path) -> Result<(), Error> {
        let walk = self.walk(above)?;
        let mut steps = walk.above;
        steps.push(walk.dir.rights()?);
        can_hold_closed(&steps, self.owner)
    }

    pub fn has_room_for_images(&self, storage: &Storage, least: u64) -> Result<u64, Error> {
        let containerd = match storage {
            Storage {
                kind: Kind::Docker,
                containerd_images: true,
                ..
            } => self.containerd()?,
            _ => None,
        };
        let walk = match containerd {
            Some(walk) => walk,
            None => self.walk(&storage.root_dir)?,
        };
        let path = walk.dir.path().to_owned();
        let room =
            rustix::fs::fstatvfs(walk.dir.file()).map_err(|error| Error::io(&path, error))?;
        let free = room.f_bavail.saturating_mul(room.f_frsize);
        if free < least {
            return Err(Error::NoRoom { path, free, least });
        }
        Ok(free)
    }

    pub fn memory(&self) -> Result<Memory, Error> {
        let dir = descend(&self.base, Path::new("/proc"), self.owner)?.dir;
        let path = dir.path_of(MEMORY)?;
        let bytes = dir
            .read_of_any_owner(MEMORY, MEMORY_LIMIT)?
            .ok_or_else(|| Error::Missing { path: path.clone() })?;
        let text = String::from_utf8_lossy(&bytes);
        let line_of = |name: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
                .and_then(|rest| rest.trim().strip_suffix("kB"))
                .and_then(|number| number.trim().parse::<u64>().ok())
                .and_then(|number| number.checked_mul(1024))
        };
        match (line_of("MemTotal"), line_of("MemAvailable")) {
            (Some(total), Some(available)) => Ok(Memory { total, available }),
            _ => Err(Error::Format {
                path,
                line: 1,
                column: 0,
            }),
        }
    }

    fn containerd(&self) -> Result<Option<Walk>, Error> {
        match self.walk(Path::new(CONTAINERD)) {
            Ok(walk) => Ok(Some(walk)),
            Err(Error::Missing { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn walk(&self, path: &Path) -> Result<Walk, Error> {
        descend(&self.base, &real_path(&self.base, path)?, self.owner)
    }
}
