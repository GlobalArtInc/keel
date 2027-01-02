use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, Set, SqlErr,
};

use keel_host::api::{AccountState, HostExecutor, Origin, User, UserCheck};

use crate::api::{HostNaming, Naming, account_labels};
use crate::asked::{self, Asked};
use crate::close::CLOSE;
use crate::form::{LINKED, PRINCIPAL_GET, onto, renamed, text};
use crate::host::{Dropped, EXISTS, Effects};
use crate::making::Making;
use crate::naming::Policy;
use crate::password::PASSWORD;
use crate::provision::PROVISION;
use crate::repair::REPAIR;
use crate::rows::{Figures, Rows, masks, problem, shown};
use crate::{PRODUCT, removal, user};

pub(crate) const READ: &str = "hosting.user.read";
pub(crate) const MANAGE: &str = "hosting.user.manage";
const LIST: &str = "hosting.user.list";
const SIGN_IN_AS: &str = "auth.su";
const GET: &str = "hosting.user.get";
pub(crate) const CREATE: &str = "hosting.user.create";
pub(crate) const EDIT: &str = "hosting.user.edit";
const DELETE: &str = "hosting.user.delete";
const ACCOUNT_SUSPEND: &str = "keel.account.suspend";
const ACCOUNT_RESUME: &str = "keel.account.resume";
const PRINCIPAL_ACCOUNT: &str = "hosting.user.error.principal";
const OPTIONS: &str = "hosting.user.options";
const MAX_OPTIONS: u32 = 100;
pub(crate) const NAME_ERROR: &str = "hosting.user.error.name";
const ON_HOST: &str = "hosting.user.error.host";
const RESERVED: &str = "hosting.user.error.reserved";
pub(crate) const HOME_TAKEN: &str = "hosting.user.error.home";
const REFUSED: &str = "hosting.user.error.refused";
const LEAVING: &str = "hosting.user.error.leaving";
const UNAVAILABLE: &str = "keel.error.unavailable";
pub(crate) const NAME: &str = r"^[a-z][a-z0-9_-]{0,31}$";
const UNIQUE_PRINCIPAL: &str = "principal_id";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Pick {
    pub(crate) id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct UserCreate {
    #[schemars(length(min = 1, max = 32), pattern(NAME), extend("x-ui" = json!({ "help": "hosting.user.hint.name" })))]
    name: String,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    shell: bool,
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "options": "keel.account.options" })))]
    account: Option<Id>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    principal: Option<Id>,
    #[serde(rename = "fullName")]
    #[schemars(length(max = 200))]
    full_name: Option<String>,
    #[schemars(length(max = 2000), extend("x-keel" = json!({ "level": "reseller" })))]
    comment: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingUserCard",
    rename_all = "camelCase"
)]
struct Card {
    #[serde(flatten)]
    row: user::Model,
    problem: Option<String>,
    retryable: Option<bool>,
}

pub(crate) fn list(figures: Arc<Figures>) -> FunctionDef {
    let whole = ConfirmDetails {
        destructive: true,
        items: Some("name".to_owned()),
        input: Some(ConfirmInput::Name),
        ..ConfirmDetails::default()
    };
    function::<ListQuery, Page<crate::rows::UserRow>>(LIST)
        .kind(Kind::List)
        .access(Level::User, READ)
        .owned::<user::Entity>()
        .ui(List::new("hosting.user.list.title")
            .search(["name"])
            .column(
                Column::new("name", ColumnType::Link)
                    .to(EDIT, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(Column::new("fullName", ColumnType::Text))
            .column(Column::new("home", ColumnType::Text))
            .column(Column::new("signIn", ColumnType::Status).map([
                (crate::rows::SIGN_IN, Tone::Success),
                (crate::rows::NO_SIGN_IN, Tone::Neutral),
            ]))
            .column(Column::new("siteCount", ColumnType::Number).component("hosting.site"))
            .column(Column::new("databaseCount", ColumnType::Number).component("hosting.database"))
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        (user::STATE_PENDING, Tone::Neutral),
                        (user::STATE_ACTIVE, Tone::Success),
                        (user::STATE_SUSPENDED, Tone::Warning),
                        (user::STATE_ERROR, Tone::Danger),
                    ])
                    .filter_options([
                        user::STATE_PENDING,
                        user::STATE_ACTIVE,
                        user::STATE_SUSPENDED,
                        user::STATE_ERROR,
                    ]),
            )
            .column(Column::new("problem", ColumnType::Status).map([
                (crate::rows::PROBLEM_EXISTS, Tone::Danger),
                (crate::rows::PROBLEM_POLICY, Tone::Danger),
                (crate::rows::PROBLEM_FAILED, Tone::Danger),
                (crate::rows::PROBLEM_MISSING, Tone::Danger),
                (crate::rows::PROBLEM_UNCONFIRMED, Tone::Warning),
                (crate::rows::PROBLEM_NOT_LOCKED, Tone::Danger),
                (crate::rows::PROBLEM_NOT_UNLOCKED, Tone::Warning),
            ]))
            .column(
                Column::new("shell", ColumnType::Boolean)
                    .level(Level::Admin)
                    .sortable(),
            )
            .column(
                Column::new("accountId", ColumnType::Text)
                    .level(Level::Reseller)
                    .filter_remote("keel.account.options"),
            )
            .action(
                Action::new("create", ActionRole::New)
                    .screen(PROVISION)
                    .icon("plus"),
            )
            .action(Action::new("edit", ActionRole::Edit).screen(EDIT).default())
            .action(
                Action::new("enter", ActionRole::Button)
                    .function(SIGN_IN_AS)
                    .params([("principal", "$principalId")])
                    .icon("log-in")
                    .hidden_if("!canEnter"),
            )
            .action(
                Action::new("password", ActionRole::Button)
                    .screen(PASSWORD)
                    .params([("id", "$id")])
                    .icon("key")
                    .hidden_if("!canSetPassword"),
            )
            .action(
                Action::new("suspend", ActionRole::Button)
                    .function(ACCOUNT_SUSPEND)
                    .params([("id", "$accountId")])
                    .icon("pause")
                    .hidden_if("state != 'active' || !ownAccount"),
            )
            .action(
                Action::new("resume", ActionRole::Button)
                    .function(ACCOUNT_RESUME)
                    .params([("id", "$accountId")])
                    .icon("play")
                    .hidden_if("state != 'suspended' || !ownAccount"),
            )
            .action(
                Action::new("repair", ActionRole::Button)
                    .function(REPAIR)
                    .params([("id", "$id")])
                    .icon("rotate-cw")
                    .hidden_if("!retryable"),
            )
            .action(
                Action::new("close", ActionRole::Button)
                    .function(CLOSE)
                    .params([("id", "$id")])
                    .icon("user-minus")
                    .hidden_if("!ownAccount")
                    .confirm_with(whole),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .hidden_if("ownAccount")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions([
                "enter", "edit", "password", "suspend", "resume", "repair", "close", "delete",
            ])
            .empty("hosting.user.empty", Some("create"))
            .invalidate_on(["hosting.user.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Rows(figures))
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Card>(GET)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .owned::<user::Entity>()
        .handler(|call: Call<Pick>| async move {
            let row = load(call.db(), &call.params().id).await?;
            let now = call.require::<dyn Clock>()?.now();
            let retryable = user::waits_for_retry(&row, now);
            let row = shown(row, masks(&call).await?);
            Ok(Card {
                problem: problem(&row).map(str::to_owned),
                retryable: Some(retryable),
                row,
            })
        })
}

pub(crate) fn create() -> FunctionDef {
    function::<UserCreate, user::Model>(CREATE)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<user::Entity>()
        .ui(Form::new("hosting.user.create.title")
            .page("main", ["name", "shell"])
            .page("owner", ["account"])
            .show_if("$principal.level != 'user'"))
        .handler(|call: Call<UserCreate>| async move {
            let params = call.params();
            let tx = call.tx()?;
            let account = call.resolve_account(params.account).await?;
            let naming = call.require::<dyn HostNaming>()?.naming().await;
            let name = system_name(&naming, &params.name)?;
            refuse_taken(tx, &name).await?;
            if let Some(principal) = params.principal {
                held_by(&call, principal, account).await?;
            }
            let now = call.require::<dyn Clock>()?.now();
            let row = user::ActiveModel {
                id: Set(Id::generate().to_string()),
                account_id: Set(account.to_string()),
                name: Set(name.clone()),
                uid: Set(None),
                home: Set(None),
                shell: Set(params.shell),
                state: Set(user::STATE_PENDING.to_owned()),
                error: Set(None),
                on_host: Set(None),
                confirmed: Set(false),
                behind: Set(false),
                principal_id: Set(params.principal.map(|principal| principal.to_string())),
                full_name: Set(text(params.full_name.as_deref())),
                comment: Set(text(params.comment.as_deref())),
                created_at: Set(now),
                updated_at: Set(now),
            }
            .insert(tx)
            .await
            .map_err(|error| inserted(error, &name))?;
            refuse_leaving(tx, &name).await?;
            let effects = Effects::of(&call)?;
            let id = row.id.clone();
            call.after_commit(move |ctx| async move { effects.create(&ctx, &id).await });
            Ok(row)
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .key("ids")
        .owned::<user::Entity>()
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let (deleted, rows) = drop_rows(&call, user::Column::Id.is_in(ids)).await?;
            remove_after_commit(&call, rows)?;
            Ok(Deleted { deleted })
        })
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::User, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let mut select = call
                .account_scope()
                .apply(user::Entity::find())
                .filter(user::Column::State.eq(user::STATE_ACTIVE));
            let limit = if query.values.is_empty() {
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select = select.filter(Expr::col(user::Column::Name).ilike(pattern.as_str()));
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(user::Column::Id.gt(cursor.as_str()));
                }
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                select = select.filter(user::Column::Id.is_in(query.values.iter().cloned()));
                MAX_OPTIONS
            };
            let mut rows = select
                .order_by_asc(user::Column::Id)
                .limit(u64::from(limit) + 1)
                .all(call.db())
                .await?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            let accounts = account_hints(&call, &rows).await?;
            Ok(Choices {
                data: rows
                    .into_iter()
                    .map(|row| {
                        let choice = Choice::new(row.id, row.name);
                        match accounts.get(&row.account_id) {
                            Some(label) => choice.hint(label.as_str()),
                            None => choice,
                        }
                    })
                    .collect(),
                more,
                total: None,
            })
        })
}

async fn account_hints<P>(
    call: &Call<P>,
    rows: &[user::Model],
) -> Result<BTreeMap<String, String>> {
    let several = matches!(
        call.account_scope(),
        AccountScope::All | AccountScope::Subtree(_)
    );
    if !several || rows.is_empty() {
        return Ok(BTreeMap::new());
    }
    account_labels(call, rows.iter().map(|row| row.account_id.as_str())).await
}

pub(crate) async fn drop_rows<P>(
    call: &Call<P>,
    filter: impl keel::sdk::sea_orm::sea_query::IntoCondition,
) -> Result<(u64, Vec<Dropped>)> {
    let db = call.tx()?;
    let making = call.require::<Making>()?;
    let now = call.require::<dyn Clock>()?.now();
    let condition = filter.into_condition();
    let rows = user::Entity::find()
        .filter(condition.clone())
        .order_by_asc(user::Column::Id)
        .lock_exclusive()
        .all(db)
        .await?;
    let deleted = user::Entity::delete_many()
        .filter(condition)
        .exec(db)
        .await?
        .rows_affected;
    let dropped: Vec<Dropped> = rows
        .into_iter()
        .filter(|row| row.on_host != Some(false))
        .map(|row| {
            let made = making.made(&row.id);
            Dropped::of(row, made, now)
        })
        .collect();
    for row in &dropped {
        removal::owe(db, row.owed()).await?;
    }
    Ok((deleted, dropped))
}

pub(crate) fn remove_after_commit<P>(call: &Call<P>, rows: Vec<Dropped>) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let effects = Effects::of(call)?;
    call.after_commit(move |ctx| async move { effects.remove(&ctx, &rows).await });
    Ok(())
}

pub(crate) fn plain(typed: &str, max: usize) -> bool {
    let mut bytes = typed.bytes();
    typed.len() <= max
        && bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

pub(crate) fn system_name(naming: &Naming, typed: &str) -> Result<String> {
    if !plain(typed, naming.name_max) {
        return Err(KeelError::validation(NAME_ERROR)
            .field("name")
            .param("name", typed)
            .param("max", naming.name_max));
    }
    if naming.is_bare() {
        Ok(typed.to_owned())
    } else {
        Ok(format!("{}{typed}", naming.prefix))
    }
}

pub(crate) async fn check_name(
    call: Call<Value>,
    policy: Arc<Policy>,
    asked: Arc<Asked>,
) -> Result<Before> {
    let Some(typed) = call.params()["name"].as_str() else {
        return Ok(Before::Proceed);
    };
    let typed = typed.to_owned();
    check_typed(&call, &policy, &asked, &typed, false).await
}

pub(crate) async fn check_login(
    call: Call<Value>,
    policy: Arc<Policy>,
    asked: Arc<Asked>,
) -> Result<Before> {
    let Some(typed) = call.params()["login"].as_str() else {
        return Ok(Before::Proceed);
    };
    let typed = typed.to_owned();
    check_typed(&call, &policy, &asked, &typed, true)
        .await
        .map_err(|error| renamed(error, &[("name", "login")]))
}

async fn check_typed(
    call: &Call<Value>,
    policy: &Policy,
    asked: &Asked,
    typed: &str,
    outer: bool,
) -> Result<Before> {
    let naming = policy.naming().await;
    if !naming.is_bare() {
        return Ok(Before::Proceed);
    }
    let name = system_name(&naming, typed)?;
    refuse_leaving(call.db(), &name).await?;
    let subject = asked::named(&name);
    if !outer && asked.take(call, &subject) {
        return Ok(Before::Proceed);
    }
    let check = ask_host(call, &name).await?;
    if let Some(reason) = refusal(&check) {
        return Err(refused(call, &check, &name, reason));
    }
    if outer {
        asked.note(call, &subject);
    }
    Ok(Before::Proceed)
}

pub(crate) async fn ask_host<P>(call: &Call<P>, name: &str) -> Result<UserCheck> {
    let host = call.require::<dyn HostExecutor>()?;
    let asked = host
        .on(Origin::new(PRODUCT, call.principal(), call.request_id()))
        .users()
        .check(name)
        .await;
    asked.map_err(|error| unanswered(call, name, error))
}

pub(crate) async fn ask_account<P>(call: &Call<P>, name: &str) -> Result<User> {
    let host = call.require::<dyn HostExecutor>()?;
    let asked = host
        .on(Origin::new(PRODUCT, call.principal(), call.request_id()))
        .users()
        .get(name)
        .await;
    asked.map_err(|error| unanswered(call, name, error))
}

fn unanswered<P>(call: &Call<P>, name: &str, error: KeelError) -> KeelError {
    tracing::warn!(
        user = name,
        error = error.key(),
        detail = ?error.params().get("detail"),
        "the host agent did not check the name of a hosting user"
    );
    if call.principal().level >= Level::Admin {
        error
    } else {
        KeelError::unavailable(UNAVAILABLE)
    }
}

fn refused<P>(call: &Call<P>, check: &UserCheck, name: &str, reason: &'static str) -> KeelError {
    tracing::info!(
        user = name,
        reason,
        "the host agent does not offer the name for a hosting user"
    );
    let key = if call.principal().level >= Level::Admin {
        reason
    } else {
        EXISTS
    };
    let mut error = KeelError::conflict(key).field("name").param("name", name);
    if key == HOME_TAKEN
        && let Some(home) = check.homes.iter().find(|home| !home.free)
    {
        error = error.param("path", home.path.as_str());
    }
    error
}

pub(crate) fn refusal(check: &UserCheck) -> Option<&'static str> {
    if !check.valid {
        Some(REFUSED)
    } else if check.reserved {
        Some(RESERVED)
    } else if check.account != Some(AccountState::Free) {
        Some(ON_HOST)
    } else if !check.available || check.homes.iter().any(|home| !home.free) {
        Some(HOME_TAKEN)
    } else {
        None
    }
}

async fn refuse_taken<C: ConnectionTrait>(db: &C, name: &str) -> Result<()> {
    let taken = user::Entity::find()
        .filter(user::Column::Name.eq(name))
        .one(db)
        .await?;
    match taken {
        Some(_) => Err(KeelError::conflict(EXISTS)
            .field("name")
            .param("name", name)),
        None => Ok(()),
    }
}

async fn refuse_leaving(db: &Db, name: &str) -> Result<()> {
    if removal::keeps_name(db, name).await? {
        return Err(KeelError::conflict(LEAVING)
            .field("name")
            .param("name", name));
    }
    Ok(())
}

async fn held_by(call: &Call<UserCreate>, principal: Id, account: Id) -> Result<()> {
    let found = call
        .invoke(PRINCIPAL_GET, json!({ "id": principal }))
        .await
        .map_err(|error| onto(error, "principal"))?;
    if found["accountId"].as_str() == Some(account.to_string().as_str()) {
        Ok(())
    } else {
        Err(KeelError::validation(PRINCIPAL_ACCOUNT)
            .field("principal")
            .param("account", account.to_string()))
    }
}

pub(crate) fn inserted(error: DbErr, name: &str) -> KeelError {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(detail)) if detail.contains(UNIQUE_PRINCIPAL) => {
            KeelError::conflict(LINKED).field("principal").source(error)
        }
        Some(SqlErr::UniqueConstraintViolation(_)) => KeelError::conflict(EXISTS)
            .field("name")
            .param("name", name)
            .source(error),
        _ => error.into(),
    }
}

pub(crate) async fn load<C: ConnectionTrait>(db: &C, id: &Id) -> Result<user::Model> {
    user::Entity::find_by_id(id.to_string())
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
}

#[cfg(test)]
mod tests {
    use keel_host::api::HomeCheck;

    use super::*;

    #[test]
    fn a_typed_name_becomes_the_account_name_of_the_mode() {
        let strict = Naming::strict();
        let bare = Naming::bare(Some("hp_"), "www");
        assert_eq!(system_name(&strict, "test").unwrap(), "hp_test");
        assert_eq!(system_name(&bare, "test").unwrap(), "test");
        let longest = "a".repeat(32);
        assert_eq!(system_name(&bare, &longest).unwrap(), longest);
        assert_eq!(
            system_name(&strict, &"a".repeat(29)).unwrap(),
            format!("hp_{}", "a".repeat(29))
        );
        for (naming, typed) in [
            (&strict, "a".repeat(30)),
            (&bare, "a".repeat(33)),
            (&bare, "1up".to_owned()),
            (&bare, "Up".to_owned()),
            (&bare, String::new()),
        ] {
            let error = system_name(naming, &typed).unwrap_err();
            assert_eq!(error.key(), NAME_ERROR, "{typed}");
        }
    }

    fn check(account: Option<AccountState>, reserved: bool, home_free: bool) -> UserCheck {
        UserCheck {
            name: "test".to_owned(),
            valid: true,
            reserved,
            account,
            homes: vec![HomeCheck {
                root: "www".to_owned(),
                path: "/var/www/test".to_owned(),
                free: home_free,
            }],
            available: home_free && account != Some(AccountState::Foreign),
        }
    }

    #[test]
    fn only_a_name_free_on_the_host_with_a_free_home_is_offered() {
        assert_eq!(refusal(&check(Some(AccountState::Free), false, true)), None);
        assert_eq!(
            refusal(&check(Some(AccountState::Ours), false, true)),
            Some(ON_HOST)
        );
        assert_eq!(
            refusal(&check(Some(AccountState::Foreign), false, true)),
            Some(ON_HOST)
        );
        assert_eq!(refusal(&check(None, true, true)), Some(RESERVED));
        assert_eq!(
            refusal(&check(Some(AccountState::Free), false, false)),
            Some(HOME_TAKEN)
        );
        let mut invalid = check(None, false, true);
        invalid.valid = false;
        assert_eq!(refusal(&invalid), Some(REFUSED));
    }
}
