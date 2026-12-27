use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::FromQueryResult;
use keel::sdk::system::Texts;
use keel_system::backup::api::{Copies, CopyState, CopyView, StorageChoice, StorageState, choices};

use crate::away::{ARCHIVE_GONE, Away};
use crate::ops::UNFIT;
use crate::{STATE_ACTIVE, STATE_ERROR, backup, told};

const HERE: &str = "hosting.backup.place.here";
const STORAGE: &str = "hosting.backup.place.storage";
const NOT_MADE: &str = "hosting.backup.reason.failed";
const INCOMPLETE: &str = "hosting.backup.reason.incomplete";
const NOT_SENT: &str = "hosting.backup.reason.unsent";
const NO_FILE: &str = "hosting.backup.reason.missing";
const NOT_YET_SENT: &str = "hosting.backup.reason.waiting";
const STORAGE_DOWN: &str = "hosting.backup.reason.storage_down";
const STORAGE_FULL: &str = "hosting.backup.reason.storage_full";
pub(crate) const WHEN: &str = "%Y-%m-%d %H:%M";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupSending",
    rename_all = "lowercase"
)]
pub(crate) enum Passage {
    Queued,
    Sending,
    Waiting,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Remedy {
    Hurry,
    Queue,
    Tend,
}

#[derive(Clone, Debug, FromQueryResult)]
pub(crate) struct Attempt {
    pub(crate) id: String,
    pub(crate) state: String,
    pub(crate) error: Option<String>,
    pub(crate) local: bool,
    pub(crate) storage_id: Option<String>,
    pub(crate) unsent: Option<String>,
    pub(crate) bytes: Option<i64>,
    pub(crate) left_out: Option<i64>,
    pub(crate) left_out_first: Option<String>,
    pub(crate) created_at: DateTime<Utc>,
}

impl Attempt {
    pub(crate) const COLUMNS: [backup::Column; 10] = [
        backup::Column::Id,
        backup::Column::State,
        backup::Column::Error,
        backup::Column::Local,
        backup::Column::StorageId,
        backup::Column::Unsent,
        backup::Column::Bytes,
        backup::Column::LeftOut,
        backup::Column::LeftOutFirst,
        backup::Column::CreatedAt,
    ];

    pub(crate) fn of(row: &backup::Model) -> Self {
        Self {
            id: row.id.clone(),
            state: row.state.clone(),
            error: row.error.clone(),
            local: row.local,
            storage_id: row.storage_id.clone(),
            unsent: row.unsent.clone(),
            bytes: row.bytes,
            left_out: row.left_out,
            left_out_first: row.left_out_first.clone(),
            created_at: row.created_at,
        }
    }

    pub(crate) fn is_made(&self) -> bool {
        self.state == STATE_ACTIVE
    }
}

pub(crate) struct Kept {
    copies: BTreeMap<String, Vec<CopyView>>,
    storages: BTreeMap<String, StorageChoice>,
}

impl Kept {
    pub(crate) async fn of(
        db: &Db,
        copies: &dyn Copies,
        source: &str,
        ids: &[String],
    ) -> Result<Self> {
        if ids.is_empty() {
            return Ok(Self::among(Vec::new(), Vec::new()));
        }
        let copies = copies.of(db, source, ids).await?;
        Ok(Self::among(copies, choices(db).await?))
    }

    pub(crate) fn among(copies: Vec<CopyView>, storages: Vec<StorageChoice>) -> Self {
        let mut kept: BTreeMap<String, Vec<CopyView>> = BTreeMap::new();
        for copy in copies {
            if Away::of(copy.state).is_some() {
                kept.entry(copy.source_id.clone()).or_default().push(copy);
            }
        }
        Self {
            copies: kept,
            storages: storages
                .into_iter()
                .map(|storage| (storage.id.clone(), storage))
                .collect(),
        }
    }

    pub(crate) fn seat<'a>(&'a self, attempt: &'a Attempt) -> Seat<'a> {
        Seat {
            attempt,
            copies: self
                .copies
                .get(&attempt.id)
                .map(Vec::as_slice)
                .unwrap_or_default(),
            storages: &self.storages,
            is_meant_for_a_storage: true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Seat<'a> {
    pub(crate) attempt: &'a Attempt,
    copies: &'a [CopyView],
    storages: &'a BTreeMap<String, StorageChoice>,
    is_meant_for_a_storage: bool,
}

struct Trouble<'a> {
    general: (&'a str, Value),
    told: Option<(&'a str, Value)>,
}

impl<'a> Seat<'a> {
    pub(crate) fn stored(self) -> impl Iterator<Item = &'a CopyView> {
        self.copies
            .iter()
            .filter(|copy| copy.state == CopyState::Stored)
    }

    pub(crate) fn is_stored(self) -> bool {
        self.stored().next().is_some()
    }

    pub(crate) fn is_ready(self) -> bool {
        self.attempt.is_made() && (self.attempt.local || self.is_stored())
    }

    pub(crate) fn is_available(self) -> bool {
        self.is_ready() && (self.is_stored() || !self.is_archive_gone())
    }

    pub(crate) fn is_incomplete(self) -> bool {
        self.attempt.is_made() && backup::has_left_out(self.attempt.left_out)
    }

    pub(crate) fn when_meant(self, is_meant_for_a_storage: bool) -> Self {
        Self {
            is_meant_for_a_storage,
            ..self
        }
    }

    pub(crate) fn is_only_here(self) -> bool {
        let is_held_up = matches!(self.passage(), Some(Passage::Waiting | Passage::Failed));
        is_held_up && !self.is_archive_gone()
    }

    pub(crate) fn is_archive_gone(self) -> bool {
        self.fault().is_some_and(|(key, _)| key == ARCHIVE_GONE)
    }

    pub(crate) fn passage(self) -> Option<Passage> {
        self.progress().filter(|passage| {
            self.is_meant_for_a_storage || matches!(passage, Passage::Queued | Passage::Sending)
        })
    }

    fn progress(self) -> Option<Passage> {
        if !self.is_whole_here() {
            return None;
        }
        let Some(copy) = self.furthest() else {
            return match (&self.attempt.unsent, &self.attempt.storage_id) {
                (Some(_), _) => Some(Passage::Failed),
                (None, Some(storage)) => self.in_line(storage),
                (None, None) => None,
            };
        };
        match copy.state {
            CopyState::Stored | CopyState::Deleting => None,
            CopyState::Sending => Some(Passage::Sending),
            CopyState::Error => Some(Passage::Failed),
            CopyState::Queued if copy.error.is_some() => Some(Passage::Waiting),
            CopyState::Queued => self.in_line(&copy.storage_id),
        }
    }

    pub(crate) fn remedy(self) -> Option<Remedy> {
        if !self.is_whole_here() {
            return None;
        }
        let Some(copy) = self.furthest() else {
            return Some(Remedy::Tend);
        };
        match copy.state {
            CopyState::Stored | CopyState::Deleting => None,
            CopyState::Queued | CopyState::Sending => Some(Remedy::Hurry),
            CopyState::Error => Some(Remedy::Queue),
        }
    }

    fn is_whole_here(self) -> bool {
        self.attempt.is_made() && self.attempt.local
    }

    fn in_line(self, storage: &str) -> Option<Passage> {
        Some(match self.storages.get(storage)?.state {
            StorageState::Works => Passage::Queued,
            StorageState::Down | StorageState::Full => Passage::Waiting,
        })
    }

    fn furthest(self) -> Option<&'a CopyView> {
        self.copies
            .iter()
            .max_by_key(|copy| (Away::of(copy.state), copy.error.is_none()))
    }

    fn trouble(self) -> Option<Trouble<'a>> {
        if self.attempt.state == STATE_ERROR {
            let error = self.attempt.error.as_deref();
            let for_everyone = error.filter(|error| UNFIT.contains(error));
            return Some(Trouble {
                general: (for_everyone.unwrap_or(NOT_MADE), Value::Null),
                told: error.map(told::read),
            });
        }
        match self.passage() {
            None => self.shortage(),
            Some(Passage::Queued | Passage::Sending) => None,
            Some(Passage::Waiting) => Some(Trouble {
                general: (NOT_YET_SENT, Value::Null),
                told: self.fault().or_else(|| self.obstacle()),
            }),
            Some(Passage::Failed) => {
                let general = if self.is_archive_gone() {
                    NO_FILE
                } else {
                    NOT_SENT
                };
                Some(Trouble {
                    general: (general, Value::Null),
                    told: self.fault(),
                })
            }
        }
    }

    fn shortage(self) -> Option<Trouble<'a>> {
        let Attempt {
            left_out,
            left_out_first,
            ..
        } = self.attempt;
        self.is_incomplete().then(|| Trouble {
            general: (
                INCOMPLETE,
                json!({ "count": left_out, "first": left_out_first }),
            ),
            told: None,
        })
    }

    fn fault(self) -> Option<(&'a str, Value)> {
        match self.furthest() {
            Some(copy) => copy
                .error
                .as_ref()
                .map(|fault| (fault.key.as_str(), fault.params.clone())),
            None => {
                let unsent = self.attempt.unsent.as_deref();
                unsent.map(told::read)
            }
        }
    }

    fn obstacle(self) -> Option<(&'a str, Value)> {
        let storage = match self.furthest() {
            Some(copy) => &copy.storage_id,
            None => self.attempt.storage_id.as_ref()?,
        };
        let storage = self.storages.get(storage)?;
        let key = match storage.state {
            StorageState::Works => return None,
            StorageState::Down => STORAGE_DOWN,
            StorageState::Full => STORAGE_FULL,
        };
        Some((key, json!({ "storage": storage.name })))
    }
}

pub(crate) struct Voice {
    texts: Arc<dyn Texts>,
    lang: String,
    storages: Option<BTreeMap<String, String>>,
}

impl Voice {
    pub(crate) async fn of<P>(call: &Call<P>) -> Result<Self> {
        let storages = if call.principal().level >= Level::Admin {
            let standing = choices(call.db()).await?;
            Some(standing.into_iter().map(|one| (one.id, one.name)).collect())
        } else {
            None
        };
        Ok(Self {
            texts: call.require::<dyn Texts>()?,
            lang: call.principal().lang.clone(),
            storages,
        })
    }

    pub(crate) fn is_of_an_administrator(&self) -> bool {
        self.storages.is_some()
    }

    pub(crate) fn say(&self, key: &str, params: Value) -> String {
        self.texts
            .text(&self.lang, key, &params)
            .unwrap_or_else(|| key.to_owned())
    }

    pub(crate) fn name_of(&self, storage: &str) -> Option<&str> {
        self.storages.as_ref()?.get(storage).map(String::as_str)
    }

    pub(crate) fn places(&self, seat: Seat<'_>) -> Vec<String> {
        if !seat.attempt.is_made() {
            return Vec::new();
        }
        let here = seat.attempt.local.then(|| self.say(HERE, Value::Null));
        let away = seat.stored().map(|copy| {
            self.name_of(&copy.storage_id)
                .map_or_else(|| self.say(STORAGE, Value::Null), str::to_owned)
        });
        let mut places: Vec<String> = here.into_iter().chain(away).collect();
        places.dedup();
        places
    }

    pub(crate) fn reason(&self, seat: Seat<'_>) -> Option<String> {
        let trouble = seat.trouble()?;
        let told = trouble.told.filter(|_| self.is_of_an_administrator());
        let (key, params) = told.unwrap_or(trouble.general);
        Some(self.say(key, params))
    }
}
