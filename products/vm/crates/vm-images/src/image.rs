use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};

pub(crate) const ACTIVE: &str = "active";
pub(crate) const DELETING: &str = "deleting";
pub(crate) const QCOW2: &str = "qcow2";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmImage",
    rename_all = "camelCase"
)]
#[sea_orm(table_name = "vm_image")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub name: String,
    pub family: String,
    pub version: Option<String>,
    pub arch: String,
    pub catalog: Option<String>,
    pub url: String,
    pub digest: Option<String>,
    pub format: String,
    pub min_disk_mib: i64,
    pub login: String,
    pub firmware: String,
    pub audience: String,
    pub state: String,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
