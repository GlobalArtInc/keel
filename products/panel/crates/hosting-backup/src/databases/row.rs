use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};

pub(crate) const RUNNING: &str = "running";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupDatabase",
    rename_all = "camelCase"
)]
#[sea_orm(table_name = "hosting_backup_database")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub server_id: String,
    pub server_name: String,
    pub database: String,
    pub database_id: Option<String>,
    pub account_id: Option<String>,
    pub owner: Option<String>,
    pub major: Option<i32>,
    #[serde(skip)]
    pub file: String,
    pub bytes: Option<i64>,
    #[serde(skip)]
    pub digest: Option<String>,
    pub state: String,
    #[serde(skip)]
    pub error: Option<String>,
    pub scheduled: bool,
    pub local: bool,
    pub storage_id: Option<String>,
    #[serde(skip)]
    pub keep_remote: Option<i32>,
    #[serde(skip)]
    pub unsent: Option<String>,
    pub created_at: DateTimeUtc,
    pub finished_at: Option<DateTimeUtc>,
    #[sea_orm(column_type = "JsonBinary")]
    #[serde(skip)]
    pub shape: Option<Json>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
