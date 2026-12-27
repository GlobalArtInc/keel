use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[sea_orm(table_name = "kube_workload")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub cluster_id: String,
    pub namespace: String,
    pub kind: String,
    pub name: String,
    pub uid: String,
    pub ready: i32,
    pub wanted: i32,
    pub status: String,
    pub image: String,
    #[sea_orm(column_type = "JsonBinary")]
    pub images: Json,
    pub manager: Option<String>,
    pub manager_name: Option<String>,
    pub image_updater: bool,
    pub system: bool,
    pub changed_at: Option<DateTimeUtc>,
    pub seen_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
