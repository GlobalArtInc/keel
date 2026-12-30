use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "vm_node_storage_state")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub storage_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub node_id: String,
    pub total_mib: i64,
    pub free_mib: i64,
    pub clones: bool,
    pub prepared: bool,
    pub low: bool,
    pub filled: bool,
    pub seen_at: DateTimeUtc,
    pub tried_boot: Option<String>,
    pub error: Option<String>,
    pub error_detail: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
