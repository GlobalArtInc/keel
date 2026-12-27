use keel::sdk::Owned;
use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};
use keel::sdk::serde_json::json;

pub(crate) const OWN: &str = "own";
pub(crate) const OFF: &str = "off";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupSchedule",
    rename_all = "camelCase"
)]
#[sea_orm(table_name = "hosting_backup_schedule")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub account_id: String,
    pub site_id: String,
    pub domain: String,
    pub schedule: String,
    pub keep: i32,
    pub next_at: DateTimeUtc,
    pub mode: String,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    pub keep_local: Option<i32>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    pub keep_remote: Option<i32>,
    #[serde(rename = "storage")]
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    pub storage_id: Option<String>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

impl Model {
    pub(crate) fn is_off(&self) -> bool {
        self.mode == OFF
    }

    pub(crate) fn is_ruled(&self) -> bool {
        self.is_off()
            || self.keep_local.is_some()
            || self.keep_remote.is_some()
            || self.storage_id.is_some()
    }
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Owned for Entity {
    fn account_column() -> Self::Column {
        Column::AccountId
    }
}
