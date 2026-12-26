use std::collections::BTreeSet;

use keel_containers_rules::taint::{Touched, Uses};

use crate::error::Error;
use crate::folders::Folders;
use crate::lock::Guard;
use crate::store::Store;
use crate::stored;

pub(crate) const FILE: &str = "touched.json";

#[derive(Clone, Copy, Debug)]
pub struct TouchedList<'a> {
    store: &'a Store,
}

impl<'a> TouchedList<'a> {
    pub(crate) fn new(store: &'a Store) -> Self {
        Self { store }
    }

    pub fn get(&self) -> Result<Touched, Error> {
        let root = &self.store.root;
        stored::load(root, FILE)?.ok_or(Error::Missing {
            path: root.path_of(FILE)?,
        })
    }

    pub fn add(&self, guard: &Guard<'_>, uses: &Uses) -> Result<Touched, Error> {
        guard.holds(self.store)?;
        let before = self.get()?;
        let mut touched = before.clone();
        touched.add(uses);
        if touched != before {
            stored::save(&self.store.root, FILE, &touched)?;
        }
        Ok(touched)
    }

    pub fn forget_volume(&self, guard: &Guard<'_>, name: &str) -> Result<bool, Error> {
        guard.holds(self.store)?;
        let mut touched = self.get()?;
        let was_there = touched.volumes.remove(name);
        if was_there {
            stored::save(&self.store.root, FILE, &touched)?;
        }
        Ok(was_there)
    }

    pub fn forget_gone_folders(
        &self,
        guard: &Guard<'_>,
        folders: &Folders<'_>,
    ) -> Result<usize, Error> {
        guard.holds(self.store)?;
        let recorded = folders.recorded()?;
        let mut touched = self.get()?;
        let mut gone = BTreeSet::new();
        for folder in &touched.folders {
            if !recorded.contains(folder) && folders.is_gone(folder)? {
                gone.insert(folder.clone());
            }
        }
        if !gone.is_empty() {
            touched.folders.retain(|folder| !gone.contains(folder));
            stored::save(&self.store.root, FILE, &touched)?;
        }
        Ok(gone.len())
    }
}
