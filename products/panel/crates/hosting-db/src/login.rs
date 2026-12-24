use keel::sdk::Owned;
use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::Condition;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};

pub(crate) const STATE_PENDING: &str = "pending";
pub(crate) const STATE_ACTIVE: &str = "active";
pub(crate) const STATE_SUSPENDED: &str = "suspended";
pub(crate) const STATE_ERROR: &str = "error";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingDatabaseUser",
    rename_all = "camelCase"
)]
#[sea_orm(table_name = "hosting_database_user")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub account_id: String,
    pub user_id: String,
    pub name: String,
    pub state: String,
    pub error: Option<String>,
    #[serde(skip)]
    #[schemars(skip)]
    pub on_host: Option<bool>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Owned for Entity {
    fn account_column() -> Self::Column {
        Column::AccountId
    }
}

pub(crate) fn exists(state: &str) -> bool {
    state == STATE_ACTIVE || state == STATE_SUSPENDED
}

pub(crate) fn usable(row: &Model) -> bool {
    exists(&row.state) && row.on_host != Some(false)
}

pub(crate) fn making(row: &Model) -> bool {
    row.state == STATE_PENDING
}

pub(crate) fn not_refused() -> Condition {
    Condition::any()
        .add(Column::OnHost.is_null())
        .add(Column::OnHost.eq(true))
}

pub(crate) fn made(row: &Model) -> bool {
    match row.on_host {
        Some(made) => made,
        None => exists(&row.state),
    }
}

pub(crate) fn sends_drop(row: &Model) -> bool {
    match row.on_host {
        Some(made) => made,
        None => row.state != STATE_PENDING,
    }
}
