use keel::sdk::Owned;
use keel::sdk::schemars::JsonSchema;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::Condition;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::serde::{Deserialize, Serialize};

use crate::server::LOCAL;

pub(crate) const STATE_PENDING: &str = "pending";
pub(crate) const STATE_ACTIVE: &str = "active";
pub(crate) const STATE_ERROR: &str = "error";
pub(crate) const ORIGIN_CREATED: &str = "created";
pub(crate) const ORIGIN_ADOPTED: &str = "adopted";
pub(crate) const DROPPING: &str = "hosting.database.error.dropping";
pub(crate) const INTERRUPTED: &str = "hosting.database.error.interrupted";
pub(crate) const STILL_MADE: &str = "coalesce(on_host, NULLIF(state <> 'error', false))";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingDatabase",
    rename_all = "camelCase"
)]
#[sea_orm(table_name = "hosting_database")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub account_id: String,
    pub user_id: String,
    pub server_id: String,
    pub name: String,
    pub owner_role: Option<String>,
    pub encoding: Option<String>,
    pub size_bytes: Option<i64>,
    pub size_at: Option<DateTimeUtc>,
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
    pub undumped: bool,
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

pub(crate) fn not_refused() -> Condition {
    Condition::any()
        .add(Column::OnHost.is_null())
        .add(Column::OnHost.eq(true))
}

pub(crate) fn ready() -> Condition {
    Condition::all()
        .add(Column::State.eq(STATE_ACTIVE))
        .add(not_refused())
}

pub(crate) fn usable(row: &Model) -> bool {
    row.state == STATE_ACTIVE && row.on_host != Some(false)
}

pub(crate) fn made(row: &Model) -> bool {
    match row.on_host {
        Some(made) => made,
        None => row.state == STATE_ACTIVE,
    }
}

pub(crate) fn sends_drop(row: &Model) -> bool {
    if row.origin == ORIGIN_ADOPTED {
        return false;
    }
    match row.on_host {
        Some(made) => made,
        None if row.state == STATE_ERROR || dropping(row) => row.server_id == LOCAL,
        None => row.state == STATE_ACTIVE,
    }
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

pub(crate) fn owns_itself(row: &Model) -> bool {
    row.owner_role
        .as_deref()
        .is_none_or(|role| role == format!("{}_owner", row.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(server: &str, name: &str, state: &str, on_host: Option<bool>) -> Model {
        let now = keel::sdk::chrono::Utc::now();
        Model {
            id: "d1".to_owned(),
            account_id: "a1".to_owned(),
            user_id: "u1".to_owned(),
            server_id: server.to_owned(),
            name: name.to_owned(),
            owner_role: None,
            encoding: None,
            size_bytes: None,
            size_at: None,
            origin: ORIGIN_CREATED.to_owned(),
            state: state.to_owned(),
            error: None,
            detail: None,
            on_host,
            undumped: false,
            leaving: false,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn only_what_the_server_confirmed_is_dropped_and_never_what_was_taken_over() {
        let sent = |server, name, state, on_host| sends_drop(&row(server, name, state, on_host));
        assert!(sent("db1", "shop", STATE_ERROR, Some(true)));
        assert!(sent("db1", "shop", STATE_ACTIVE, None));
        assert!(!sent("db1", "shop", STATE_ERROR, None));
        assert!(sent(LOCAL, "shop", STATE_ERROR, None));
        assert!(!sent("db1", "shop", STATE_ACTIVE, Some(false)));
        assert!(!sent("db1", "shop", STATE_PENDING, None));
        assert!(!sent(LOCAL, "shop", STATE_PENDING, None));
        let mut dropped = row(LOCAL, "shop", STATE_PENDING, None);
        dropped.error = Some(DROPPING.to_owned());
        assert!(sends_drop(&dropped));
        for (server, error, leaving, forgotten) in [
            (LOCAL, "host.error.exec_failed", true, true),
            (LOCAL, "host.error.exec_failed", false, false),
            (LOCAL, INTERRUPTED, true, false),
            ("db1", "dbclient.error.unreachable", true, false),
        ] {
            let mut kept = row(server, "shop", STATE_ERROR, Some(true));
            kept.error = Some(error.to_owned());
            kept.leaving = leaving;
            assert_eq!(forgettable(&kept), forgotten, "{server} {error}");
        }
        let mut adopted = row("db1", "shop", STATE_ACTIVE, Some(true));
        adopted.origin = ORIGIN_ADOPTED.to_owned();
        assert!(!sends_drop(&adopted));
    }
}
