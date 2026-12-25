use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[sea_orm(table_name = "kube_cluster")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub name: String,
    pub server: String,
    pub authority: String,
    #[serde(skip)]
    pub credential_sealed: Option<String>,
    pub own_account: bool,
    pub access: String,
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub namespaces: Option<Json>,
    pub secrets: bool,
    pub state: String,
    pub error: Option<String>,
    pub version: Option<String>,
    pub nodes: Option<i32>,
    pub nodes_ready: Option<i32>,
    pub cpu_total: Option<f32>,
    pub cpu_used: Option<f32>,
    pub memory_total: Option<i64>,
    pub memory_used: Option<i64>,
    pub problems: i32,
    pub seen_at: Option<DateTimeUtc>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
