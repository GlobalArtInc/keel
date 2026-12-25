use std::collections::BTreeSet;
use std::fmt;

use keel_containers_rules::kind::Record;
use keel_containers_rules::names::{AdoptedName, ContainerId, Digest, Name};
use keel_containers_rules::spec::RecordedSpec;
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::files::HeldFile;
use crate::lock::Guard;
use crate::names::{EngineName, OpId};
use crate::store::{Broken, CONTAINERS, Entry, FILES, Store};
use crate::stored;

pub(crate) const NEXT: &str = "next.json";

const SUFFIX: &str = ".json";
const MOST: u64 = 1 << 53;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Number(u64);

impl Number {
    pub fn get(self) -> u64 {
        self.0
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        let number: u64 = text.parse().ok()?;
        ((1..=MOST).contains(&number) && number.to_string() == text).then_some(Self(number))
    }

    fn file(self) -> String {
        format!("{self}{SUFFIX}")
    }
}

impl fmt::Display for Number {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Next {
    next: u64,
}

impl Default for Next {
    fn default() -> Self {
        Self { next: 1 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Want {
    Running,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bound {
    pub id: ContainerId,
    pub record: Record,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Made {
    pub engine_name: EngineName,
    pub image: Digest,
    pub spec: RecordedSpec,
    pub files: Vec<HeldFile>,
    pub bound: Option<Bound>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    pub operation: OpId,
    pub step: Name,
    pub next: Option<Made>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerRecord {
    pub want: Want,
    pub stack: Option<AdoptedName>,
    pub service: Option<AdoptedName>,
    pub first_id: Option<u32>,
    pub current: Made,
    pub previous: Option<Made>,
    pub pending: Option<Pending>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Numbered {
    pub number: Number,
    pub container: ContainerRecord,
}

impl ContainerRecord {
    fn all_made(&self) -> impl Iterator<Item = &Made> {
        let next = self
            .pending
            .as_ref()
            .and_then(|pending| pending.next.as_ref());
        std::iter::once(&self.current)
            .chain(&self.previous)
            .chain(next)
    }

    fn engine_ids(&self) -> impl Iterator<Item = &ContainerId> {
        self.all_made()
            .filter_map(|made| made.bound.as_ref())
            .map(|bound| &bound.id)
    }

    pub(crate) fn files(&self) -> impl Iterator<Item = &HeldFile> {
        self.all_made().flat_map(|made| &made.files)
    }

    fn claims_the_same_as(&self, other: &Self) -> bool {
        self.first_id == other.first_id && self.engine_ids().eq(other.engine_ids())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Containers<'a> {
    store: &'a Store,
}

impl<'a> Containers<'a> {
    pub(crate) fn new(store: &'a Store) -> Self {
        Self { store }
    }

    pub fn list(&self) -> Result<Vec<Entry<Numbered>>, Error> {
        let dir = self.store.dir(CONTAINERS)?;
        let mut names: Vec<(Option<Number>, String)> = dir
            .names()?
            .into_iter()
            .map(|name| (name.strip_suffix(SUFFIX).and_then(Number::parse), name))
            .collect();
        names.sort();
        let mut entries = Vec::new();
        for (number, file) in names {
            let Some(number) = number else {
                let path = dir.path().join(&file);
                entries.push(Entry::Broken(Broken {
                    file,
                    reason: Error::Stray { path },
                }));
                continue;
            };
            match stored::load(&dir, &file) {
                Ok(Some(container)) => entries.push(Entry::Whole(Numbered { number, container })),
                Ok(None) => {}
                Err(reason) => entries.push(Entry::Broken(Broken { file, reason })),
            }
        }
        Ok(entries)
    }

    pub fn get(&self, number: Number) -> Result<Option<ContainerRecord>, Error> {
        stored::load(&self.store.dir(CONTAINERS)?, &number.file())
    }

    pub fn find(&self, id: &ContainerId) -> Result<Option<Numbered>, Error> {
        Ok(self
            .whole()?
            .into_iter()
            .find(|entry| entry.container.engine_ids().any(|known| known == id)))
    }

    pub fn add(&self, guard: &Guard<'_>, container: &ContainerRecord) -> Result<Number, Error> {
        guard.holds(self.store)?;
        self.claims_nothing_taken(None, container)?;
        let number = self.next_number()?;
        stored::save(&self.store.dir(CONTAINERS)?, &number.file(), container)?;
        Ok(number)
    }

    pub fn save(
        &self,
        guard: &Guard<'_>,
        number: Number,
        container: &ContainerRecord,
    ) -> Result<(), Error> {
        guard.holds(self.store)?;
        let before = self.get(number)?.ok_or(Error::UnknownContainer(number))?;
        if !before.claims_the_same_as(container) {
            self.claims_nothing_taken(Some(number), container)?;
        }
        stored::save(&self.store.dir(CONTAINERS)?, &number.file(), container)
    }

    pub fn remove(&self, guard: &Guard<'_>, number: Number) -> Result<bool, Error> {
        guard.holds(self.store)?;
        if self.get(number)?.is_none() {
            return Ok(false);
        }
        self.store.dir(CONTAINERS)?.remove(&number.file())?;
        self.store
            .dir(FILES)?
            .remove_dir_of_files(&number.to_string())?;
        Ok(true)
    }

    pub(crate) fn whole(&self) -> Result<Vec<Numbered>, Error> {
        Ok(self
            .list()?
            .into_iter()
            .filter_map(|entry| match entry {
                Entry::Whole(numbered) => Some(numbered),
                Entry::Broken(_) => None,
            })
            .collect())
    }

    pub(crate) fn whole_if_none_is_broken(&self) -> Result<Option<Vec<Numbered>>, Error> {
        let mut whole = Vec::new();
        for entry in self.list()? {
            match entry {
                Entry::Whole(numbered) => whole.push(numbered),
                Entry::Broken(Broken {
                    reason: Error::Stray { .. },
                    ..
                }) => {}
                Entry::Broken(_) => return Ok(None),
            }
        }
        Ok(Some(whole))
    }

    fn claims_nothing_taken(
        &self,
        own: Option<Number>,
        container: &ContainerRecord,
    ) -> Result<(), Error> {
        let mut ids = BTreeSet::new();
        if !container.engine_ids().all(|id| ids.insert(id)) {
            return Err(Error::RepeatedId);
        }
        for other in self.whole()? {
            let theirs = &other.container;
            let same_range = container.first_id.is_some() && container.first_id == theirs.first_id;
            let same_id = theirs.engine_ids().any(|id| ids.contains(id));
            if own != Some(other.number) && (same_range || same_id) {
                return Err(Error::Taken {
                    other: other.number,
                });
            }
        }
        Ok(())
    }

    fn next_number(&self) -> Result<Number, Error> {
        let root = &self.store.root;
        let kept: Next = stored::load(root, NEXT)?.ok_or(Error::Missing {
            path: root.path_of(NEXT)?,
        })?;
        let records = self.store.dir(CONTAINERS)?.names()?;
        let owners = self.store.dir(FILES)?.names()?;
        let used = records
            .iter()
            .filter_map(|name| name.strip_suffix(SUFFIX))
            .chain(owners.iter().map(String::as_str))
            .filter_map(Number::parse)
            .map(Number::get)
            .max()
            .unwrap_or_default();
        let number = kept.next.max(used + 1);
        if number > MOST {
            return Err(Error::NoNumberLeft);
        }
        stored::save(root, NEXT, &Next { next: number + 1 })?;
        Ok(Number(number))
    }
}
