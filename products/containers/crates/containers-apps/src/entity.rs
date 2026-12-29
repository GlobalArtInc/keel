use std::collections::BTreeMap;

use keel::prelude::*;

pub(crate) const INSTALLING: &str = "installing";
pub(crate) const RUNNING: &str = "running";
pub(crate) const FAILED: &str = "failed";
pub(crate) const REMOVING: &str = "removing";
pub(crate) const KEPT: &str = "kept";
pub(crate) const PREPARE: &str = "prepare";
pub(crate) const SETUP: &str = "setup";
pub(crate) const START: &str = "start";
pub(crate) const PUBLISH: &str = "publish";
pub(crate) const DONE: &str = "done";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct Options {
    pub(crate) fields: BTreeMap<String, String>,
    pub(crate) user: Id,
    pub(crate) lets_encrypt: bool,
    pub(crate) dns_record: bool,
    pub(crate) ip: Option<String>,
    pub(crate) ip6: Option<String>,
    pub(crate) attempts: u32,
}

pub(crate) mod app {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "containers_app")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub server_id: String,
        pub app: String,
        pub revision: i32,
        pub version: String,
        pub name: String,
        pub stack_id: Option<String>,
        pub stack_revision: Option<i64>,
        pub domain: String,
        pub user_name: String,
        pub port: i32,
        pub state: String,
        pub step: String,
        #[sea_orm(column_type = "JsonBinary", nullable)]
        pub error: Option<Json>,
        pub task: Option<String>,
        #[sea_orm(column_type = "JsonBinary")]
        pub options: Json,
        pub admin_login: String,
        pub admin_sealed: Option<String>,
        pub secrets_sealed: String,
        pub kept_sealed: Option<String>,
        pub setup_done: bool,
        pub installed_at: Option<DateTimeUtc>,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
    }

    impl std::fmt::Debug for Model {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter
                .debug_struct("App")
                .field("id", &self.id)
                .field("state", &self.state)
                .field("step", &self.step)
                .finish_non_exhaustive()
        }
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod listing {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "containers_app")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub app: String,
        pub name: String,
        pub domain: String,
        pub state: String,
        pub step: String,
        pub version: String,
        pub stack_id: Option<String>,
        pub stack_revision: Option<i64>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod hold {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "containers_app")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub server_id: String,
        pub name: String,
        pub domain: String,
        pub port: i32,
        pub state: String,
        pub task: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
