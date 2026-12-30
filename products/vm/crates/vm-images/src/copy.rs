use keel::prelude::Id;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::FromJsonQueryResult;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};
use keel::sdk::serde_json;

use crate::api::CopyState;

pub(crate) const ANEW: &str = "numbers - 'failures' - 'reason'";
const FAILURES: u32 = 10;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "vm_image_copy")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub image_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub node_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub storage_id: String,
    pub digest: Option<String>,
    pub state: String,
    #[sea_orm(column_type = "JsonBinary")]
    pub numbers: Numbers,
    pub error: Option<String>,
    pub error_detail: Option<String>,
    pub task_id: Option<String>,
    pub seen_at: Option<DateTimeUtc>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, FromJsonQueryResult)]
#[serde(crate = "keel::sdk::serde", default)]
pub struct Numbers {
    pub target: Option<String>,
    pub attempts: u32,
    pub drop: Option<Id>,
    pub old: Option<Old>,
    pub mismatched: bool,
    pub void: bool,
    pub failures: u32,
    pub reason: Option<Reason>,
    #[serde(flatten)]
    pub attempt: Option<Attempt>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub struct Old {
    pub digest: String,
    pub drop: Id,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub struct Reason {
    pub error: String,
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub struct Attempt {
    pub work: Id,
    pub digest: Id,
    pub inspect: Id,
    pub convert: Id,
    pub publish: Id,
    pub cancel: Id,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Attempt {
    pub(crate) fn new() -> Self {
        let [work, digest, inspect, convert, publish, cancel] = [(); 6].map(|()| Id::generate());
        Self {
            work,
            digest,
            inspect,
            convert,
            publish,
            cancel,
        }
    }
}

impl Model {
    pub(crate) fn is(&self, state: CopyState) -> bool {
        self.state == state.as_str()
    }

    pub(crate) fn is_going(&self) -> bool {
        [
            CopyState::Waiting,
            CopyState::Fetching,
            CopyState::Checking,
            CopyState::Converting,
        ]
        .into_iter()
        .any(|state| self.is(state))
            || self.is_refreshed()
    }

    pub(crate) fn is_refreshed(&self) -> bool {
        self.is(CopyState::Ready) && self.numbers.target.is_some()
    }

    pub(crate) fn has_failed(&self) -> bool {
        self.is(CopyState::Failed) || self.is(CopyState::Ready) && self.error.is_some()
    }

    pub(crate) fn is_exhausted(&self) -> bool {
        self.numbers.failures >= FAILURES
    }

    pub(crate) fn is_stuck(&self) -> bool {
        let is_left_with_the_old_file = self.is(CopyState::Ready)
            && self.numbers.old.is_some()
            && self.numbers.attempt.is_none();
        self.is_exhausted() && (self.is(CopyState::Dropping) || is_left_with_the_old_file)
    }

    pub(crate) fn rests(&self) -> bool {
        let is_done = !self.is(CopyState::Dropping)
            && self.numbers.attempt.is_none()
            && self.numbers.old.is_none();
        !self.is_going() && (is_done || self.is_exhausted())
    }

    pub(crate) fn failed_with(&self, error: &str) -> bool {
        self.is(CopyState::Failed) && self.error.as_deref() == Some(error)
    }

    pub(crate) fn work(&self) -> Option<Id> {
        self.numbers.attempt.map(|attempt| attempt.work)
    }

    pub(crate) fn sum(&self) -> Option<&str> {
        self.digest.as_deref().or(self.numbers.target.as_deref())
    }

    pub(crate) fn uses(&self, sum: &str) -> bool {
        [&self.digest, &self.numbers.target]
            .into_iter()
            .any(|used| used.as_deref() == Some(sum))
    }

    pub(crate) fn drops(&self, sum: &str) -> bool {
        self.is(CopyState::Dropping) && self.uses(sum)
            || self
                .numbers
                .old
                .as_ref()
                .is_some_and(|old| old.digest == sum)
    }

    pub(crate) fn tried_again(self, target: Option<String>) -> Self {
        let is_there = self.is(CopyState::Ready);
        let is_fresh = self.digest == target;
        let fresh = Self {
            error: None,
            error_detail: None,
            task_id: None,
            numbers: Numbers {
                failures: 0,
                reason: None,
                ..self.numbers
            },
            ..self
        };
        if fresh.is(CopyState::Dropping) {
            return fresh;
        }
        let state = if is_there {
            CopyState::Ready
        } else {
            CopyState::Waiting
        };
        Self {
            state: state.as_str().to_owned(),
            numbers: Numbers {
                target: target.filter(|_| is_there && !is_fresh),
                void: fresh.numbers.attempt.is_some(),
                ..fresh.numbers
            },
            ..fresh
        }
    }
}
