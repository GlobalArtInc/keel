use keel::sdk::Owned;
use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::sea_orm::{Condition, PaginatorTrait};
use keel::sdk::serde::{Deserialize, Serialize};

pub(crate) use crate::database::{ORIGIN_ADOPTED, ORIGIN_CREATED};

use crate::database::{DROPPING, INTERRUPTED};
use crate::server::LOCAL;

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
    pub server_id: String,
    pub name: String,
    pub hosts: Vec<String>,
    pub origin: String,
    pub state: String,
    pub error: Option<String>,
    #[serde(skip)]
    #[schemars(skip)]
    pub detail: Option<String>,
    #[serde(skip)]
    #[schemars(skip)]
    pub on_host: Option<bool>,
    #[serde(skip)]
    #[schemars(skip)]
    pub behind: bool,
    #[serde(skip)]
    #[schemars(skip)]
    pub uncompared: bool,
    #[serde(skip)]
    #[schemars(skip)]
    pub kept_method: Option<String>,
    #[serde(skip)]
    #[schemars(skip)]
    pub kept_secret_enc: Option<String>,
    #[serde(skip)]
    #[schemars(skip)]
    pub leaving: bool,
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

pub(crate) fn sheds_rights(row: &Model) -> bool {
    usable(row)
        || (row.origin == ORIGIN_ADOPTED && row.state == STATE_ERROR && row.on_host == Some(true))
}

pub(crate) fn making(row: &Model) -> bool {
    row.state == STATE_PENDING && row.error.is_none()
}

pub(crate) fn dropping(row: &Model) -> bool {
    row.state == STATE_PENDING && row.error.as_deref() == Some(DROPPING)
}

pub(crate) fn forgettable(row: &Model) -> bool {
    row.leaving
        && row.server_id == LOCAL
        && row.state == STATE_ERROR
        && row.error.as_deref() != Some(INTERRUPTED)
}

pub(crate) fn within_reach() -> Condition {
    Condition::all()
        .add(not_refused())
        .add(
            Condition::any()
                .add(Column::State.ne(STATE_PENDING))
                .add(Column::Error.eq(DROPPING)),
        )
        .add(
            Condition::any()
                .add(Column::ServerId.eq(LOCAL))
                .add(Column::OnHost.is_not_null())
                .add(Column::State.ne(STATE_ERROR)),
        )
}

pub(crate) async fn owed<C: ConnectionTrait>(db: &C, server: &str) -> Result<bool, DbErr> {
    Ok(Entity::find()
        .filter(Column::ServerId.eq(server))
        .filter(within_reach())
        .filter(Column::Behind.eq(true))
        .count(db)
        .await?
        > 0)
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
    if row.origin == ORIGIN_ADOPTED {
        return false;
    }
    match row.on_host {
        Some(made) => made,
        None if row.state == STATE_ERROR || dropping(row) => row.server_id == LOCAL,
        None => exists(&row.state),
    }
}
