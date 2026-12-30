use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::serde_json;

use super::digest::Digest;
use super::{ImageFormat, JobKind, WorkEnd};
use crate::errors::IO;
use crate::files::{Content, Folder, file};
use crate::policy::NodePolicy;

const WORKS: &str = "works";
const VERSION: u32 = 1;

pub(super) struct Records(Folder);

pub(super) enum Found {
    Absent,
    Kept(Record),
    Damaged(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(super) struct Record {
    version: u32,
    pub(super) id: Id,
    pub(super) order: Option<Order>,
    pub(super) end: Option<WorkEnd>,
    pub(super) at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(super) struct Order {
    pub(super) storage: String,
    pub(super) digest: Digest,
    pub(super) format: ImageFormat,
    pub(super) step: JobKind,
    pub(super) boot: String,
    pub(super) most_bytes: u64,
}

impl Record {
    pub(super) fn new(id: Id, order: Option<Order>, end: Option<WorkEnd>) -> Self {
        Self {
            version: VERSION,
            id,
            order,
            end,
            at: Utc::now(),
        }
    }
}

impl Records {
    pub(super) fn of(policy: &NodePolicy) -> Self {
        Self(Folder::of(policy, WORKS))
    }

    pub(super) fn ids(&self) -> Result<Vec<Id>, AgentOpError> {
        self.0.ids()
    }

    pub(super) fn read(&self, id: Id) -> Result<Found, AgentOpError> {
        Ok(match self.0.read(&file(id))? {
            Content::Absent => Found::Absent,
            Content::Whole(bytes) => match serde_json::from_slice::<Record>(&bytes) {
                Ok(record) if record.version == VERSION && record.id == id => Found::Kept(record),
                Ok(_) => Found::Damaged("it is of another version or another work".to_owned()),
                Err(error) => Found::Damaged(error.to_string()),
            },
            Content::Damaged(reason) => Found::Damaged(reason),
        })
    }

    pub(super) fn known(&self, id: Id) -> Result<Option<Record>, AgentOpError> {
        match self.read(id)? {
            Found::Absent => Ok(None),
            Found::Kept(record) => Ok(Some(record)),
            Found::Damaged(reason) => Err(AgentOpError::new(
                IO,
                format!(
                    "the record of the work {id} cannot be read, and cancelling the work removes it: {reason}"
                ),
            )),
        }
    }

    pub(super) fn write(&self, record: &Record) -> Result<(), AgentOpError> {
        let bytes =
            serde_json::to_vec(record).map_err(|error| AgentOpError::new(IO, error.to_string()))?;
        self.0.write(&file(record.id), &bytes)
    }

    pub(super) fn remove(&self, id: Id) -> Result<(), AgentOpError> {
        self.0.remove(&file(id))
    }
}
