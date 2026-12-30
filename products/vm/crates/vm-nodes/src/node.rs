use keel::prelude::{Id, KeelError};
use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde::{Deserialize, Serialize};
use keel::sdk::serde_json;

use crate::answer::{Facts, Measured};

pub(crate) const STATE_UNKNOWN: &str = "unknown";
pub(crate) const STATE_ONLINE: &str = "online";
pub(crate) const STATE_UNREACHABLE: &str = "unreachable";

const ROW: &str = "vm.node.error.row";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmNode",
    rename_all = "camelCase"
)]
#[sea_orm(table_name = "vm_node")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub cluster_id: String,
    pub name: String,
    pub state: String,
    pub maintenance: bool,
    pub boot_id: Option<String>,
    #[sea_orm(column_type = "JsonBinary", nullable)]
    #[serde(skip)]
    #[schemars(skip)]
    pub probe: Option<Json>,
    #[sea_orm(column_type = "JsonBinary", nullable)]
    #[serde(skip)]
    #[schemars(skip)]
    pub measured: Option<Json>,
    #[serde(skip)]
    #[schemars(skip)]
    pub answered: i64,
    #[serde(skip)]
    #[schemars(skip)]
    pub failures: i32,
    #[serde(skip)]
    #[schemars(skip)]
    pub error: Option<String>,
    #[serde(skip)]
    #[schemars(skip)]
    pub error_detail: Option<String>,
    pub seen_at: Option<DateTimeUtc>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Model {
    pub(crate) fn facts(&self) -> keel::sdk::Result<Option<Facts>> {
        self.told("probe", self.probe.as_ref())
    }

    pub(crate) fn measured(&self) -> keel::sdk::Result<Measured> {
        Ok(self
            .told("measured", self.measured.as_ref())?
            .unwrap_or_default())
    }

    pub(crate) fn detail(&self) -> &str {
        self.error_detail.as_deref().unwrap_or_default()
    }

    fn told<T: DeserializeOwned>(
        &self,
        member: &str,
        stored: Option<&Json>,
    ) -> keel::sdk::Result<Option<T>> {
        stored
            .map(|stored| serde_json::from_value(stored.clone()))
            .transpose()
            .map_err(|error| unreadable(&self.id, member).source(error))
    }
}

pub(crate) fn parsed(row: &str, member: &str, id: &str) -> keel::sdk::Result<Id> {
    id.parse().map_err(|_| unreadable(row, member))
}

pub(crate) fn unreadable(row: &str, member: &str) -> KeelError {
    KeelError::internal(ROW)
        .param("id", row)
        .param("member", member)
}
