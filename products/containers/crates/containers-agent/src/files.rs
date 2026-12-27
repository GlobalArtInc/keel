use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use keel_containers_rules::body::StoredFile;
use keel_containers_rules::names::{AdoptedName, Digest, FileName};
use serde::de::{Deserializer, Error as _};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::containers::{Number, Numbered};
use crate::dir::Dir;
use crate::error::Error;
use crate::keys::{Key, Mark};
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
    pub(crate) fn directory(&self) -> String {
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

#[derive(Clone, Serialize)]
#[serde(transparent)]
pub struct FileText(String);

impl FileText {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for FileText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "FileText({} bytes)", self.0.len())
    }
}

impl<'de> Deserialize<'de> for FileText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::String(text) if text.len() as u64 <= FILE_LIMIT => Ok(Self(text)),
            _ => Err(D::Error::custom("expected a text of up to 256 KiB")),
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
    pub name: FileName,
    pub mark: Mark,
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
        name: &FileName,
        content: &Content,
        secret: bool,
    ) -> Result<HeldFile, Error> {
        guard.holds(self.store)?;
        self.owner_is_known(owner)?;
        let shelf = self.store.dir(FILES)?.ensure_private(&owner.directory())?;
        let mut index = index_of(&shelf)?;
        let place = index.iter().position(|file| file.name == *name);
        if place.is_none() && index.len() >= FILES_PER_OWNER {
            return Err(Error::TooManyFiles {
                owner: owner.clone(),
                most: FILES_PER_OWNER,
            });
        }
        let held = self.written(&shelf, owner, name, content, secret)?;
        match place {
            Some(place) => index[place] = held.clone(),
            None => index.push(held.clone()),
        }
        stored::save(&shelf, INDEX, &index)?;
        self.drop_unused(owner, &shelf)?;
        tracing::info!(%owner, %name, size = held.size, secret, "a settings file is written");
        Ok(held)
    }

    pub(crate) fn put_aside(
        &self,
        guard: &Guard<'_>,
        owner: &Owner,
        new: &[(&FileName, Content, bool)],
        staying: usize,
    ) -> Result<Vec<HeldFile>, Error> {
        guard.holds(self.store)?;
        self.owner_is_known(owner)?;
        if staying + new.len() > FILES_PER_OWNER {
            return Err(Error::TooManyFiles {
                owner: owner.clone(),
                most: FILES_PER_OWNER,
            });
        }
        let shelf = self.store.dir(FILES)?.ensure_private(&owner.directory())?;
        self.drop_unused(owner, &shelf)?;
        let mut aside = Vec::new();
        for (name, content, secret) in new {
            let held = self.written(&shelf, owner, name, content, *secret)?;
            tracing::info!(%owner, %name, size = held.size, secret, "a settings file is put aside");
            aside.push(held);
        }
        Ok(aside)
    }

    pub(crate) fn tidy(&self, guard: &Guard<'_>, owner: &Owner) -> Result<(), Error> {
        guard.holds(self.store)?;
        match self.shelf(owner)? {
            Some(shelf) => self.drop_unused(owner, &shelf),
            None => Ok(()),
        }
    }

    pub(crate) fn name_only(
        &self,
        guard: &Guard<'_>,
        owner: &Owner,
        files: &[HeldFile],
    ) -> Result<(), Error> {
        guard.holds(self.store)?;
        self.owner_is_known(owner)?;
        let shelf = self.store.dir(FILES)?.ensure_private(&owner.directory())?;
        stored::save(&shelf, INDEX, &files)?;
        self.drop_unused(owner, &shelf)
    }

    pub(crate) fn name_also(
        &self,
        guard: &Guard<'_>,
        owner: &Owner,
        files: &[HeldFile],
    ) -> Result<(), Error> {
        if files.iter().all(|file| file.owner != *owner) {
            return self.tidy(guard, owner);
        }
        let mut index = self.list(owner)?;
        for file in files.iter().filter(|file| file.owner == *owner) {
            match index.iter().position(|known| known.name == file.name) {
                Some(place) => index[place] = file.clone(),
                None => index.push(file.clone()),
            }
        }
        self.name_only(guard, owner, &index)
    }

    pub fn remove(&self, guard: &Guard<'_>, owner: &Owner, name: &FileName) -> Result<bool, Error> {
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
        let key = self.store.key()?;
        files.iter().map(|file| self.verified(&key, file)).collect()
    }

    pub(crate) fn content(&self, file: &HeldFile) -> Result<Content, Error> {
        self.read(&self.store.key()?, file)
    }

    pub(crate) fn text(&self, file: &HeldFile) -> Result<FileText, Error> {
        let Content(bytes) = self.content(file)?;
        String::from_utf8(bytes)
            .map(FileText)
            .map_err(|_| Error::FileNotText {
                owner: file.owner.clone(),
                name: file.name.clone(),
            })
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

    fn written(
        &self,
        shelf: &Dir,
        owner: &Owner,
        name: &FileName,
        content: &Content,
        secret: bool,
    ) -> Result<HeldFile, Error> {
        let held = HeldFile {
            owner: owner.clone(),
            name: name.clone(),
            mark: self.store.mark(&content.0)?,
            size: content.0.len() as u64,
            secret,
        };
        shelf.write(held.mark.as_str(), &content.0, CONTENT_MODE)?;
        Ok(held)
    }

    fn owner_is_known(&self, owner: &Owner) -> Result<(), Error> {
        let is_known = match owner {
            Owner::Container(number) => self.store.containers().get(*number)?.is_some(),
            Owner::Stack(name) => self
                .store
                .containers()
                .first(|container| container.stack.as_ref() == Some(name))?
                .is_some(),
        };
        if is_known {
            Ok(())
        } else {
            Err(Error::UnknownOwner(owner.clone()))
        }
    }

    fn read(&self, key: &Key, file: &HeldFile) -> Result<Content, Error> {
        let missing = || Error::FileMissing {
            owner: file.owner.clone(),
            name: file.name.clone(),
        };
        let shelf = self.shelf(&file.owner)?.ok_or_else(missing)?;
        let bytes = shelf
            .read(file.mark.as_str(), CONTENT_MODE, FILE_LIMIT)?
            .ok_or_else(missing)?;
        if key.mark(&bytes)? != file.mark {
            return Err(Error::FileChanged {
                owner: file.owner.clone(),
                name: file.name.clone(),
            });
        }
        Ok(Content(bytes))
    }

    fn verified(&self, key: &Key, file: &HeldFile) -> Result<StoredFile, Error> {
        self.read(key, file)?;
        StoredFile::new(
            file.name.clone(),
            &file.owner.directory(),
            file.mark.digest(),
        )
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
        let containers = match self.store.containers().whole() {
            Ok(containers) => containers,
            Err(error @ Error::BrokenRecord { .. }) => {
                tracing::warn!(%error, "no settings file is dropped");
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let mut kept = Kept::new();
        for Numbered { number, container } in containers {
            kept.entry(Owner::Container(number).directory())
                .or_default();
            for file in container.files() {
                kept.entry(file.owner.directory())
                    .or_default()
                    .insert(file.mark.as_str().to_owned());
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
            || index.iter().any(|file| file.mark.as_str() == name);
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
