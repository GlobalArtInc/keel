use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use keel_containers_rules::names::{AdoptedName, Folder, Name};
use keel_containers_rules::policy::{IDS_PER_CONTAINER, Policy};
use keel_containers_rules::taint::HostPath;
use serde::{Deserialize, Serialize};

use crate::dir::{Dir, descend};
use crate::error::Error;
use crate::host::Host;
use crate::lock::Guard;
use crate::paths::{is_absent, real_path};
use crate::rights::{closed_above, guarded};
use crate::store::Store;

const FOLDER_MODE: u32 = 0o750;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inside {
    pub uid: u16,
    pub gid: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Remap {
    pub uid: u32,
    pub gid: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    pub path: PathBuf,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    pub made: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Folders<'a> {
    store: &'a Store,
    host: &'a Host,
    policy: &'a Policy,
}

impl<'a> Folders<'a> {
    pub fn new(store: &'a Store, host: &'a Host, policy: &'a Policy) -> Self {
        Self {
            store,
            host,
            policy,
        }
    }

    pub fn ensure(
        &self,
        guard: &Guard<'_>,
        stack: &AdoptedName,
        folder: &Name,
        inside: Inside,
        remap: Option<Remap>,
    ) -> Result<Placed, Error> {
        guard.holds(self.store)?;
        let (uid, gid) = inside.on_the_disk(remap)?;
        let (parent, name) = self.stacks()?;
        let stack = parent
            .ensure_private(&name)?
            .ensure_private(stack.as_str())?;
        match stack.child(folder.as_str())? {
            Some(found) => placed(&found, false),
            None => placed(&stack.make(folder.as_str(), FOLDER_MODE, uid, gid)?, true),
        }
    }

    pub fn resolve(&self, folder: &Folder) -> Result<Placed, Error> {
        let Some(stack) = &folder.stack else {
            return self.named(&folder.folder);
        };
        let (parent, name) = self.stacks()?;
        let stack = parent
            .expect_child(&name)?
            .private()?
            .expect_child(stack.as_str())?
            .private()?;
        placed(&stack.expect_child(folder.folder.as_str())?, false)
    }

    pub fn real_path(&self, path: &Path) -> Result<PathBuf, Error> {
        real_path(&self.host.base, path)
    }

    pub(crate) fn recorded(&self) -> Result<BTreeSet<HostPath>, Error> {
        let containers = self.store.containers().whole()?;
        Ok(containers
            .iter()
            .flat_map(|entry| entry.container.all_made())
            .flat_map(|made| &made.spec.folders)
            .filter_map(|folder| HostPath::parse(&self.policy.folder(&folder.source)?))
            .collect())
    }

    pub(crate) fn is_gone(&self, folder: &HostPath) -> Result<bool, Error> {
        let path = folder.to_string();
        match fs::symlink_metadata(self.host.base.join(path.trim_start_matches('/'))) {
            Ok(_) => Ok(false),
            Err(error) if is_absent(error.kind()) => Ok(true),
            Err(error) => Err(Error::io(path, error)),
        }
    }

    fn named(&self, name: &Name) -> Result<Placed, Error> {
        let path = self
            .policy
            .folders()
            .get(name)
            .ok_or_else(|| Error::UnknownFolder(name.clone()))?;
        let walk = descend(&self.host.base, Path::new(path), self.host.owner)?;
        closed_above(&walk.above, self.host.owner)?;
        placed(&walk.dir, false)
    }

    fn stacks(&self) -> Result<(Dir, String), Error> {
        let (parent, name) = self
            .policy
            .stacks()
            .rsplit_once('/')
            .ok_or(Error::NotPlain)?;
        let parent = if parent.is_empty() { "/" } else { parent };
        let mut walk = descend(&self.host.base, Path::new(parent), self.host.owner)?;
        walk.above.push(walk.dir.rights()?);
        guarded(&walk.above, self.host.owner)?;
        Ok((walk.dir, name.to_owned()))
    }
}

impl Inside {
    fn on_the_disk(self, remap: Option<Remap>) -> Result<(u32, u32), Error> {
        let (uid, gid) = (u32::from(self.uid), u32::from(self.gid));
        match remap {
            Some(remap) => Ok((moved(uid, remap.uid)?, moved(gid, remap.gid)?)),
            None => Ok((uid, gid)),
        }
    }
}

fn moved(id: u32, start: u32) -> Result<u32, Error> {
    if !(IDS_PER_CONTAINER..=u32::MAX - IDS_PER_CONTAINER).contains(&start) {
        return Err(Error::BadRemap(start));
    }
    Ok(start + id)
}

fn placed(dir: &Dir, made: bool) -> Result<Placed, Error> {
    let rights = dir.rights()?;
    Ok(Placed {
        path: rights.path,
        uid: rights.uid,
        gid: rights.gid,
        mode: rights.mode,
        made,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_owner_moves_with_the_range_of_the_engine_and_never_lands_on_the_server() {
        let inside = Inside {
            uid: 65_535,
            gid: 0,
        };
        let remap = |start| {
            Some(Remap {
                uid: start,
                gid: 300_000,
            })
        };
        assert_eq!(inside.on_the_disk(None).unwrap(), (65_535, 0));
        assert_eq!(
            inside.on_the_disk(remap(231_072)).unwrap(),
            (296_607, 300_000)
        );
        for start in [0, 65_535, u32::MAX - 65_535] {
            assert!(matches!(
                inside.on_the_disk(remap(start)),
                Err(Error::BadRemap(bad)) if bad == start
            ));
        }
    }
}
