use keel::sdk::sea_orm;
use keel::sdk::sea_orm::FromJsonQueryResult;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};
use keel::sdk::serde_json;

use super::plan::Share;
use super::{FAILED, PARTIAL, joined};
use crate::backup::{self, Names};
use crate::run::Restored;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, FromJsonQueryResult)]
#[serde(crate = "keel::sdk::serde", default)]
pub(crate) struct Missing {
    pub(super) databases: Vec<String>,
    pub(super) postgres: Vec<String>,
    pub(super) mailboxes: Vec<String>,
    pub(super) files: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, FromJsonQueryResult)]
#[serde(crate = "keel::sdk::serde", default)]
pub(crate) struct Late {
    pub(super) databases: Vec<String>,
    pub(super) postgres: Vec<String>,
}

impl Late {
    pub(super) fn after(&self, restored: &Restored, holders: &[Model]) -> Self {
        let missing = || holders.iter().filter_map(|holder| holder.missing.as_ref());
        let late = |before: &[String], back: &[String], is_missing: &dyn Fn(&String) -> bool| {
            let mut names = left(before, back);
            names.extend(back.iter().filter(|name| is_missing(name)).cloned());
            names
        };
        Self {
            databases: late(&self.databases, &restored.databases, &|name| {
                missing().any(|lacks| lacks.databases.contains(name))
            }),
            postgres: late(&self.postgres, &restored.postgres, &|name| {
                missing().any(|lacks| lacks.postgres.contains(name))
            }),
        }
    }
}

pub(super) fn left(wanted: &[String], found: &[String]) -> Vec<String> {
    let names = wanted.iter().filter(|name| !found.contains(name));
    names.cloned().collect()
}

impl Missing {
    pub(super) fn of(from: &backup::Model, restored: &Restored, share: Option<&Share>) -> Self {
        let (databases, postgres) = match share {
            Some(share) => (&share.databases, &share.postgres),
            None => (&from.databases.0, &from.postgres.0),
        };
        let mut missing = Self {
            databases: left(databases, &restored.databases),
            postgres: left(postgres, &restored.postgres),
            mailboxes: left(&from.mailboxes.0, &restored.mailboxes),
            files: from.left_out.unwrap_or_default().max(0),
        };
        if let Some(share) = share {
            missing.postgres.extend(share.without.iter().cloned());
            for name in &share.held {
                if from.databases.0.contains(name) {
                    missing.databases.push(name.clone());
                } else {
                    missing.postgres.push(name.clone());
                }
            }
        }
        missing
    }

    pub(super) fn with(self, now: Self) -> Self {
        self.after(&Restored::nothing(), now)
    }

    pub(super) fn after(self, restored: &Restored, now: Self) -> Self {
        let kept = |now: Vec<String>, before: &[String], back: &[String]| {
            joined(Names(now), &left(before, back)).0
        };
        Self {
            databases: kept(now.databases, &self.databases, &restored.databases),
            postgres: kept(now.postgres, &self.postgres, &restored.postgres),
            mailboxes: kept(now.mailboxes, &self.mailboxes, &restored.mailboxes),
            files: self.files.max(now.files),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.databases.is_empty()
            && self.postgres.is_empty()
            && self.mailboxes.is_empty()
            && self.files == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "hosting_backup_rebuild")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub account_id: String,
    pub user_id: String,
    pub site_id: Option<String>,
    pub name: String,
    pub state: String,
    pub lost: bool,
    pub step: Option<String>,
    pub backup_id: Option<String>,
    #[sea_orm(column_type = "JsonBinary")]
    pub databases: Names,
    #[sea_orm(column_type = "JsonBinary")]
    pub postgres: Names,
    #[sea_orm(column_type = "JsonBinary")]
    pub missing: Option<Missing>,
    pub returned_at: Option<DateTimeUtc>,
    pub live: bool,
    pub broken: bool,
    #[sea_orm(column_type = "JsonBinary")]
    pub late: Late,
    pub error: Option<String>,
    #[sea_orm(column_type = "JsonBinary")]
    pub error_params: Option<Json>,
    pub task_id: Option<String>,
    pub started_at: Option<DateTimeUtc>,
    pub finished_at: Option<DateTimeUtc>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl Model {
    pub(super) fn has_databases_back(&self) -> bool {
        !(self.databases.0.is_empty() && self.postgres.0.is_empty())
    }

    pub(super) fn is_in_part(&self) -> bool {
        self.live && [PARTIAL, FAILED].contains(&self.state.as_str())
    }

    pub(super) fn proven(&self) -> Late {
        Late {
            databases: left(&self.databases.0, &self.late.databases),
            postgres: left(&self.postgres.0, &self.late.postgres),
        }
    }
}

impl ActiveModelBehavior for ActiveModel {}
