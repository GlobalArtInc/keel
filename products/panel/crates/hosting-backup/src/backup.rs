use keel::sdk::Owned;
use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::FromJsonQueryResult;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};
use keel::sdk::serde_json::{self, json};

#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, FromJsonQueryResult,
)]
#[serde(crate = "keel::sdk::serde", transparent)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Names(pub(crate) Vec<String>);

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackup",
    rename_all = "camelCase"
)]
#[sea_orm(table_name = "hosting_backup")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub account_id: String,
    pub site_id: String,
    pub domain: String,
    #[serde(skip)]
    pub file: String,
    pub bytes: Option<i64>,
    #[sea_orm(column_type = "JsonBinary")]
    pub databases: Names,
    #[sea_orm(column_type = "JsonBinary")]
    pub postgres: Names,
    #[sea_orm(column_type = "JsonBinary")]
    pub mailboxes: Names,
    pub scheduled: bool,
    pub state: String,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    pub error: Option<String>,
    pub local: bool,
    #[serde(skip)]
    pub digest: Option<String>,
    #[serde(skip)]
    pub tag: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    pub storage_id: Option<String>,
    #[serde(skip)]
    pub keep_remote: Option<i32>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    pub unsent: Option<String>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Owned for Entity {
    fn account_column() -> Self::Column {
        Column::AccountId
    }
}
