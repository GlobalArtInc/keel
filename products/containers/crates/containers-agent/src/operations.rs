use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keel_containers_rules::names::{ContainerId, Digest, Name, OperationId};
use serde::{Deserialize, Serialize};

use crate::containers::Number;
use crate::error::Error;
use crate::keys::Mark;
use crate::lock::Guard;
use crate::secrets::Secrets;
use crate::store::{Broken, Entry, OPERATIONS, Store};
use crate::stored;

const SUFFIX: &str = ".json";
const MOST: usize = 10_000;
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const PARAM_CHARS: usize = 500;
const INTERRUPTED: &str = "containers.failed.interrupted";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    pub id: OperationId,
    pub kind: Name,
    pub args: Mark,
    pub container: Option<Number>,
    pub step: Option<Name>,
    pub cause: Option<Failure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck: Option<Failure>,
    pub outcome: Option<Outcome>,
    pub started: u64,
    pub changed: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Done(Done),
    Failed(Failure),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Done {
    pub container: Option<Number>,
    pub id: Option<ContainerId>,
    pub image: Option<Digest>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    key: String,
    params: BTreeMap<String, String>,
}

impl Failure {
    pub fn new(
        key: &'static str,
        params: &BTreeMap<&'static str, String>,
        secrets: &Secrets,
    ) -> Self {
        let params = params.iter().map(|(name, value)| {
            let shown: String = secrets.hide(value).chars().take(PARAM_CHARS).collect();
            ((*name).to_owned(), shown)
        });
        Self {
            key: key.to_owned(),
            params: params.collect(),
        }
    }

    pub(crate) fn plain(key: &'static str) -> Self {
        Self {
            key: key.to_owned(),
            params: BTreeMap::new(),
        }
    }

    pub(crate) fn add(&mut self, name: &str, value: &str) {
        let value = value.chars().take(PARAM_CHARS).collect();
        self.params.insert(name.to_owned(), value);
    }

    pub(crate) fn forget(&mut self, name: &str) {
        self.params.remove(name);
    }

    pub(crate) fn hide(&mut self, secrets: &Secrets) {
        for value in self.params.values_mut() {
            *value = secrets.hide(value);
        }
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn params(&self) -> &BTreeMap<String, String> {
        &self.params
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Begun {
    New,
    Earlier(Box<Operation>),
}

#[derive(Clone, Copy, Debug)]
pub struct Operations<'a> {
    store: &'a Store,
    most: usize,
}

impl<'a> Operations<'a> {
    pub(crate) fn new(store: &'a Store) -> Self {
        Self { store, most: MOST }
    }

    pub fn list(&self) -> Result<Vec<Entry<Operation>>, Error> {
        let dir = self.store.dir(OPERATIONS)?;
        let mut entries = Vec::new();
        for file in dir.names()? {
            if file
                .strip_suffix(SUFFIX)
                .is_none_or(|id| OperationId::new(id).is_err())
            {
                let path = dir.path().join(&file);
                entries.push(Entry::Broken(Broken {
                    file,
                    reason: Error::Stray { path },
                }));
                continue;
            }
            match stored::load(&dir, &file) {
                Ok(Some(operation)) => entries.push(Entry::Whole(operation)),
                Ok(None) => {}
                Err(reason) => entries.push(Entry::Broken(Broken { file, reason })),
            }
        }
        Ok(entries)
    }

    pub fn get(&self, id: &OperationId) -> Result<Option<Operation>, Error> {
        stored::load(&self.store.dir(OPERATIONS)?, &file_of(id))
    }

    pub fn earlier(
        &self,
        id: &OperationId,
        kind: &Name,
        args: &Mark,
    ) -> Result<Option<Operation>, Error> {
        match self.get(id)? {
            Some(earlier) if earlier.kind != *kind || earlier.args != *args => {
                Err(Error::OtherArguments(id.clone()))
            }
            earlier => Ok(earlier),
        }
    }

    pub fn begin(
        &self,
        guard: &Guard<'_>,
        id: &OperationId,
        kind: &Name,
        args: &Mark,
        now: SystemTime,
    ) -> Result<Begun, Error> {
        guard.holds(self.store)?;
        if let Some(earlier) = self.earlier(id, kind, args)? {
            return Ok(Begun::Earlier(Box::new(earlier)));
        }
        if self.is_full()? {
            self.clean(guard, now)?;
            if self.is_full()? {
                return Err(Error::TooManyOperations(self.most));
            }
        }
        let now = seconds(now);
        self.save(&Operation {
            id: id.clone(),
            kind: kind.clone(),
            args: args.clone(),
            container: None,
            step: None,
            cause: None,
            stuck: None,
            outcome: None,
            started: now,
            changed: now,
        })?;
        Ok(Begun::New)
    }

    pub fn step(
        &self,
        guard: &Guard<'_>,
        id: &OperationId,
        step: &Name,
        container: Option<Number>,
        now: SystemTime,
    ) -> Result<(), Error> {
        let mut operation = self.unfinished(guard, id)?;
        operation.step = Some(step.clone());
        operation.stuck = None;
        operation.container = container.or(operation.container);
        operation.changed = seconds(now);
        self.save(&operation)
    }

    pub(crate) fn concerns(
        &self,
        guard: &Guard<'_>,
        id: &OperationId,
        container: Number,
    ) -> Result<(), Error> {
        let mut operation = self.unfinished(guard, id)?;
        operation.container = Some(container);
        self.save(&operation)
    }

    pub(crate) fn turn_back(
        &self,
        guard: &Guard<'_>,
        id: &OperationId,
        step: &Name,
        cause: Failure,
        now: SystemTime,
    ) -> Result<(), Error> {
        let mut operation = self.unfinished(guard, id)?;
        operation.step = Some(step.clone());
        operation.stuck = None;
        operation.cause = operation.cause.or(Some(cause));
        operation.changed = seconds(now);
        self.save(&operation)
    }

    pub(crate) fn mark_stuck(
        &self,
        guard: &Guard<'_>,
        id: &OperationId,
        why: Failure,
    ) -> Result<(), Error> {
        let mut operation = self.unfinished(guard, id)?;
        if operation.stuck.as_ref() == Some(&why) {
            return Ok(());
        }
        operation.stuck = Some(why);
        self.save(&operation)
    }

    pub fn finish(
        &self,
        guard: &Guard<'_>,
        id: &OperationId,
        outcome: Outcome,
        now: SystemTime,
    ) -> Result<(), Error> {
        let mut operation = self.unfinished(guard, id)?;
        operation.stuck = None;
        operation.outcome = Some(outcome);
        operation.changed = seconds(now);
        self.save(&operation)
    }

    pub fn interrupt(
        &self,
        guard: &Guard<'_>,
        now: SystemTime,
        goes_on: impl Fn(&Operation) -> bool,
    ) -> Result<Vec<OperationId>, Error> {
        guard.holds(self.store)?;
        let mut interrupted = Vec::new();
        for entry in self.list()? {
            if let Entry::Whole(operation) = entry
                && operation.outcome.is_none()
                && !goes_on(&operation)
            {
                let failure = Failure::new(INTERRUPTED, &BTreeMap::new(), &Secrets::default());
                self.finish(guard, &operation.id, Outcome::Failed(failure), now)?;
                interrupted.push(operation.id);
            }
        }
        Ok(interrupted)
    }

    pub(crate) fn clean(&self, guard: &Guard<'_>, now: SystemTime) -> Result<usize, Error> {
        guard.holds(self.store)?;
        let dir = self.store.dir(OPERATIONS)?;
        dir.clear_staged()?;
        let kept = dir.names()?.len();
        let surplus = if kept >= self.most {
            kept - self.most + self.most.div_ceil(10)
        } else {
            0
        };
        let mut finished: Vec<(u64, OperationId)> = self
            .list()?
            .into_iter()
            .filter_map(|entry| match entry {
                Entry::Whole(operation) if operation.outcome.is_some() => {
                    Some((operation.changed, operation.id))
                }
                Entry::Whole(_) | Entry::Broken(_) => None,
            })
            .collect();
        finished.sort();
        let oldest = seconds(now).saturating_sub(KEPT_FOR.as_secs());
        let mut removed = 0;
        for (place, (changed, id)) in finished.iter().enumerate() {
            if *changed < oldest || place < surplus {
                dir.unlink(&file_of(id))?;
                removed += 1;
            }
        }
        if removed > 0 {
            dir.sync()?;
        }
        Ok(removed)
    }

    fn is_full(&self) -> Result<bool, Error> {
        Ok(self.store.dir(OPERATIONS)?.names()?.len() >= self.most)
    }

    fn unfinished(&self, guard: &Guard<'_>, id: &OperationId) -> Result<Operation, Error> {
        guard.holds(self.store)?;
        let operation = self
            .get(id)?
            .ok_or_else(|| Error::UnknownOperation(id.clone()))?;
        if operation.outcome.is_some() {
            return Err(Error::Finished(id.clone()));
        }
        Ok(operation)
    }

    fn save(&self, operation: &Operation) -> Result<(), Error> {
        let dir = self.store.dir(OPERATIONS)?;
        stored::save(&dir, &file_of(&operation.id), operation)
    }
}

fn file_of(id: &OperationId) -> String {
    format!("{id}{SUFFIX}")
}

pub(crate) fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn a_full_directory_gives_up_its_oldest_finished_operations_and_no_other() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap().join("state");
        let store = Store::open(&root, nix::unistd::geteuid().as_raw()).unwrap();
        let guard = store
            .lock(Instant::now() + Duration::from_secs(10))
            .unwrap();
        let operations = Operations {
            store: &store,
            most: 3,
        };
        let id = |place: usize| OperationId::new(format!("{place:026}")).unwrap();
        let at = |place: usize| UNIX_EPOCH + Duration::from_secs(1_000_000 + place as u64);
        let kind = Name::new("create").unwrap();
        let args = store.mark(b"args").unwrap();
        let begin = |place| operations.begin(&guard, &id(place), &kind, &args, at(place));
        for place in 0..3 {
            begin(place).unwrap();
        }
        assert!(matches!(begin(3), Err(Error::TooManyOperations(3))));
        for place in [2, 1] {
            let done = Outcome::Done(Done::default());
            operations
                .finish(&guard, &id(place), done, at(10 - place))
                .unwrap();
        }
        assert_eq!(begin(3).unwrap(), Begun::New);
        let left: Vec<bool> = (0..4)
            .map(|place| operations.get(&id(place)).unwrap().is_some())
            .collect();
        assert_eq!(left, [true, true, false, true]);
    }
}
