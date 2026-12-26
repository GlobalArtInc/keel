use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::FromJsonQueryResult;
use keel::sdk::serde::{Deserialize, Serialize};
use keel::sdk::serde_json;

use crate::words::Reason;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, FromJsonQueryResult)]
#[serde(crate = "keel::sdk::serde", transparent)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Names(pub(crate) Vec<String>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, FromJsonQueryResult)]
#[serde(crate = "keel::sdk::serde", transparent)]
pub(crate) struct Reasons(pub(crate) Vec<Reason>);

pub(crate) mod container {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    use super::Reasons;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "containers_container")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub server_id: String,
        pub engine_id: Option<String>,
        pub name: String,
        pub project: Option<String>,
        pub service: Option<String>,
        pub image: String,
        pub digest: Option<String>,
        pub kind: String,
        pub shared_ids: bool,
        #[sea_orm(column_type = "JsonBinary")]
        pub reasons: Reasons,
        pub status: String,
        pub health: Option<String>,
        pub exit_code: Option<i32>,
        pub want: Option<String>,
        #[sea_orm(column_type = "JsonBinary", nullable)]
        pub spec: Option<Json>,
        pub cpu: Option<f32>,
        pub memory_used: Option<i64>,
        pub memory_limit: Option<i64>,
        #[sea_orm(column_type = "JsonBinary")]
        pub ports: Json,
        pub address: Option<String>,
        pub update_tag: Option<String>,
        pub started_at: Option<DateTimeUtc>,
        pub seen_at: Option<DateTimeUtc>,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
        pub running: bool,
        pub number: Option<i64>,
        pub has_previous: bool,
        #[sea_orm(column_type = "JsonBinary")]
        pub problems: Reasons,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod operation {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    use super::Names;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "containers_operation")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub server_id: String,
        pub function: String,
        pub name: String,
        pub op: String,
        #[sea_orm(column_type = "JsonBinary")]
        pub args: Json,
        pub state: String,
        pub error: Option<String>,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
        pub object: Option<String>,
        pub task: Option<String>,
        pub values_sealed: Option<String>,
        #[sea_orm(column_type = "JsonBinary")]
        pub also: Names,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod image {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    use super::Names;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "containers_image")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub server_id: String,
        pub engine_id: String,
        pub repository: String,
        pub tag: Option<String>,
        pub digest: Option<String>,
        pub size: i64,
        pub state: String,
        #[sea_orm(column_type = "JsonBinary")]
        pub used_by: Names,
        pub update_tag: Option<String>,
        pub seen_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod volume {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    use super::Names;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "containers_volume")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub server_id: String,
        pub name: String,
        pub driver: String,
        pub size: Option<i64>,
        pub own: bool,
        #[sea_orm(column_type = "JsonBinary")]
        pub used_by: Names,
        pub seen_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod network {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    use super::Names;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "containers_network")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub server_id: String,
        pub engine_id: String,
        pub name: String,
        pub driver: String,
        pub subnet: Option<String>,
        pub own: bool,
        #[sea_orm(column_type = "JsonBinary")]
        pub used_by: Names,
        pub seen_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod registry {
    use keel::sdk::schemars::JsonSchema;
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;
    use keel::sdk::serde::Serialize;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, JsonSchema)]
    #[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
    #[schemars(
        crate = "keel::sdk::schemars",
        rename = "ContainersRegistryRow",
        rename_all = "camelCase"
    )]
    #[sea_orm(table_name = "containers_registry")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub name: String,
        pub host: String,
        pub login: Option<String>,
        pub login_host: Option<String>,
        #[serde(skip)]
        pub password_sealed: Option<String>,
        pub checked_at: Option<DateTimeUtc>,
        pub error: Option<String>,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
