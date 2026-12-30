use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};

use crate::api::Shown;
use crate::viewer;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmNetwork",
    rename_all = "camelCase"
)]
#[sea_orm(table_name = "vm_network")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub cluster_id: String,
    pub name: String,
    pub bridge: String,
    pub vlan: Option<i32>,
    pub audience: String,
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
        viewer::Column::NetworkId
    }

    fn viewer_column() -> viewer::Column {
        viewer::Column::AccountId
    }
}
