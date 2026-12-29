use std::collections::BTreeSet;
use std::fmt;

use keel_containers_rules::kind::Record;
use keel_containers_rules::names::{AdoptedName, ContainerId, Digest, FileName, OperationId};
use keel_containers_rules::ports::Published;
use keel_containers_rules::spec::RecordedSpec;
use serde::{Deserialize, Serialize};

use crate::dir::Dir;
use crate::error::Error;
use crate::files::{HeldFile, Owner};
use crate::lock::Guard;
use crate::names::EngineName;
use crate::store::{Broken, CONTAINERS, Entry, FILES, Store};
use crate::stored;

pub(crate) const NEXT: &str = "next.json";

const SUFFIX: &str = ".json";
const MOST_NUMBERS: u64 = 1 << 53;
const MOST_CONTAINERS: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Number(u64);

impl Number {
    pub fn get(self) -> u64 {
        self.0
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        let number: u64 = text.parse().ok()?;
        ((1..=MOST_NUMBERS).contains(&number) && number.to_string() == text).then_some(Self(number))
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
    slot: u32,
}

impl Default for Next {
    fn default() -> Self {
        Self { next: 1, slot: 0 }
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
    pub published: Vec<Published>,
    pub bound: Option<Bound>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    pub operation: OperationId,
    pub next: Option<Made>,
    pub former: Option<Former>,
    pub was_running: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Former {
    pub id: ContainerId,
    pub name: EngineName,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub volumes: BTreeSet<String>,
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

impl Made {
    pub(crate) fn file(&self, name: &FileName) -> Option<&HeldFile> {
        self.files.iter().find(|file| file.name == *name)
    }

    pub(crate) fn hides(&self, name: &FileName) -> bool {
        let is_kept_secret = self.file(name).is_some_and(|file| file.secret);
        is_kept_secret || self.spec.secrets.iter().any(|file| file.name == *name)
    }
}

impl ContainerRecord {
    pub(crate) fn all_made(&self) -> impl Iterator<Item = &Made> {
        let next = self
            .pending
            .as_ref()
            .and_then(|pending| pending.next.as_ref());
        std::iter::once(&self.current)
            .chain(&self.previous)
            .chain(next)
    }

    pub(crate) fn engine_ids(&self) -> impl Iterator<Item = &ContainerId> {
        let former = self
            .pending
            .as_ref()
            .and_then(|pending| pending.former.as_ref())
            .map(|former| &former.id);
        self.all_made()
            .filter_map(|made| made.bound.as_ref())
            .map(|bound| &bound.id)
            .chain(former)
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
    most: usize,
}

impl<'a> Containers<'a> {
    pub(crate) fn new(store: &'a Store) -> Self {
        Self {
            store,
            most: MOST_CONTAINERS,
        }
    }

    pub fn list(&self) -> Result<Vec<Entry<Numbered>>, Error> {
        records_in(&self.store.dir(CONTAINERS)?)
    }

    pub fn get(&self, number: Number) -> Result<Option<ContainerRecord>, Error> {
        stored::load(&self.store.dir(CONTAINERS)?, &number.file())
    }

    pub fn find(&self, id: &ContainerId) -> Result<Option<Numbered>, Error> {
        self.first(|container| container.engine_ids().any(|known| known == id))
    }

    pub fn add(&self, guard: &Guard<'_>, container: &ContainerRecord) -> Result<Number, Error> {
        guard.holds(self.store)?;
        if self.store.dir(CONTAINERS)?.names()?.len() >= self.most {
            return Err(Error::TooManyContainers(self.most));
        }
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
        let Some(gone) = self.get(number)? else {
            return Ok(false);
        };
        self.store.dir(CONTAINERS)?.remove(&number.file())?;
        let files = self.store.dir(FILES)?;
        files.remove_dir_of_files(&Owner::Container(number).directory())?;
        if let Some(stack) = gone.stack
            && self.is_last_of(&stack)?
        {
            files.remove_dir_of_files(&Owner::Stack(stack).directory())?;
        }
        Ok(true)
    }

    pub(crate) fn whole(&self) -> Result<Vec<Numbered>, Error> {
        self.list()?
            .into_iter()
            .map(|entry| match entry {
                Entry::Whole(numbered) => Ok(numbered),
                Entry::Broken(broken) => Err(broken.into()),
            })
            .collect()
    }

    pub(crate) fn first(
        &self,
        is_wanted: impl Fn(&ContainerRecord) -> bool,
    ) -> Result<Option<Numbered>, Error> {
        let mut unread = None;
        for entry in self.list()? {
            match entry {
                Entry::Whole(numbered) if is_wanted(&numbered.container) => {
                    return Ok(Some(numbered));
                }
                Entry::Whole(_) => {}
                Entry::Broken(broken) => unread = unread.or(Some(broken)),
            }
        }
        unread.map_or(Ok(None), |broken| Err(broken.into()))
    }

    pub(crate) fn next_range(
        &self,
        guard: &Guard<'_>,
        slots: u32,
        is_free: impl Fn(u32) -> bool,
    ) -> Result<Option<u32>, Error> {
        guard.holds(self.store)?;
        let next = self.next()?;
        let start = next.slot % slots;
        let Some(slot) = (start..slots).chain(0..start).find(|slot| is_free(*slot)) else {
            return Ok(None);
        };
        self.keep_next(&Next {
            slot: (slot + 1) % slots,
            ..next
        })?;
        Ok(Some(slot))
    }

    fn is_last_of(&self, stack: &AdoptedName) -> Result<bool, Error> {
        match self.first(|container| container.stack.as_ref() == Some(stack)) {
            Ok(another) => Ok(another.is_none()),
            Err(error @ Error::BrokenRecord { .. }) => {
                tracing::warn!(%error, "the files of a stack stay until every record is read");
                Ok(false)
            }
            Err(error) => Err(error),
        }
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
        let kept = self.next()?;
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
        if number > MOST_NUMBERS {
            return Err(Error::NoNumberLeft);
        }
        self.keep_next(&Next {
            next: number + 1,
            ..kept
        })?;
        Ok(Number(number))
    }

    fn next(&self) -> Result<Next, Error> {
        let root = &self.store.root;
        stored::load(root, NEXT)?.ok_or(Error::Missing {
            path: root.path_of(NEXT)?,
        })
    }

    fn keep_next(&self, next: &Next) -> Result<(), Error> {
        stored::save(&self.store.root, NEXT, next)
    }
}

pub(crate) fn records_in(dir: &Dir) -> Result<Vec<Entry<Numbered>>, Error> {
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
        match stored::load(dir, &file) {
            Ok(Some(container)) => entries.push(Entry::Whole(Numbered { number, container })),
            Ok(None) => {}
            Err(reason) => entries.push(Entry::Broken(Broken { file, reason })),
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn a_full_directory_takes_no_more_records() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap().join("state");
        let store = Store::open(&root, nix::unistd::geteuid().as_raw()).unwrap();
        let guard = store
            .lock(Instant::now() + Duration::from_secs(10))
            .unwrap();
        let sample = include_str!("../tests/state/samples/container-1.json");
        let sample: serde_json::Value = serde_json::from_str(sample).unwrap();
        let record: ContainerRecord = serde_json::from_value(sample["content"].clone()).unwrap();
        let containers = Containers {
            store: &store,
            most: 1,
        };
        assert!(containers.add(&guard, &record).is_ok());
        let over = containers.add(&guard, &record);
        assert!(matches!(over, Err(Error::TooManyContainers(1))));
        assert!(root.join("containers/1.json").exists());
    }
}
