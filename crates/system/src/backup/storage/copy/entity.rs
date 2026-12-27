use keel_sdk::sea_orm;
use keel_sdk::sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "backup_copy")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub storage_id: String,
    pub key_id: Option<String>,
    pub kind: String,
    pub source: String,
    pub source_id: String,
    pub account_id: Option<String>,
    pub label: String,
    pub path: String,
    pub digest: String,
    pub size: i64,
    pub object: String,
    pub bytes: i64,
    #[sea_orm(column_type = "JsonBinary")]
    pub details: Json,
    pub state: String,
    pub error: Option<String>,
    pub attempts: i32,
    pub next_at: DateTimeUtc,
    pub upload: Option<String>,
    pub expires_at: Option<DateTimeUtc>,
    pub created_at: DateTimeUtc,
    pub stored_at: Option<DateTimeUtc>,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
