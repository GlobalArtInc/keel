use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ColumnTrait, QueryFilter};
use keel_sdk::system::{PrincipalSource, assistant_enabled};
use keel_sdk::types::{AssistantScope, Scope};

use super::entity::token::{self, StoredAssistant, TokenScope};
use super::functions::below_caller;
use super::reach;
use super::retire::{Origin, lineage, origin};
use super::token::functions::{PERMISSION_READ, TokenCreated, visible};
use super::token::{Issue, issue};

pub const LIST: &str = "auth.assistant.list";
pub const CREATE: &str = "auth.assistant.create";
pub const PERMISSION_MANAGE: &str = "auth.assistant.manage";
pub const DEFAULT_DAYS: i64 = 90;
pub const DEFAULT_DAYS_WITH_RIGHTS: i64 = 30;
pub const MAX_DAYS: i64 = 365;
const ERROR_OFF: &str = "auth.error.assistant_off";
const ERROR_SCOPE: &str = "auth.error.assistant_scope";
const ERROR_EXPIRES: &str = "auth.error.assistant_expires";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct AssistantCreate {
    #[schemars(length(min = 1, max = 64))]
    pub name: String,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    pub principal_id: Option<Id>,
    #[schemars(extend("x-keel" = json!({ "check": "cidr" })))]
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
    pub account_id: String,
    pub change: bool,
    pub remove: bool,
    pub ip_allow: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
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
        let rows = page
            .data
            .into_iter()
            .map(row_of)
            .collect::<Result<Vec<_>>>()?;
        Ok(Page::new(rows, page.total))
    }
}

fn row_of(row: token::Model) -> Result<AssistantRow> {
    let AssistantScope { change, remove, .. } = scope(&row)?;
    Ok(AssistantRow {
        id: row.id,
        name: row.name,
        principal_id: row.principal_id,
        account_id: row.account_id,
        change,
        remove,
        ip_allow: row.ip_allow.0,
        expires_at: row.expires_at,
        last_used_at: row.last_used_at,
        created_at: row.created_at,
    })
}

pub fn list() -> FunctionDef {
    function::<ListQuery, Page<AssistantRow>>(LIST)
        .kind(Kind::List)
        .access(Level::User, PERMISSION_READ)
        .owned::<token::Entity>()
        .ui(List::new("auth.assistant.list.title")
            .search(["name"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(Column::new("principalId", ColumnType::Text))
            .column(Column::new("expiresAt", ColumnType::Datetime).sortable())
            .column(Column::new("lastUsedAt", ColumnType::Datetime).sortable())
            .column(Column::new("ipAllow", ColumnType::Text))
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(
                Action::new("revoke", ActionRole::Button)
                    .function("auth.token.revoke")
                    .params([("id", "$id")])
                    .confirm(),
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
        .ui(Form::new("auth.assistant.create.title").page(
            "main",
            [
                "name",
                "principalId",
                "ipAllow",
                "change",
                "remove",
                "expiresAt",
            ],
        ))
        .handler(|call: Call<AssistantCreate>| async move {
            let params = call.params();
            if call.principal().scope != Scope::Full {
                return Err(KeelError::forbidden(ERROR_SCOPE));
            }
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
            let expires_at = expiry(params.expires_at, rights, now)?;
            let person = person(&call).await?;
            if person.level > Level::Admin {
                return Err(KeelError::forbidden("auth.error.token_owner"));
            }
            let link = lineage(&call).await?;
            let Origin { method, signed_in } = origin(&call).await?;
            let (id, token) = issue(
                tx,
                Issue {
                    principal: &person,
                    name: &params.name,
                    level: person.level,
                    scope: TokenScope::ReadOnly,
                    ip_allow: params.ip_allow.clone().unwrap_or_default(),
                    expires_at: Some(expires_at),
                    link,
                    method,
                    signed_in,
                    assistant: Some(rights),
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
