use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use keel_guard_rules::rules::Version;
use keel_guard_rules::table::{VersionId, confirmed};
use serde::{Deserialize, Serialize};

use crate::dir::{Dir, Gate, hold};

pub const ROOT: &str = "/var/lib/keel-guard";

const LOCK: &str = "lock";
const VERSIONS: &str = "versions";
const CURRENT: &str = "current";
const NEXT: &str = "next";
const ASKED: &str = "asked";
const RULES: &str = "rules.json";
const READY: &str = "rules.nft";
const BOOT: &str = "boot";
const FORMAT: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub(crate) enum StoreError {
    #[error("{}: {source}", path.display())]
    Disk { path: PathBuf, source: io::Error },
    #[error("{}: {reason}", path.display())]
    Broken { path: PathBuf, reason: String },
    #[error("another change of the firewall is under way")]
    Busy,
}

impl StoreError {
    pub(crate) fn disk(path: &Path, source: impl Into<io::Error>) -> Self {
        Self::Disk {
            path: path.to_owned(),
            source: source.into(),
        }
    }

    pub(crate) fn broken(path: &Path, reason: impl Into<String>) -> Self {
        Self::Broken {
            path: path.to_owned(),
            reason: reason.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    Expired,
    Rebooted,
    Reverted,
}

impl Why {
    const EVERY: [Self; 3] = [Self::Expired, Self::Rebooted, Self::Reverted];

    fn link(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::Rebooted => "rebooted",
            Self::Reverted => "reverted",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Links {
    pub(crate) current: Option<VersionId>,
    pub(crate) next: Option<VersionId>,
    pub(crate) rolled_back: Option<(Why, VersionId)>,
}

#[derive(Serialize)]
struct Written<'a> {
    format: u32,
    id: &'a VersionId,
    version: &'a Version,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    format: u32,
    id: VersionId,
    version: Version,
}

#[derive(Debug)]
pub(crate) struct Store {
    root: Dir,
    versions: Dir,
    _lock: File,
}

impl Store {
    pub(crate) fn make(root: &Path, owner: u32, patience: Duration) -> Result<Self, StoreError> {
        Self::locked(Dir::ensure(root, owner)?, patience)
    }

    pub(crate) fn find(
        root: &Path,
        owner: u32,
        patience: Duration,
    ) -> Result<Option<Self>, StoreError> {
        match Dir::open(root, owner)? {
            Some(root) => Self::locked(root, patience).map(Some),
            None => Ok(None),
        }
    }

    fn locked(root: Dir, patience: Duration) -> Result<Self, StoreError> {
        let lock = root.lock_file(LOCK)?;
        hold(&lock, &root.path_of(LOCK), patience)?;
        if !root.still_holds(LOCK, &lock)? {
            return Err(StoreError::Busy);
        }
        let versions = match root.child(VERSIONS)? {
            Some(versions) => versions,
            None => root.make(VERSIONS)?,
        };
        Ok(Self {
            root,
            versions,
            _lock: lock,
        })
    }

    pub(crate) fn links(&self) -> Result<Links, StoreError> {
        let mut rolled_back = None;
        for why in Why::EVERY {
            if let Some(id) = self.linked(why.link())? {
                rolled_back = Some((why, id));
            }
        }
        Ok(Links {
            current: self.linked(CURRENT)?,
            next: self.linked(NEXT)?,
            rolled_back,
        })
    }

    fn linked(&self, name: &str) -> Result<Option<VersionId>, StoreError> {
        let Some(target) = self.root.target_of(name)? else {
            return Ok(None);
        };
        target
            .strip_prefix(VERSIONS)
            .and_then(|target| target.strip_prefix('/'))
            .and_then(|id| VersionId::new(id).ok())
            .map(Some)
            .ok_or_else(|| {
                StoreError::broken(&self.root.path_of(name), "it does not lead to a version")
            })
    }

    fn place(&self, id: &VersionId) -> Result<Dir, StoreError> {
        self.versions.child(id.as_str())?.ok_or_else(|| {
            StoreError::broken(&self.versions.path_of(id.as_str()), "it does not exist")
        })
    }

    pub(crate) fn has(&self, id: &VersionId) -> Result<bool, StoreError> {
        Ok(self.versions.child(id.as_str())?.is_some())
    }

    pub(crate) fn version(&self, id: &VersionId) -> Result<Version, StoreError> {
        let place = self.place(id)?;
        let path = place.path_of(RULES);
        let saved: Saved = serde_json::from_str(&place.read(RULES)?)
            .map_err(|error| StoreError::broken(&path, error.to_string()))?;
        if saved.format != FORMAT || saved.id != *id {
            return Err(StoreError::broken(
                &path,
                "it was written for another place",
            ));
        }
        Ok(saved.version)
    }

    pub(crate) fn ready(&self, id: &VersionId) -> Result<String, StoreError> {
        self.place(id)?.read(READY)
    }

    pub(crate) fn restore_ready(&self, id: &VersionId, text: &str) -> Result<(), StoreError> {
        self.place(id)?.replace(READY, text)
    }

    pub(crate) fn boot(&self, id: &VersionId) -> Result<String, StoreError> {
        self.place(id)?.read(BOOT)
    }

    pub(crate) fn write(
        &self,
        id: &VersionId,
        version: &Version,
        boot: &str,
    ) -> Result<(), StoreError> {
        let written = Written {
            format: FORMAT,
            id,
            version,
        };
        let rules = serde_json::to_string(&written).map_err(|error| {
            StoreError::disk(&self.versions.path_of(id.as_str()), io::Error::from(error))
        })?;
        self.versions.remove(id.as_str())?;
        let place = self.versions.make(id.as_str())?;
        place.write(RULES, &rules)?;
        place.write(READY, &confirmed(id, version))?;
        place.write(BOOT, boot)?;
        place.sync()?;
        self.versions.sync()
    }

    pub(crate) fn gate(&self, patience: Duration) -> Result<Gate<'_>, StoreError> {
        self.root.gate(patience)
    }

    pub(crate) fn ask(&self, id: &VersionId) -> Result<(), StoreError> {
        self.root.link(&target(id), ASKED)
    }

    pub(crate) fn propose(&self, id: &VersionId) -> Result<(), StoreError> {
        self.move_asked(id, NEXT)
    }

    pub(crate) fn adopt(&self, id: &VersionId) -> Result<(), StoreError> {
        self.move_asked(id, CURRENT)
    }

    fn move_asked(&self, id: &VersionId, to: &str) -> Result<(), StoreError> {
        if self.linked(ASKED)?.as_ref() != Some(id) {
            return Err(StoreError::Busy);
        }
        self.root.rename(ASKED, to)
    }

    pub(crate) fn return_to(&self, id: &VersionId) -> Result<(), StoreError> {
        self.root.relink(&target(id), CURRENT)
    }

    pub(crate) fn promote(&self) -> Result<(), StoreError> {
        self.root.rename(NEXT, CURRENT)
    }

    pub(crate) fn set_aside(&self, why: Why) -> Result<(), StoreError> {
        self.forget_rolled_back()?;
        self.root.rename(NEXT, why.link())
    }

    pub(crate) fn dismiss(&self, why: Why) -> Result<(), StoreError> {
        match why {
            Why::Expired | Why::Rebooted => self.root.rename(why.link(), Why::Reverted.link()),
            Why::Reverted => Ok(()),
        }
    }

    pub(crate) fn drop_next(&self) -> Result<(), StoreError> {
        self.root.unlink(NEXT)?;
        self.root.sync()
    }

    pub(crate) fn forget_rolled_back(&self) -> Result<(), StoreError> {
        for why in Why::EVERY {
            if self.root.unlink(why.link())? {
                self.root.sync()?;
            }
        }
        Ok(())
    }

    pub(crate) fn drop_every_link(&self) -> Result<(), StoreError> {
        drop_links(&self.root)
    }

    pub(crate) fn sweep(&self) -> Result<(), StoreError> {
        let links = self.links()?;
        let rolled_back = links.rolled_back.map(|(_, id)| id);
        let kept = [links.current, links.next, rolled_back];
        for name in self.versions.names()? {
            let is_kept = kept.iter().flatten().any(|id| id.as_str() == name);
            if !is_kept {
                self.versions.remove(&name)?;
            }
        }
        Ok(())
    }
}

pub(crate) fn drop_links(root: &Dir) -> Result<(), StoreError> {
    let words = Why::EVERY.map(Why::link);
    let unlinked = [ASKED, NEXT, CURRENT].into_iter().chain(words);
    let failed = unlinked.filter_map(|name| root.unlink(name).err());
    let failed = failed.collect::<Vec<_>>().into_iter().next();
    let synced = root.sync();
    failed.map_or(synced, Err)
}

fn target(id: &VersionId) -> String {
    format!("{VERSIONS}/{}", id.as_str())
}
