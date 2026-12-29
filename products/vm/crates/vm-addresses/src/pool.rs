use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::FromJsonQueryResult;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};
use keel::sdk::serde_json;
use keel_vm_networks::api::Shown;

use crate::viewer;

#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, FromJsonQueryResult,
)]
#[serde(crate = "keel::sdk::serde", transparent)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Lines(pub(crate) Vec<String>);

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmAddressPool",
    rename_all = "camelCase"
)]
#[sea_orm(table_name = "vm_address_pool")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub network_id: String,
    pub subnet: String,
    pub gateway: Option<String>,
    #[sea_orm(column_type = "JsonBinary")]
    pub kept_out: Lines,
    #[sea_orm(column_type = "JsonBinary")]
    pub resolvers: Lines,
    pub audience: String,
    pub rest_hours: i32,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Shown for Entity {
    type Viewer = viewer::Entity;

    fn id_column() -> Self::Column {
        Column::Id
    }

    fn audience_column() -> Self::Column {
        Column::Audience
    }

    fn object_column() -> viewer::Column {
        viewer::Column::PoolId
    }

    fn viewer_column() -> viewer::Column {
        viewer::Column::AccountId
    }
}
