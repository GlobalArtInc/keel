use std::collections::BTreeMap;

use keel_sdk::SettingsSource;
use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::NullOrdering;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, Order, QueryFilter, QueryOrder, Select};
use keel_sdk::system::{CallExt, PrincipalSource, SessionChange, Texts};

use super::super::entity::session;
use super::super::policy::idle_of;
use super::{REASON_REVOKED, principal_id, revoke};

pub const PERMISSION_READ: &str = "auth.session.read";
pub const PERMISSION_MANAGE: &str = "auth.session.manage";
pub const ACTIVE: &str = "auth.session.active";
const THIS_SESSION: &str = "auth.session.active.this";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct SessionRow {
    pub id: String,
    pub login: String,
    pub kind: String,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
    pub created_at: DateTime<Utc>,
    pub idle_until: DateTime<Utc>,
    pub absolute_until: DateTime<Utc>,
    pub actor: Option<Id>,
    pub current: bool,
    pub revoked_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct ActiveRow {
    pub id: String,
    pub user: String,
    pub ip: Option<String>,
    pub last_activity: DateTime<Utc>,
    pub session: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Pick {
    #[schemars(length(min = 1, max = 128))]
    pub id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SessionRevoked {
    pub revoked: bool,
}

fn row_of(
    row: session::Model,
    current: Option<&str>,
    logins: &BTreeMap<String, String>,
) -> Result<SessionRow> {
    let actor = row
        .actor_principal_id
        .as_deref()
        .map(|actor| {
            actor.parse().map_err(|_| {
                KeelError::internal("auth.error.session_actor")
                    .param("id", row.id_hash.as_str())
                    .param("actor", actor)
            })
        })
        .transpose()?;
    Ok(SessionRow {
        current: current == Some(row.id_hash.as_str()),
        login: logins.get(&row.principal_id).cloned().unwrap_or_default(),
        id: row.id_hash,
        kind: row.kind,
        ip: row.ip,
        user_agent: row.user_agent,
        created_at: row.created_at,
        idle_until: row.idle_until,
        absolute_until: row.absolute_until,
        actor,
        revoked_at: row.revoked_at,
    })
}

fn visible_sessions(call: &Call<ListQuery>) -> Select<session::Entity> {
    let mut select = call.account_scope().apply(session::Entity::find());
    if call.principal().level < Level::Reseller {
        select = select.filter(session::Column::PrincipalId.eq(call.principal().id.to_string()));
    }
    select
}

struct SessionSource;

#[async_trait]
impl ListSource for SessionSource {
    type Row = SessionRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<SessionRow>> {
        let page = fetch_page(visible_sessions(call), call, spec).await?;
        let current = call.client().and_then(|client| client.session.as_deref());
        let logins = logins_of(call, &page.data).await?;
        Ok(Page {
            data: page
                .data
                .into_iter()
                .map(|row| row_of(row, current, &logins))
                .collect::<Result<Vec<_>>>()?,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}

struct ActiveSource;

#[async_trait]
impl ListSource for ActiveSource {
    type Row = ActiveRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<ActiveRow>> {
        let now = call.require::<dyn Clock>()?.now();
        let select = visible_sessions(call)
            .filter(session::Column::RevokedAt.is_null())
            .filter(session::Column::IdleUntil.gt(now))
            .filter(session::Column::AbsoluteUntil.gt(now))
            .order_by_with_nulls(session::Column::ActiveAt, Order::Desc, NullOrdering::Last)
            .order_by_desc(session::Column::IdleUntil)
            .order_by_asc(session::Column::IdHash);
        let page = fetch_page(select, call, spec).await?;
        let current = call.client().and_then(|client| client.session.as_deref());
        let logins = logins_of(call, &page.data).await?;
        let idles = idles_of(call, &page.data).await?;
        let lang = call.principal().lang.as_str();
        let tag = call
            .require::<dyn Texts>()?
            .text(lang, THIS_SESSION, &json!({}))
            .unwrap_or_else(|| THIS_SESSION.to_owned());
        Ok(Page {
            data: page
                .data
                .into_iter()
                .map(|row| ActiveRow {
                    session: (current == Some(row.id_hash.as_str())).then(|| tag.clone()),
                    user: logins.get(&row.principal_id).cloned().unwrap_or_default(),
                    last_activity: last_activity(&row, idles.get(&row.account_id), now),
                    id: row.id_hash,
                    ip: row.ip,
                })
                .collect(),
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}

fn last_activity(
    row: &session::Model,
    idle: Option<&Duration>,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    row.active_at
        .or_else(|| idle.map(|idle| row.idle_until - *idle))
        .map_or(row.created_at, |touched| touched.max(row.created_at))
        .min(now)
}

async fn idles_of(
    call: &Call<ListQuery>,
    rows: &[session::Model],
) -> Result<BTreeMap<String, Duration>> {
    let settings = call.require::<dyn SettingsSource>()?;
    let mut idles = BTreeMap::new();
    for row in rows.iter().filter(|row| row.active_at.is_none()) {
        if idles.contains_key(&row.account_id) {
            continue;
        }
        let account = row.account_id.parse().map_err(|_| {
            KeelError::internal("auth.error.session_account")
                .param("account", row.account_id.as_str())
        })?;
        let idle = idle_of(settings.as_ref(), account, row.remembered, call.db()).await?;
        idles.insert(row.account_id.clone(), idle);
    }
    Ok(idles)
}

async fn logins_of(
    call: &Call<ListQuery>,
    rows: &[session::Model],
) -> Result<BTreeMap<String, String>> {
    let principals = call.require::<dyn PrincipalSource>()?;
    let mut logins = BTreeMap::new();
    for row in rows {
        if logins.contains_key(&row.principal_id) {
            continue;
        }
        let id = principal_id(row)?;
        if let Some(principal) = principals.by_id(id, call.db()).await? {
            logins.insert(row.principal_id.clone(), principal.login);
        }
    }
    Ok(logins)
}

pub fn list() -> FunctionDef {
    function::<ListQuery, Page<SessionRow>>("auth.session.list")
        .kind(Kind::List)
        .access(Level::User, PERMISSION_READ)
        .owned::<session::Entity>()
        .ui(List::new("auth.session.list.title")
            .search(["ip", "userAgent"])
            .column(Column::new("login", ColumnType::Text))
            .column(
                Column::new("kind", ColumnType::Text)
                    .sortable()
                    .filter_options(["session", "su"]),
            )
            .column(Column::new("current", ColumnType::Boolean))
            .column(Column::new("ip", ColumnType::Text).sortable().primary())
            .column(Column::new("userAgent", ColumnType::Text))
            .column(Column::new("idleUntil", ColumnType::Datetime).sortable())
            .column(Column::new("revokedAt", ColumnType::Datetime).sortable())
            .column(Column::new("createdAt", ColumnType::Datetime).sortable())
            .column(Column::new("absoluteUntil", ColumnType::Datetime).sortable())
            .column(Column::new("actor", ColumnType::Text))
            .action(
                Action::new("revoke", ActionRole::Button)
                    .function("auth.session.revoke")
                    .params([("id", "$id")])
                    .confirm(),
            )
            .row_actions(["revoke"])
            .empty("auth.session.empty", None)
            .invalidate_on(["auth.session.*", "auth.logout", "auth.su.*"]))
        .default_sort("createdAt", SortDir::Desc)
        .source(SessionSource)
}

pub fn active() -> FunctionDef {
    function::<ListQuery, Page<ActiveRow>>(ACTIVE)
        .kind(Kind::List)
        .access(Level::User, PERMISSION_READ)
        .owned::<session::Entity>()
        .ui(List::new("auth.session.active.title")
            .column(Column::new("user", ColumnType::Text))
            .column(Column::new("ip", ColumnType::Text).primary())
            .column(Column::new("lastActivity", ColumnType::Datetime).relative())
            .column(Column::new("session", ColumnType::Tag))
            .action(
                Action::new("signout", ActionRole::Button)
                    .function("auth.session.revoke")
                    .params([("id", "$id")])
                    .confirm()
                    .hidden_if("session"),
            )
            .row_actions(["signout"])
            .empty("auth.session.empty", None)
            .invalidate_on(["auth.session.*", "auth.logout", "auth.su.*"]))
        .source(ActiveSource)
}

pub fn revoke_function() -> FunctionDef {
    function::<Pick, SessionRevoked>("auth.session.revoke")
        .kind(Kind::Action)
        .access(Level::User, PERMISSION_MANAGE)
        .owned::<session::Entity>()
        .handler(|call: Call<Pick>| async move {
            let id = call.params().id.as_str();
            let tx = call.tx()?;
            let row = super::row(tx, id).await?.ok_or_else(not_found)?;
            let caller = call.principal();
            if caller.level < Level::Reseller && row.principal_id != caller.id.to_string() {
                return Err(not_found());
            }
            let now = call.require::<dyn Clock>()?.now();
            let revoked = revoke(tx, id, now, REASON_REVOKED).await?;
            if call.client().and_then(|client| client.session.as_deref()) == Some(id) {
                call.session(SessionChange::Clear);
            }
            Ok(SessionRevoked { revoked })
        })
}

fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}
