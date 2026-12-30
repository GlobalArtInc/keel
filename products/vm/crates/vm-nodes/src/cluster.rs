use keel::prelude::*;
use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};

use crate::api::Clusters;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmCluster",
    rename_all = "camelCase"
)]
#[sea_orm(table_name = "vm_node_cluster")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub name: String,
    pub cpu_level: String,
    pub reserve_memory_mib: i64,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

pub(crate) struct StoredClusters;

#[async_trait]
impl Clusters for StoredClusters {
    async fn exists(&self, db: &Db, id: &Id) -> Result<bool> {
        Ok(Entity::find_by_id(id.to_string()).one(db).await?.is_some())
    }
}
