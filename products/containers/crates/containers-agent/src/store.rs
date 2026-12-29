use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use keel_containers_rules::taint::Touched;

use crate::containers::{self, Containers};
use crate::dir::{Dir, descend};
use crate::error::Error;
use crate::files::Files;
use crate::keys::{self, Key, Mark};
use crate::lock::{Guard, Line};
use crate::operations::Operations;
use crate::ours::{self, Ours, OursList};
use crate::rights::guarded;
use crate::stored;
use crate::touched::{self, TouchedList};
use crate::vacated::VacatedList;

pub const ROOT: &str = "/var/lib/keel-containers";

pub(crate) const CONTAINERS: &str = "containers";
pub(crate) const OPERATIONS: &str = "ops";
pub(crate) const FILES: &str = "files";
pub(crate) const LEADS: &str = "leads";

const OPEN_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct Store {
    pub(crate) root: Dir,
    pub(crate) lock: File,
    pub(crate) line: Line,
}

#[derive(Debug)]
pub enum Entry<T> {
    Whole(T),
    Broken(Broken),
}

#[derive(Debug)]
pub struct Broken {
    pub file: String,
    pub reason: Error,
}

impl From<Broken> for Error {
    fn from(broken: Broken) -> Self {
        Self::BrokenRecord {
            file: broken.file,
            reason: Box::new(broken.reason),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cleaned {
    pub operations: usize,
    pub files: usize,
}

impl Store {
    pub(crate) const LOCK: &str = "lock";

    pub fn open(root: &Path, owner: u32) -> Result<Self, Error> {
        let (parent, name) = place_of(root, owner)?;
        let root = parent.ensure_private(name)?.top();
        let lock = root.open_lock(Self::LOCK)?;
        let store = Self {
            root,
            lock,
            line: Line::default(),
        };
        store.prepare()?;
        Ok(store)
    }

    pub(crate) fn look(root: &Path, owner: u32) -> Result<Option<Dir>, Error> {
        if let Err(error) = fs::symlink_metadata(root)
            && error.kind() == ErrorKind::NotFound
        {
            return Ok(None);
        }
        let (parent, name) = place_of(root, owner)?;
        match parent.child(name)? {
            Some(dir) => Ok(Some(dir.private()?.top())),
            None => Ok(None),
        }
    }

    pub fn containers(&self) -> Containers<'_> {
        Containers::new(self)
    }

    pub fn operations(&self) -> Operations<'_> {
        Operations::new(self)
    }

    pub fn touched(&self) -> TouchedList<'_> {
        TouchedList::new(self)
    }

    pub(crate) fn ours(&self) -> OursList<'_> {
        OursList::new(self)
    }

    pub(crate) fn vacated(&self) -> VacatedList<'_> {
        VacatedList::new(self)
    }

    pub fn files(&self) -> Files<'_> {
        Files::new(self)
    }

    pub fn clean(&self, guard: &Guard<'_>, now: SystemTime) -> Result<Cleaned, Error> {
        guard.holds(self)?;
        self.root.clear_staged()?;
        self.dir(CONTAINERS)?.clear_staged()?;
        self.drop_left_leads()?;
        Ok(Cleaned {
            operations: self.operations().clean(guard, now)?,
            files: self.files().clean(guard)?,
        })
    }

    pub fn mark(&self, content: &[u8]) -> Result<Mark, Error> {
        self.key()?.mark(content)
    }

    pub(crate) fn key(&self) -> Result<Key, Error> {
        Key::load(&self.root)
    }

    pub(crate) fn dir(&self, name: &str) -> Result<Dir, Error> {
        self.root.expect_child(name)?.private()
    }

    fn prepare(&self) -> Result<(), Error> {
        let mut is_ready = true;
        for name in [CONTAINERS, OPERATIONS, FILES, LEADS] {
            match self.root.child(name)? {
                Some(dir) => drop(dir.private()?),
                None => is_ready = false,
            }
        }
        if is_ready {
            return Ok(());
        }
        let _guard = self.lock(Instant::now() + OPEN_WAIT)?;
        if !self.root.has(CONTAINERS)? {
            if !self.root.has(keys::FILE)? {
                Key::make(&self.root)?;
            }
            if !self.root.has(touched::FILE)? {
                stored::save(&self.root, touched::FILE, &Touched::default())?;
            }
            if !self.root.has(ours::FILE)? {
                stored::save(&self.root, ours::FILE, &Ours::default())?;
            }
            if !self.root.has(containers::NEXT)? {
                stored::save(&self.root, containers::NEXT, &containers::Next::default())?;
            }
        }
        for name in [OPERATIONS, FILES, LEADS, CONTAINERS] {
            self.root.ensure_private(name)?;
        }
        Ok(())
    }
}

fn place_of(root: &Path, owner: u32) -> Result<(Dir, &str), Error> {
    let name = root.file_name().and_then(OsStr::to_str);
    let (Some(parent), Some(name)) = (root.parent(), name) else {
        return Err(Error::NotPlain);
    };
    let mut walk = descend(Path::new("/"), parent, owner)?;
    walk.above.push(walk.dir.rights()?);
    guarded(&walk.above, owner)?;
    Ok((walk.dir, name))
}
