use std::collections::{BTreeMap, BTreeSet};

use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::escape_like;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel_sdk::sea_orm::sea_query::{Condition, Expr};
use keel_sdk::sea_orm::{ColumnTrait, QueryFilter};
use keel_sdk::system::{PermissionCatalogue, PrincipalSource, assistant_enabled};
use keel_sdk::types::{AssistantScope, Scope};

use super::entity::principal;
use super::entity::token::{self, StoredAssistant, TokenScope};
use super::functions::{Nothing, below_caller};
use super::reach;
use super::retire::{Origin, lineage, origin};
use super::token::functions::{PERMISSION_READ, TokenCreated, visible};
use super::token::{Issue, expiry_within, issue, nets_within};

pub const LIST: &str = "auth.assistant.list";
pub const CREATE: &str = "auth.assistant.create";
pub const OPTIONS: &str = "auth.assistant.options";
pub const STATE: &str = "auth.assistant.state";
pub const PERMISSION_MANAGE: &str = "auth.assistant.manage";
pub const DEFAULT_DAYS: i64 = 90;
pub const DEFAULT_DAYS_WITH_RIGHTS: i64 = 30;
pub const MAX_DAYS: i64 = 365;
const RIGHT_READ: &str = "read";
const RIGHT_CHANGE: &str = "change";
const RIGHT_REMOVE: &str = "remove";
const MAX_OPTIONS: u32 = 100;
const ERROR_OFF: &str = "auth.error.assistant_off";
const ERROR_SCOPE: &str = "auth.error.assistant_scope";
const ERROR_EXPIRES: &str = "auth.error.assistant_expires";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct AssistantCreate {
    #[schemars(length(min = 1, max = 64))]
    #[schemars(extend("x-ui" = json!({ "help": "auth.assistant.help.name" })))]
    pub name: String,
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "options": OPTIONS }), "x-ui" = json!({ "help": "auth.assistant.help.principalId" })))]
    pub principal_id: Option<Id>,
    #[schemars(extend("x-keel" = json!({ "check": "cidr" }), "x-ui" = json!({ "help": "auth.assistant.help.ipAllow", "placeholder": "auth.assistant.placeholder.ipAllow" })))]
    pub ip_allow: Option<Vec<String>>,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "help": "auth.assistant.help.change" })))]
    pub change: bool,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "help": "auth.assistant.help.remove" })))]
    pub remove: bool,
    #[schemars(extend("x-ui" = json!({ "help": "auth.assistant.help.expiresAt" })))]
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "AssistantToken",
    rename_all = "camelCase"
)]
pub struct AssistantRow {
    pub id: String,
    pub name: String,
    pub principal_id: String,
    pub principal_login: Option<String>,
    pub account_id: String,
    pub change: bool,
    pub remove: bool,
    pub rights: Vec<String>,
    pub ip_allow: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct AssistantState {
    pub enabled: bool,
}

pub fn scope(row: &token::Model) -> Result<AssistantScope> {
    let StoredAssistant { change, remove } = row
        .assistant
        .ok_or_else(|| KeelError::internal("auth.error.token_kind").param("id", row.id.as_str()))?;
    let token = row
        .id
        .parse()
        .map_err(|_| KeelError::internal("auth.error.token_id").param("id", row.id.as_str()))?;
    Ok(AssistantScope {
        token,
        change,
        remove,
    })
}

struct AssistantSource;

#[async_trait]
impl ListSource for AssistantSource {
    type Row = AssistantRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<AssistantRow>> {
        let select = visible(call)
            .filter(token::Column::Assistant.is_not_null())
            .filter(token::Column::RevokedAt.is_null());
        let page = fetch_page(select, call, spec).await?;
        let logins = logins_of(call, &page.data).await?;
        let rows = page
            .data
            .into_iter()
            .map(|row| row_of(row, &logins))
            .collect::<Result<Vec<_>>>()?;
        Ok(Page::new(rows, page.total))
    }
}

async fn logins_of(
    call: &Call<ListQuery>,
    rows: &[token::Model],
) -> Result<BTreeMap<String, String>> {
    let ids: BTreeSet<&str> = rows.iter().map(|row| row.principal_id.as_str()).collect();
    let permissions = call.require::<dyn PermissionCatalogue>()?;
    reach::logins(
        call.db(),
        call.principal(),
        call.account_scope(),
        permissions.as_ref(),
        &ids,
    )
    .await
}

fn row_of(row: token::Model, logins: &BTreeMap<String, String>) -> Result<AssistantRow> {
    let AssistantScope { change, remove, .. } = scope(&row)?;
    Ok(AssistantRow {
        principal_login: logins.get(&row.principal_id).cloned(),
        id: row.id,
        name: row.name,
        principal_id: row.principal_id,
        account_id: row.account_id,
        change,
        remove,
        rights: rights_of(change, remove),
        ip_allow: row.ip_allow.0,
        expires_at: row.expires_at,
        last_used_at: row.last_used_at,
        created_at: row.created_at,
    })
}

fn rights_of(change: bool, remove: bool) -> Vec<String> {
    [
        Some(RIGHT_READ),
        change.then_some(RIGHT_CHANGE),
        remove.then_some(RIGHT_REMOVE),
    ]
    .into_iter()
    .flatten()
    .map(str::to_owned)
    .collect()
}

pub fn list() -> FunctionDef {
    function::<ListQuery, Page<AssistantRow>>(LIST)
        .kind(Kind::List)
        .access(Level::User, PERMISSION_READ)
        .owned::<token::Entity>()
        .ui(List::new("auth.assistant.list.title")
            .search(["name"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(Column::new("principalLogin", ColumnType::Text))
            .column(Column::new("rights", ColumnType::Tags))
            .column(Column::new("expiresAt", ColumnType::Datetime).sortable())
            .column(
                Column::new("lastUsedAt", ColumnType::Datetime)
                    .sortable()
                    .empty_text("auth.assistant.never"),
            )
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(
                Action::new("revoke", ActionRole::Delete)
                    .function("auth.token.revoke")
                    .icon("trash-2")
                    .params([("id", "$id")])
                    .confirm()
                    .row_only(),
            )
            .row_actions(["revoke"])
            .empty("auth.assistant.empty", Some("create"))
            .invalidate_on(["auth.assistant.*", "auth.token.*"]))
        .default_sort("name", SortDir::Asc)
        .source(AssistantSource)
}

pub fn create() -> FunctionDef {
    function::<AssistantCreate, TokenCreated>(CREATE)
        .kind(Kind::Form)
        .access(Level::User, PERMISSION_MANAGE)
        .unowned()
        .ui(Form::new("auth.assistant.create.title")
            .page("main", ["name", "principalId"])
            .page("rights", ["change", "remove"])
            .page("lifetime", ["expiresAt", "ipAllow"])
            .submit("auth.assistant.create.submit"))
        .handler(|call: Call<AssistantCreate>| async move {
            let params = call.params();
            may_issue(call.principal())?;
            let tx = call.tx()?;
            let settings = call.require::<dyn SettingsSource>()?;
            if !assistant_enabled(Some(settings.as_ref()), tx).await? {
                return Err(KeelError::forbidden(ERROR_OFF));
            }
            let now = call.require::<dyn Clock>()?.now();
            let rights = StoredAssistant {
                change: params.change,
                remove: params.remove,
            };
            let asked = expiry(params.expires_at, rights, now)?;
            let person = person(&call).await?;
            may_hold(person.level)?;
            let link = lineage(&call).await?;
            let Origin {
                method,
                signed_in,
                parent,
            } = origin(&call).await?;
            let ip_allow = nets_within(params.ip_allow.as_deref(), parent.as_ref())?;
            let within = expiry_within(params.expires_at, parent.as_ref())?;
            let expires_at = within.map_or(asked, |until| until.min(asked));
            let (id, token) = issue(
                tx,
                Issue {
                    principal: &person,
                    name: &params.name,
                    level: person.level,
                    scope: TokenScope::ReadOnly,
                    ip_allow,
                    expires_at: Some(expires_at),
                    link,
                    method,
                    signed_in,
                    assistant: Some(rights),
                    parent: parent.map(|row| row.id),
                },
                now,
            )
            .await?;
            Ok(TokenCreated {
                id,
                token: token.into_inner(),
            })
        })
}

pub fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::User, PERMISSION_MANAGE)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let caller = call.principal();
            may_issue(caller)?;
            let limit = if query.values.is_empty() {
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                MAX_OPTIONS
            };
            let mut data = Vec::new();
            if asks_for_caller(query, caller) && may_hold(caller.level).is_ok() {
                data.push(Choice::new(caller.id.to_string(), caller.login.as_str()));
            }
            let room = limit as usize - data.len();
            let mut rows = others(&call, room as u64 + 1).await?;
            let more = rows.len() > room;
            rows.truncate(room);
            data.extend(rows.into_iter().map(|row| Choice::new(row.id, row.login)));
            Ok(Choices {
                data,
                more,
                total: None,
            })
        })
}

fn asks_for_caller(query: &OptionsQuery, caller: &Principal) -> bool {
    if query.values.is_empty() {
        let login = caller.login.to_lowercase();
        query.cursor.is_none() && login.contains(&query.search.to_lowercase())
    } else {
        query.values.contains(&caller.id.to_string())
    }
}

async fn others(call: &Call<OptionsQuery>, limit: u64) -> Result<Vec<principal::Model>> {
    let caller = call.principal();
    if reach::password_of_another(caller).is_err() {
        return Ok(Vec::new());
    }
    let query = call.params();
    let own = caller.id.to_string();
    let mut narrow = Condition::all().add(principal::Column::Id.ne(own.as_str()));
    if query.values.is_empty() {
        if !query.search.is_empty() {
            let pattern = format!("%{}%", escape_like(&query.search));
            narrow = narrow.add(Expr::col(principal::Column::Login).ilike(pattern.as_str()));
        }
        let cursor = query.cursor.as_deref().filter(|cursor| *cursor != own);
        if let Some(cursor) = cursor {
            narrow = narrow.add(principal::Column::Id.gt(cursor));
        }
    } else {
        let values = query.values.iter().map(String::as_str);
        narrow = narrow.add(principal::Column::Id.is_in(values));
    }
    let permissions = call.require::<dyn PermissionCatalogue>()?;
    reach::page_below(
        call.db(),
        caller,
        call.account_scope(),
        permissions.as_ref(),
        narrow,
        limit,
    )
    .await
}

pub fn state() -> FunctionDef {
    function::<Nothing, AssistantState>(STATE)
        .kind(Kind::Get)
        .access(Level::User, PERMISSION_MANAGE)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let settings = call.require::<dyn SettingsSource>()?;
            let enabled = assistant_enabled(Some(settings.as_ref()), call.db()).await?;
            Ok(AssistantState { enabled })
        })
}

fn may_issue(caller: &Principal) -> Result<()> {
    if caller.scope != Scope::Full {
        return Err(KeelError::forbidden(ERROR_SCOPE));
    }
    Ok(())
}

fn may_hold(level: Level) -> Result<()> {
    if level > Level::Admin {
        return Err(KeelError::forbidden("auth.error.token_owner"));
    }
    Ok(())
}

fn expiry(
    asked: Option<DateTime<Utc>>,
    rights: StoredAssistant,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>> {
    let Some(at) = asked else {
        let days = if rights.change || rights.remove {
            DEFAULT_DAYS_WITH_RIGHTS
        } else {
            DEFAULT_DAYS
        };
        return Ok(now + Duration::days(days));
    };
    if at <= now {
        return Err(KeelError::validation("auth.error.token_expires_past").field("expiresAt"));
    }
    if at > now + Duration::days(MAX_DAYS) {
        return Err(KeelError::validation(ERROR_EXPIRES)
            .field("expiresAt")
            .param("days", MAX_DAYS));
    }
    Ok(at)
}

async fn person(call: &Call<AssistantCreate>) -> Result<Principal> {
    let caller = call.principal();
    let another = call.params().principal_id.filter(|id| *id != caller.id);
    let Some(target) = another else {
        return Ok(caller.clone());
    };
    reach::password_of_another(caller)?;
    let target = below_caller(call, target).await?;
    let found = call
        .require::<dyn PrincipalSource>()?
        .by_id(target, call.tx()?)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found").field("principalId"))?;
    reach::strictly_below(found.level, caller)?;
    Ok(found)
}
