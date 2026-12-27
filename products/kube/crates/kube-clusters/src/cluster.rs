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
    pub terminal: bool,
    #[serde(skip)]
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub reads: Option<Json>,
    #[serde(skip)]
    pub namespaces_total: Option<i32>,
    #[serde(skip)]
    pub namespaces_read: Option<i32>,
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
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub kinds: Option<Json>,
    #[serde(skip)]
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub workloads_read: Option<Json>,
    pub seen_at: Option<DateTimeUtc>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

#[cfg(test)]
pub(crate) fn sample(access: &str) -> Model {
    let now = DateTimeUtc::UNIX_EPOCH;
    Model {
        id: "00000000000000000000000001".to_owned(),
        name: "office".to_owned(),
        server: "https://10.0.0.7:6443".to_owned(),
        authority: String::new(),
        credential_sealed: None,
        own_account: false,
        access: access.to_owned(),
        namespaces: None,
        secrets: false,
        terminal: false,
        reads: None,
        namespaces_total: None,
        namespaces_read: None,
        state: "connected".to_owned(),
        error: None,
        version: None,
        nodes: None,
        nodes_ready: None,
        cpu_total: None,
        cpu_used: None,
        memory_total: None,
        memory_used: None,
        problems: 0,
        kinds: None,
        workloads_read: None,
        seen_at: None,
        created_at: now,
        updated_at: now,
    }
}
