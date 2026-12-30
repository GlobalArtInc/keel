mod left;
#[cfg(target_os = "linux")]
mod linux;
pub(crate) mod qcow2;
mod reserve;
mod trash;

use std::fs::File;
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use keel::prelude::*;
use rustix::fs::{Dir, Mode, OFlags};
use rustix::io::Errno;

use crate::errors::{CLONES, EXISTS, IO};
use crate::files::{
    FILE_MODE, MACHINES, MachineFolder, PASSED_THROUGH, content, created, folder, kept, names,
    number, private, put, regular, temporary, top, unlink,
};
use crate::images::digest::Digest;
use crate::policy::NodePolicy;

pub(crate) use left::Left;
#[cfg(target_os = "linux")]
pub(crate) use linux::LinuxVolumes;
pub(crate) use trash::Budget;
pub use trash::{MachineUsage, StorageUsage};

pub(crate) const WORK: &str = "work";
const IMAGES: &str = "images";
const TRASH: &str = "trash";
pub(crate) const MARK: &str = ".keel-storage";
const RECOVERED: &str = "lost+found";
pub(crate) const PROBES: [&str; 2] = [".probe-source", ".probe-target"];
const PROBE: [u8; 4096] = [0x6b; 4096];
const NAMED: usize = 8;

pub trait Volumes: Send + Sync {
    fn is_xfs(&self, dir: &File) -> io::Result<bool>;

    fn is_of_the_system(&self, dir: &File) -> io::Result<bool>;

    fn impassable(&self, path: &Path) -> io::Result<Option<String>>;

    fn clone_file(&self, source: &File, target: &File) -> io::Result<()>;

    fn claim(&self, disk: &File) -> io::Result<bool>;
}

pub(crate) struct NoVolumes;

pub(crate) struct Storage {
    name: String,
    top: File,
    path: PathBuf,
}

impl Volumes for NoVolumes {
    fn is_xfs(&self, _: &File) -> io::Result<bool> {
        Ok(false)
    }

    fn is_of_the_system(&self, _: &File) -> io::Result<bool> {
        Err(ErrorKind::Unsupported.into())
    }

    fn impassable(&self, _: &Path) -> io::Result<Option<String>> {
        Err(ErrorKind::Unsupported.into())
    }

    fn clone_file(&self, _: &File, _: &File) -> io::Result<()> {
        Err(ErrorKind::Unsupported.into())
    }

    fn claim(&self, _: &File) -> io::Result<bool> {
        Err(ErrorKind::Unsupported.into())
    }
}

impl Storage {
    pub(crate) fn open(policy: &NodePolicy, name: &str) -> Result<Self, AgentOpError> {
        let path = policy.storage(name)?;
        let top = top(path)
            .map_err(|error| failed(&error))?
            .ok_or_else(unready)?;
        match mark(&top)? {
            Some(marked) if marked == name.as_bytes() => Ok(Self {
                name: name.to_owned(),
                top,
                path: path.to_owned(),
            }),
            Some(_) => Err(AgentOpError::new(
                IO,
                "the volume that is mounted there carries the mark of another storage",
            )),
            None => Err(unready()),
        }
    }

    pub(crate) fn prepare(
        volumes: &dyn Volumes,
        policy: &NodePolicy,
        name: &str,
    ) -> Result<(), AgentOpError> {
        let path = policy.storage(name)?;
        let top = top(path)
            .map_err(|error| failed(&error))?
            .ok_or_else(unready)?;
        let marked = match mark(&top)? {
            Some(marked) if marked != name.as_bytes() => {
                return Err(AgentOpError::new(
                    EXISTS,
                    "the volume that is mounted there carries the mark of another storage",
                ));
            }
            marked => marked.is_some(),
        };
        if volumes
            .is_of_the_system(&top)
            .map_err(|error| failed(&error))?
        {
            return Err(AgentOpError::new(
                IO,
                "the storage lies on the volume of the system, which the disks of machines would fill: mount an XFS volume of its own there",
            ));
        }
        if !volumes.is_xfs(&top).map_err(|error| failed(&error))? {
            return Err(AgentOpError::new(
                CLONES,
                "the storage is not an XFS volume, and nothing else is taken",
            ));
        }
        if let Some(told) = volumes.impassable(path).map_err(|error| failed(&error))? {
            return Err(AgentOpError::new(IO, told));
        }
        if !marked {
            vacant(&top)?;
        }
        let work = laid_out(&top).map_err(|error| failed(&error))?;
        if marked {
            return Ok(());
        }
        probe(volumes, &work)?;
        reserve::filled(&top).map_err(|error| failed(&error))?;
        put(&top, MARK, name.as_bytes(), FILE_MODE).map_err(|error| failed(&error))
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn machine(&self, machine: Id) -> MachineFolder<'_> {
        MachineFolder::of(&self.top, &self.path, machine)
    }

    pub(crate) fn machines(&self) -> io::Result<Vec<Id>> {
        let found = names(&self.part(MACHINES)?)?;
        Ok(found.iter().filter_map(|name| number(name)).collect())
    }

    pub(crate) fn work(&self) -> io::Result<File> {
        self.part(WORK)
    }

    pub(crate) fn images(&self) -> io::Result<File> {
        self.part(IMAGES)
    }

    pub(crate) fn image(&self, digest: &Digest) -> Result<File, AgentOpError> {
        self.images()
            .and_then(|images| published(&images, digest))
            .map_err(|error| failed(&error))?
            .ok_or_else(|| AgentOpError::new(IO, "the storage has no such image"))
    }

    fn part(&self, name: &str) -> io::Result<File> {
        folder(&self.top, name)?.ok_or_else(|| {
            io::Error::other(format!("{name} is not there, and preparing it makes it"))
        })
    }
}

pub(crate) fn failed(error: &io::Error) -> AgentOpError {
    AgentOpError::new(IO, format!("the storage: {error}"))
}

pub(crate) fn single(at: &File, name: &str, access: OFlags) -> io::Result<Option<File>> {
    match regular(at, name, access)? {
        Some(file) if file.metadata()?.nlink() != 1 => {
            Err(io::Error::other("the file has another name somewhere"))
        }
        found => Ok(found),
    }
}

pub(crate) fn published(images: &File, digest: &Digest) -> io::Result<Option<File>> {
    let image = single(images, &digest.file(), OFlags::RDONLY)?;
    image.as_ref().map(private).transpose()?;
    Ok(image)
}

pub(crate) fn cloned(
    volumes: &dyn Volumes,
    source: &File,
    target: &File,
) -> Result<(), AgentOpError> {
    volumes.clone_file(source, target).map_err(|error| {
        let unable = matches!(
            Errno::from_io_error(&error),
            Some(Errno::OPNOTSUPP | Errno::NOTTY | Errno::INVAL | Errno::XDEV)
        );
        if unable || error.kind() == ErrorKind::Unsupported {
            AgentOpError::new(
                CLONES,
                "the file system does not clone files, and the node does not copy disks",
            )
        } else {
            failed(&error)
        }
    })
}

fn unready() -> AgentOpError {
    AgentOpError::new(IO, "the storage is not mounted or not prepared")
}

pub(crate) fn mark(top: &File) -> Result<Option<Vec<u8>>, AgentOpError> {
    content(top, MARK).map_err(|error| failed(&error))
}

fn laid_out(top: &File) -> io::Result<File> {
    kept(top, MACHINES, PASSED_THROUGH)?;
    kept(top, IMAGES, PASSED_THROUGH)?;
    kept(top, TRASH, Mode::RWXU)?;
    kept(top, WORK, Mode::RWXU)
}

pub(crate) fn vacant(top: &File) -> Result<(), AgentOpError> {
    let found = in_the_way(top).map_err(|error| failed(&error))?;
    if found.is_empty() {
        return Ok(());
    }
    Err(AgentOpError::new(
        EXISTS,
        format!(
            "the storage has no mark and is not empty, among others: {}",
            found.join(", ")
        ),
    ))
}

fn in_the_way(top: &File) -> io::Result<Vec<String>> {
    let unfinished = temporary(MARK);
    let mut found = Vec::new();
    for name in listed(top)? {
        let name = name?;
        let own = [MACHINES, IMAGES, TRASH, WORK].contains(&name.as_str());
        let ours = name == unfinished || name == reserve::FILE;
        if name == RECOVERED || ours || own && bare(top, &name)? {
            continue;
        }
        found.push(format!("{name:?}"));
        if found.len() == NAMED {
            break;
        }
    }
    Ok(found)
}

fn bare(top: &File, name: &str) -> io::Result<bool> {
    let Some(dir) = folder(top, name)? else {
        return Ok(true);
    };
    for inner in listed(&dir)? {
        if name != WORK || !PROBES.contains(&inner?.as_str()) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn listed(dir: &File) -> io::Result<impl Iterator<Item = io::Result<String>>> {
    let entries = Dir::read_from(dir)?;
    Ok(entries.filter_map(|entry| match entry {
        Ok(entry) => {
            let name = entry.file_name().to_string_lossy();
            (name != "." && name != "..").then(|| Ok(name.into_owned()))
        }
        Err(error) => Some(Err(error.into())),
    }))
}

fn probe(volumes: &dyn Volumes, work: &File) -> Result<(), AgentOpError> {
    let swept = || {
        PROBES
            .iter()
            .try_for_each(|name| unlink(work, *name))
            .map_err(|error| failed(&error))
    };
    let made = |name| created(work, name).map_err(|error| failed(&error));
    swept()?;
    let tried = made(PROBES[0]).and_then(|mut source| {
        source.write_all(&PROBE).map_err(|error| failed(&error))?;
        cloned(volumes, &source, &made(PROBES[1])?)
    });
    let left = swept();
    tried.and(left)
}
