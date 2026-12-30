use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use keel::prelude::*;
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::types::without_value;

use crate::book::Book;
use crate::folder::Folder;
use crate::ops::ERROR_IO;
use crate::tasks::{Kind, List, Task};

const ACCOUNTS: &str = "accounts";
const STATE: &str = "state";
const LIST_SUFFIX: &str = ".json";
const BROKEN_SUFFIX: &str = ".broken";
const STATE_SUFFIX: &str = ".state";
const VERSION: u32 = 1;
const FILE_MAX: u64 = 4 * 1024 * 1024;
const NAME_MAX: usize = 32;

#[derive(Clone, Debug)]
pub(crate) struct Store {
    base: PathBuf,
}

#[derive(Debug)]
pub(crate) struct Kept {
    pub(crate) uid: u32,
    pub(crate) home: PathBuf,
    pub(crate) list: List,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Version {
    version: u32,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Owner {
    account: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Saved {
    #[serde(rename = "version")]
    _version: u32,
    #[serde(rename = "account")]
    _account: String,
    uid: u32,
    home: PathBuf,
    closed: bool,
    tasks: Vec<Task>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct SavedBook {
    #[serde(rename = "version")]
    _version: u32,
    #[serde(rename = "account")]
    _account: String,
    tasks: Book,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Written<'a> {
    version: u32,
    account: &'a str,
    uid: u32,
    home: &'a Path,
    closed: bool,
    tasks: Vec<Line<'a>>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct WrittenBook<'a> {
    version: u32,
    account: &'a str,
    tasks: &'a Book,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Line<'a> {
    id: Id,
    enabled: bool,
    kind: Kind,
    command: &'a str,
    schedule: &'a str,
    timezone: &'a str,
    run_seconds: u64,
    memory_mb: Option<u64>,
}

impl<'a> Line<'a> {
    fn of(task: &'a Task) -> Self {
        Self {
            id: task.id,
            enabled: task.enabled,
            kind: task.kind,
            command: task.command.expose(),
            schedule: &task.schedule,
            timezone: &task.timezone,
            run_seconds: task.run_seconds,
            memory_mb: task.memory_mb,
        }
    }
}

impl Store {
    pub(crate) fn at(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    pub(crate) fn names(&self) -> Result<BTreeSet<String>, AgentOpError> {
        self.named(ACCOUNTS, LIST_SUFFIX)
    }

    pub(crate) fn names_of_books(&self) -> Result<BTreeSet<String>, AgentOpError> {
        self.named(STATE, STATE_SUFFIX)
    }

    fn named(&self, folder: &str, suffix: &str) -> Result<BTreeSet<String>, AgentOpError> {
        let Some(folder) = Folder::of(&self.base, folder)? else {
            return Ok(BTreeSet::new());
        };
        let names = folder.names()?;
        let named = |file: String| file.strip_suffix(suffix).map(str::to_owned);
        Ok(names
            .into_iter()
            .filter_map(named)
            .filter(|name| is_name(name))
            .collect())
    }

    pub(crate) fn read(&self, name: &str) -> Result<Option<Kept>, AgentOpError> {
        let read = |bytes: &[u8]| {
            let saved: Saved = versioned(name, bytes)?;
            Ok(Kept {
                uid: saved.uid,
                home: saved.home,
                list: List::of(saved.closed, saved.tasks)?,
            })
        };
        self.found(ACCOUNTS, &file_of(name, LIST_SUFFIX)?, read)
    }

    pub(crate) fn write(&self, name: &str, kept: &Kept) -> Result<(), AgentOpError> {
        let text = serde_json::to_vec(&Written {
            version: VERSION,
            account: name,
            uid: kept.uid,
            home: &kept.home,
            closed: kept.list.is_closed(),
            tasks: kept.list.tasks().iter().map(Line::of).collect(),
        });
        self.kept(ACCOUNTS, &file_of(name, LIST_SUFFIX)?, text)
    }

    pub(crate) fn set_aside(&self, name: &str) -> Result<(), AgentOpError> {
        let (list, aside) = (file_of(name, LIST_SUFFIX)?, file_of(name, BROKEN_SUFFIX)?);
        match Folder::of(&self.base, ACCOUNTS)? {
            Some(folder) => folder.set_aside(&list, &aside),
            None => Ok(()),
        }
    }

    pub(crate) fn remove(&self, name: &str) -> Result<(), AgentOpError> {
        self.without(ACCOUNTS, &file_of(name, LIST_SUFFIX)?)
    }

    pub(crate) fn book(&self, name: &str) -> Result<Book, AgentOpError> {
        let read = |bytes: &[u8]| Ok(versioned::<SavedBook>(name, bytes)?.tasks);
        let book = self.found(STATE, &file_of(name, STATE_SUFFIX)?, read)?;
        Ok(book.unwrap_or_default())
    }

    pub(crate) fn keep(&self, name: &str, book: &Book) -> Result<(), AgentOpError> {
        let file = file_of(name, STATE_SUFFIX)?;
        if book.is_empty() {
            return self.without(STATE, &file);
        }
        let text = serde_json::to_vec(&WrittenBook {
            version: VERSION,
            account: name,
            tasks: book,
        });
        self.kept(STATE, &file, text)
    }

    pub(crate) fn forget_list(&self, name: &str) -> Result<(), AgentOpError> {
        let Some(folder) = Folder::of_any_mode(&self.base, ACCOUNTS)? else {
            return Ok(());
        };
        folder.take_away(&file_of(name, LIST_SUFFIX)?)?;
        folder.take_away(&file_of(name, BROKEN_SUFFIX)?)
    }

    pub(crate) fn forget_book(&self, name: &str) -> Result<(), AgentOpError> {
        match Folder::of_any_mode(&self.base, STATE)? {
            Some(folder) => folder.take_away(&file_of(name, STATE_SUFFIX)?),
            None => Ok(()),
        }
    }

    fn found<T>(
        &self,
        folder: &str,
        file: &str,
        read: impl Fn(&[u8]) -> Result<T, String>,
    ) -> Result<Option<T>, AgentOpError> {
        let Some(folder) = Folder::of(&self.base, folder)? else {
            return Ok(None);
        };
        let Some(bytes) = folder.read(file, FILE_MAX)? else {
            return Ok(None);
        };
        read(&bytes)
            .map(Some)
            .map_err(|why| folder.refused(file, &why))
    }

    fn kept(
        &self,
        folder: &str,
        file: &str,
        text: serde_json::Result<Vec<u8>>,
    ) -> Result<(), AgentOpError> {
        let text = text.map_err(|error| AgentOpError::new(ERROR_IO, without_value(&error)))?;
        Folder::made(&self.base, folder)?.replace(file, &text)
    }

    fn without(&self, folder: &str, file: &str) -> Result<(), AgentOpError> {
        match Folder::of(&self.base, folder)? {
            Some(folder) => folder.take_away(file),
            None => Ok(()),
        }
    }
}

pub(crate) fn is_name(name: &str) -> bool {
    let is_plain = |byte: u8| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
    };
    (1..=NAME_MAX).contains(&name.len())
        && name.bytes().all(is_plain)
        && name.starts_with(|first: char| first.is_ascii_lowercase() || first == '_')
}

fn file_of(name: &str, suffix: &str) -> Result<String, AgentOpError> {
    if is_name(name) {
        Ok(format!("{name}{suffix}"))
    } else {
        Err(AgentOpError::new(
            ERROR_IO,
            "a schedule is kept by the name of an account, and this is none",
        ))
    }
}

fn versioned<T: DeserializeOwned>(name: &str, bytes: &[u8]) -> Result<T, String> {
    let unread = |error: serde_json::Error| without_value(&error);
    let version: Version = serde_json::from_slice(bytes).map_err(unread)?;
    if version.version != VERSION {
        return Err(format!("it has the version {}", version.version));
    }
    let owner: Owner = serde_json::from_slice(bytes).map_err(unread)?;
    if owner.account != name {
        return Err("it was written for another account".to_owned());
    }
    serde_json::from_slice(bytes).map_err(unread)
}
