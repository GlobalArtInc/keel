use keel::prelude::Id;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::FromJsonQueryResult;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};
use keel::sdk::serde_json;

use crate::api::CopyState;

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
    #[serde(flatten)]
    pub attempt: Option<Attempt>,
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
    }

    pub(crate) fn rests(&self) -> bool {
        !self.is_going() && !self.is(CopyState::Dropping) && self.numbers.attempt.is_none()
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
}
