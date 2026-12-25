use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use keel_containers_rules::body::StoredFile;
use keel_containers_rules::names::{AdoptedName, Digest, Name};
use serde::{Deserialize, Serialize};

use crate::containers::{Number, Numbered};
use crate::dir::Dir;
use crate::error::Error;
use crate::lock::Guard;
use crate::store::{FILES, Store};
use crate::stored;

pub const FILE_LIMIT: u64 = 256 << 10;
pub const FILES_PER_OWNER: usize = 64;

const INDEX: &str = "index.json";
const CONTENT_MODE: u32 = 0o444;

type Kept = BTreeMap<String, BTreeSet<String>>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    Container(Number),
    Stack(AdoptedName),
}

impl Owner {
    fn directory(&self) -> String {
        match self {
            Self::Container(number) => number.to_string(),
            Self::Stack(name) => Digest::of(name.as_str().as_bytes()).hex().to_owned(),
        }
    }
}

impl fmt::Display for Owner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Container(number) => write!(formatter, "container {number}"),
            Self::Stack(name) => write!(formatter, "stack {name}"),
        }
    }
}

pub struct Content(Vec<u8>);

impl Content {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Result<Self, Error> {
        let bytes = bytes.into();
        if bytes.len() as u64 > FILE_LIMIT {
            return Err(Error::FileTooLarge { limit: FILE_LIMIT });
        }
        Ok(Self(bytes))
    }
}

impl fmt::Debug for Content {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Content({} bytes)", self.0.len())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeldFile {
    pub owner: Owner,
    pub name: Name,
    pub content: Digest,
    pub size: u64,
    pub secret: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Files<'a> {
    store: &'a Store,
}

impl<'a> Files<'a> {
    pub(crate) fn new(store: &'a Store) -> Self {
        Self { store }
    }

    pub fn list(&self, owner: &Owner) -> Result<Vec<HeldFile>, Error> {
        match self.shelf(owner)? {
            Some(shelf) => index_of(&shelf),
            None => Ok(Vec::new()),
        }
    }

    pub fn put(
        &self,
        guard: &Guard<'_>,
        owner: &Owner,
        name: &Name,
        content: &Content,
        secret: bool,
    ) -> Result<HeldFile, Error> {
        guard.holds(self.store)?;
        self.owner_is_known(owner)?;
        let shelf = self.store.dir(FILES)?.ensure_private(&owner.directory())?;
        let mut index = index_of(&shelf)?;
        let held = HeldFile {
            owner: owner.clone(),
            name: name.clone(),
            content: Digest::of(&content.0),
            size: content.0.len() as u64,
            secret,
        };
        let place = index.iter().position(|file| file.name == *name);
        if place.is_none() && index.len() >= FILES_PER_OWNER {
            return Err(Error::TooManyFiles {
                owner: owner.clone(),
                most: FILES_PER_OWNER,
            });
        }
        shelf.write(held.content.hex(), &content.0, CONTENT_MODE)?;
        match place {
            Some(place) => index[place] = held.clone(),
            None => index.push(held.clone()),
        }
        stored::save(&shelf, INDEX, &index)?;
        self.drop_unused(owner, &shelf)?;
        tracing::info!(%owner, %name, size = held.size, secret, "a settings file is written");
        Ok(held)
    }

    pub fn remove(&self, guard: &Guard<'_>, owner: &Owner, name: &Name) -> Result<bool, Error> {
        guard.holds(self.store)?;
        self.owner_is_known(owner)?;
        let Some(shelf) = self.shelf(owner)? else {
            return Ok(false);
        };
        let mut index = index_of(&shelf)?;
        let before = index.len();
        index.retain(|file| file.name != *name);
        let was_there = index.len() < before;
        if was_there {
            stored::save(&shelf, INDEX, &index)?;
        }
        self.drop_unused(owner, &shelf)?;
        Ok(was_there)
    }

    pub fn verify(&self, files: &[HeldFile]) -> Result<Vec<StoredFile>, Error> {
        files.iter().map(|file| self.verified(file)).collect()
    }

    pub(crate) fn clean(&self, guard: &Guard<'_>) -> Result<usize, Error> {
        guard.holds(self.store)?;
        let Some(kept) = self.kept()? else {
            return Ok(0);
        };
        let shelves = self.store.dir(FILES)?;
        shelves.clear_staged()?;
        let mut removed = 0;
        for directory in shelves.names()? {
            match kept.get(&directory) {
                Some(used) => {
                    let shelf = shelves.expect_child(&directory)?.private()?;
                    removed += sweep(&shelf, used)?;
                }
                None => removed += usize::from(shelves.remove_dir_of_files(&directory)?),
            }
        }
        Ok(removed)
    }

    fn shelf(&self, owner: &Owner) -> Result<Option<Dir>, Error> {
        self.store
            .dir(FILES)?
            .child(&owner.directory())?
            .map(Dir::private)
            .transpose()
    }

    fn owner_is_known(&self, owner: &Owner) -> Result<(), Error> {
        let is_known = match owner {
            Owner::Container(number) => self.store.containers().get(*number)?.is_some(),
            Owner::Stack(name) => self
                .store
                .containers()
                .whole()?
                .iter()
                .any(|entry| entry.container.stack.as_ref() == Some(name)),
        };
        if is_known {
            Ok(())
        } else {
            Err(Error::UnknownOwner(owner.clone()))
        }
    }

    fn verified(&self, file: &HeldFile) -> Result<StoredFile, Error> {
        let missing = || Error::FileMissing {
            owner: file.owner.clone(),
            name: file.name.clone(),
        };
        let shelf = self.shelf(&file.owner)?.ok_or_else(missing)?;
        let bytes = shelf
            .read(file.content.hex(), CONTENT_MODE, FILE_LIMIT)?
            .ok_or_else(missing)?;
        if Digest::of(&bytes) != file.content {
            return Err(Error::FileChanged {
                owner: file.owner.clone(),
                name: file.name.clone(),
            });
        }
        StoredFile::new(file.name.clone(), &file.owner.directory(), &file.content)
            .map_err(|_| Error::NotPlain)
    }

    fn drop_unused(&self, owner: &Owner, shelf: &Dir) -> Result<(), Error> {
        if let Some(kept) = self.kept()? {
            let used = kept.get(&owner.directory()).cloned().unwrap_or_default();
            sweep(shelf, &used)?;
        }
        Ok(())
    }

    fn kept(&self) -> Result<Option<Kept>, Error> {
        let Some(containers) = self.store.containers().whole_if_none_is_broken()? else {
            tracing::warn!("a container record is broken, so no settings file is dropped");
            return Ok(None);
        };
        let mut kept = Kept::new();
        for Numbered { number, container } in containers {
            kept.entry(Owner::Container(number).directory())
                .or_default();
            for file in container.files() {
                kept.entry(file.owner.directory())
                    .or_default()
                    .insert(file.content.hex().to_owned());
            }
            if let Some(stack) = container.stack {
                kept.entry(Owner::Stack(stack).directory()).or_default();
            }
        }
        Ok(Some(kept))
    }
}

fn index_of(shelf: &Dir) -> Result<Vec<HeldFile>, Error> {
    Ok(stored::load(shelf, INDEX)?.unwrap_or_default())
}

fn sweep(shelf: &Dir, used: &BTreeSet<String>) -> Result<usize, Error> {
    shelf.clear_staged()?;
    let index = index_of(shelf)?;
    let mut removed = 0;
    for name in shelf.names()? {
        let is_used = name == INDEX
            || used.contains(&name)
            || index.iter().any(|file| file.content.hex() == name);
        if !is_used {
            shelf.unlink(&name)?;
            removed += 1;
        }
    }
    if removed > 0 {
        shelf.sync()?;
    }
    Ok(removed)
}
