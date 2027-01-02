use keel::sdk::Owned;
use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::Condition;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};
use keel::sdk::serde_json::json;

use crate::making::STALE;

pub(crate) const STATE_PENDING: &str = "pending";
pub(crate) const STATE_ACTIVE: &str = "active";
pub(crate) const STATE_SUSPENDED: &str = "suspended";
pub(crate) const STATE_ERROR: &str = "error";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingUser",
    rename_all = "camelCase"
)]
#[sea_orm(table_name = "hosting_user")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub account_id: String,
    pub name: String,
    pub uid: Option<i64>,
    pub home: Option<String>,
    pub shell: bool,
    pub state: String,
    pub error: Option<String>,
    #[serde(skip)]
    #[schemars(skip)]
    pub on_host: Option<bool>,
    #[serde(skip)]
    #[schemars(skip)]
    pub confirmed: bool,
    #[serde(skip)]
    #[schemars(skip)]
    pub behind: bool,
    pub principal_id: Option<String>,
    pub full_name: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    pub comment: Option<String>,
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

pub(crate) fn usable(row: &Model) -> bool {
    row.uid.is_some()
        && (row.state == STATE_ACTIVE || row.state == STATE_SUSPENDED)
        && row.on_host != Some(false)
}

pub(crate) fn uncompared(row: &Model) -> bool {
    !row.confirmed && (row.state == STATE_ACTIVE || row.state == STATE_SUSPENDED)
}

pub(crate) fn not_compared() -> Condition {
    Condition::all()
        .add(Column::Confirmed.eq(false))
        .add(Column::State.is_in([STATE_ACTIVE, STATE_SUSPENDED]))
}

pub(crate) fn waits_for_retry(row: &Model, now: DateTimeUtc) -> bool {
    row.state == STATE_ERROR || (row.state == STATE_PENDING && row.updated_at <= now - STALE)
}

pub(crate) fn not_refused() -> Condition {
    Condition::any()
        .add(Column::OnHost.is_null())
        .add(Column::OnHost.eq(true))
}

pub(crate) fn behind() -> Condition {
    Condition::all()
        .add(Column::Behind.eq(true))
        .add(Column::Confirmed.eq(true))
        .add(Column::Uid.is_not_null())
        .add(Column::State.is_in([STATE_ACTIVE, STATE_SUSPENDED]))
        .add(not_refused())
}

pub(crate) fn may_hold(row: &Model) -> bool {
    match row.on_host {
        Some(made) => made,
        None => row.state != STATE_PENDING,
    }
}
