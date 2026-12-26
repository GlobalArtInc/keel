use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "kube_release")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub cluster_id: String,
    pub namespace: String,
    pub name: String,
    pub chart: String,
    pub chart_version: String,
    pub app_version: Option<String>,
    pub revision: i32,
    pub status: String,
    pub managed_by: Option<String>,
    pub changed_at: Option<DateTimeUtc>,
    pub seen_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
