use std::collections::BTreeMap;
use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel_containers_core::api::Present;

use crate::machine::Volume;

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
    #[serde(default)]
    pub(crate) ordered: Option<Id>,
    #[serde(default)]
    pub(crate) started: bool,
    #[serde(default)]
    pub(crate) by_hand: bool,
    #[serde(default)]
    pub(crate) images: Vec<String>,
    #[serde(default)]
    pub(crate) volumes: Vec<Own>,
    #[serde(default)]
    pub(crate) errand: Option<Id>,
    #[serde(default)]
    pub(crate) clearing: bool,
    #[serde(default)]
    pub(crate) removal: Option<Removal>,
    #[serde(default)]
    pub(crate) cut: bool,
    #[serde(default)]
    pub(crate) opens: Vec<Open>,
    #[serde(default)]
    pub(crate) kept_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Open {
    pub(crate) service: String,
    pub(crate) address: IpAddr,
    pub(crate) port: u16,
    pub(crate) target: u16,
    pub(crate) protocol: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Own {
    pub(crate) name: String,
    pub(crate) task: Id,
    pub(crate) created: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Removal {
    pub(crate) data: bool,
}

impl Open {
    pub(crate) fn is_held_by(&self, one: &Present) -> bool {
        let address = self.address.to_canonical();
        let target = format!("{}/{}", self.target, self.protocol);
        one.service.as_deref() == Some(self.service.as_str())
            && one.ports.iter().any(|held| {
                let stands = held.address.parse::<IpAddr>();
                stands.is_ok_and(|stands| stands.to_canonical() == address)
                    && held.server_port == self.port
                    && held.container_port == target
            })
    }
}

impl Own {
    pub(crate) fn is_among(&self, seen: &[Volume]) -> bool {
        let created = self.created.as_deref();
        created.is_some_and(|at| seen.iter().any(|one| one.is_the_same(&self.name, at)))
    }
}

impl Options {
    pub(crate) fn of(row: &app::Model) -> Result<Self> {
        Ok(serde_json::from_value(row.options.clone())?)
    }

    pub(crate) fn may_be_retried(&self, state: &str, is_set_up: bool) -> bool {
        match state {
            FAILED => self.removal.is_none(),
            KEPT => is_set_up && !self.cut,
            _ => false,
        }
    }
}

pub(crate) fn may_be_removed(state: &str) -> bool {
    [RUNNING, FAILED, KEPT].contains(&state)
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
        pub description_sealed: String,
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
        pub setup_done: bool,
        #[sea_orm(column_type = "JsonBinary")]
        pub options: Json,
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
        pub stack_id: Option<String>,
        pub domain: String,
        pub port: i32,
        pub state: String,
        pub task: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
