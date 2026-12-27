use keel_sdk::sea_orm;
use keel_sdk::sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "backup_storage")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub name: String,
    pub endpoint: String,
    pub bucket: String,
    pub prefix: String,
    pub region: String,
    pub style: Option<String>,
    pub storage_class: Option<String>,
    pub access_key: String,
    pub secret_sealed: String,
    pub limit_bytes: Option<i64>,
    pub state: String,
    pub error: Option<String>,
    pub encrypt: bool,
    pub key_id: Option<String>,
    pub checked_at: DateTimeUtc,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
