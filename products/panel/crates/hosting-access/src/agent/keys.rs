use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use keel::prelude::*;
use sha2::{Digest, Sha256};

use super::ERROR_IO;
use super::folder::{Folder, broken};
use super::key::Key;

pub(super) const KEYS_MAX: usize = 100;
const KEYS: &str = "keys";
const HEAD: &str = "# keel access 1";
const MARK: &str = "keel:";
const FILE_MAX: u64 = 2 * 1024 * 1024;
const NAME_MAX: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(super) enum Opens {
    Files,
    Shell,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Kept {
    pub(super) uid: u32,
    pub(super) opens: Opens,
    pub(super) is_ending: bool,
    pub(super) keys: BTreeMap<Id, Key>,
}

pub(super) struct Keys {
    base: PathBuf,
}

impl Opens {
    fn word(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Shell => "shell",
        }
    }

    fn options(self) -> &'static str {
        match self {
            Self::Files => "restrict",
            Self::Shell => "restrict,pty",
        }
    }
}

impl Kept {
    pub(super) fn of(
        uid: u32,
        opens: Opens,
        keys: impl IntoIterator<Item = (Id, Secret)>,
    ) -> Result<Self, String> {
        let (mut kept, mut seen) = (BTreeMap::new(), BTreeSet::new());
        for (id, text) in keys {
            let key = Key::read(text.expose());
            let key = key.map_err(|why| format!("the key {id} is refused: {why}"))?;
            if !seen.insert(key.clone()) || kept.insert(id, key).is_some() {
                return Err(format!("the key {id} is there twice"));
            }
        }
        if kept.len() > KEYS_MAX {
            return Err(format!("there are over {KEYS_MAX} keys"));
        }
        Ok(Self {
            uid,
            opens,
            is_ending: false,
            keys: kept,
        })
    }

    pub(super) fn closing(uid: u32, opens: Opens) -> Self {
        Self {
            uid,
            opens,
            is_ending: true,
            keys: BTreeMap::new(),
        }
    }

    pub(super) fn left_by(&self, wanted: &Self) -> Self {
        let is_kept = (self.uid, self.opens) == (wanted.uid, wanted.opens);
        let wanted: BTreeSet<&Key> = wanted.keys.values().collect();
        let mut left = self.clone();
        left.keys.retain(|_, key| is_kept && wanted.contains(&*key));
        left
    }

    pub(super) fn fingerprint(&self) -> Option<String> {
        let settled = Self {
            is_ending: false,
            ..self.clone()
        };
        let digest = Sha256::digest(settled.text());
        let fingerprint = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        (!self.keys.is_empty()).then_some(fingerprint)
    }

    fn text(&self) -> String {
        let state = if self.is_ending { "ending" } else { "kept" };
        let mut text = format!(
            "{HEAD} uid={} opens={} sessions={state}\n",
            self.uid,
            self.opens.word()
        );
        for (id, key) in &self.keys {
            text.push_str(&format!("{} {key} {MARK}{id}\n", self.opens.options()));
        }
        text
    }

    fn read(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let head = lines.next()?.strip_prefix(HEAD)?;
        let mut words = head.split(' ').skip(1);
        let mut word = |name: &str| words.next()?.strip_prefix(name)?.strip_prefix('=');
        let uid = word("uid")?.parse().ok()?;
        let named = word("opens")?;
        let opens = [Opens::Files, Opens::Shell];
        let opens = opens.into_iter().find(|opens| opens.word() == named)?;
        let is_ending = word("sessions")? == "ending";
        let mut keys = BTreeMap::new();
        for line in lines {
            let (_, line) = line.split_once(' ')?;
            let (key, id) = line.rsplit_once(' ')?;
            let id = id.strip_prefix(MARK)?.parse().ok()?;
            keys.insert(id, Key::read(key).ok()?);
        }
        let kept = Self {
            uid,
            opens,
            is_ending,
            keys,
        };
        (kept.text() == text).then_some(kept)
    }
}

impl Keys {
    pub(super) fn at(base: &Path) -> Self {
        Self {
            base: base.to_owned(),
        }
    }

    pub(super) fn names(&self) -> Result<BTreeSet<String>, AgentOpError> {
        let Some(folder) = Folder::of(&self.base, KEYS)? else {
            return Ok(BTreeSet::new());
        };
        let names = folder.names()?.into_iter();
        Ok(names.filter(|name| !name.starts_with('.')).collect())
    }

    pub(super) fn read(&self, name: &str) -> Result<Option<(Kept, u32)>, AgentOpError> {
        is_named(name)?;
        let Some(folder) = Folder::of(&self.base, KEYS)? else {
            return Ok(None);
        };
        let Some((bytes, group)) = folder.read(name, FILE_MAX)? else {
            return Ok(None);
        };
        let kept = std::str::from_utf8(&bytes).ok().and_then(Kept::read);
        match kept {
            Some(kept) => Ok(Some((kept, group))),
            None => Err(broken(
                &folder.path().join(name),
                "somebody has changed it, and the agent does not read it",
            )),
        }
    }

    pub(super) fn write(&self, name: &str, kept: &Kept, group: u32) -> Result<(), AgentOpError> {
        is_named(name)?;
        let folder = Folder::of(&self.base, KEYS)?.ok_or_else(|| {
            broken(
                &self.base.join("var/lib/keel-access/keys"),
                "it is not there, and keel panel setup ssh makes it",
            )
        })?;
        folder.replace(name, kept.text().as_bytes(), group)
    }

    pub(super) fn remove(&self, name: &str) -> Result<(), AgentOpError> {
        is_named(name)?;
        match Folder::of(&self.base, KEYS)? {
            Some(folder) => folder.take_away(name),
            None => Ok(()),
        }
    }
}

pub(super) fn is_name(name: &str) -> bool {
    let is_plain = |byte: u8| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
    };
    (1..=NAME_MAX).contains(&name.len())
        && name.bytes().all(is_plain)
        && name.starts_with(|first: char| first.is_ascii_lowercase() || first == '_')
}

pub(super) fn is_named(name: &str) -> Result<(), AgentOpError> {
    match is_name(name) {
        true => Ok(()),
        false => Err(AgentOpError::new(
            ERROR_IO,
            "keys are kept by the name of an account, and this is none",
        )),
    }
}
