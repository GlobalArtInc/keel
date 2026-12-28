use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;

use super::{DONE, PARTIAL};
use crate::backup::Names;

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
        [DONE, PARTIAL].contains(&self.state.as_str())
            && !(self.databases.0.is_empty() && self.postgres.0.is_empty())
    }
}

impl ActiveModelBehavior for ActiveModel {}
