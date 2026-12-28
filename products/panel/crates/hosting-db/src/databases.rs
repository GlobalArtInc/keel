use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, Set, SqlErr,
};

use crate::choices::{self, RECOMPUTE, SCOPE_SERVER};
use crate::grant::completed;
use crate::host::{Effects, Gone};
use crate::listing::{Listed, Listing};
use crate::logins::{self, Asked, Fresh};
use crate::names::{DATABASE_MAX, NAME, NAME_MAX, OWNER, owner_on};
use crate::place::Place;
use crate::release::RELEASE;
use crate::server::{self, LOCAL, VIA_NETWORK};
use crate::servers::DEFAULTS;
use crate::unassigned::{COUNT as UNASSIGNED_COUNT, LIST as UNASSIGNED};
use crate::{database, grant, limit, login};

pub(crate) const READ: &str = "hosting.database.read";
pub(crate) const MANAGE: &str = "hosting.database.manage";
const LIST: &str = "hosting.database.list";
pub(crate) const CREATE: &str = "hosting.database.create";
const DELETE: &str = "hosting.database.delete";
const REPAIR: &str = "hosting.database.repair";
pub(crate) const OPTIONS: &str = "hosting.database.options";
pub(crate) const USERS: &str = "hosting.user.options";
pub(crate) const SERVERS: &str = "hosting.database.server.options";
const MAX_OPTIONS: u32 = 100;
const EXISTS: &str = "hosting.database.error.exists";
const ADOPTED: &str = "hosting.database.error.adopted";
const NOT_FAILED: &str = "hosting.database.error.not_failed";
pub(crate) const NOT_ADMIN: &str = "$principal.level in ['guest', 'service', 'user', 'reseller']";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars")]
enum WithUser {
    New,
    Existing,
    #[default]
    None,
}

fn local() -> String {
    LOCAL.to_owned()
}

pub(crate) fn yes() -> bool {
    true
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct DatabaseCreate {
    #[schemars(length(min = 1, max = NAME_MAX), pattern(NAME), extend("x-ui" = json!({ "help": "hosting.database.hint.name" })))]
    name: String,
    #[serde(default)]
    #[schemars(pattern(OWNER), extend("x-keel" = json!({ "options": USERS }), "x-ui" = json!({ "help": "hosting.database.hint.owner" })))]
    owner: Option<String>,
    #[serde(default = "local")]
    #[schemars(extend("x-keel" = json!({ "options": SERVERS }), "x-ui" = json!({ "help": "hosting.database.hint.server", "helpFrom": "serverHint" })))]
    server: String,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "switcher" })))]
    access: WithUser,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "options": logins::LOGIN_OPTIONS })))]
    existing: Option<Id>,
    #[serde(default)]
    #[schemars(length(min = 1, max = NAME_MAX), pattern(NAME), extend("x-ui" = json!({ "help": "hosting.database.hint.login" })))]
    login: Option<String>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "generate": true, "placeholder": "hosting.database.placeholder.password", "help": "hosting.database.hint.password" }), "minLength" = logins::PASSWORD_MIN, "maxLength" = logins::PASSWORD_MAX))]
    password: Option<Secret>,
    #[serde(default)]
    #[schemars(length(max = 32), extend("x-ui" = json!({ "control": "tags", "help": "hosting.database.hint.hosts" })))]
    hosts: Option<Vec<String>>,
    #[serde(default = "yes")]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "hosting.database.caption.read" })))]
    read: bool,
    #[serde(default = "yes")]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "hosting.database.caption.write", "beside": "read" })))]
    write: bool,
    #[serde(default = "yes")]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "hosting.database.caption.change", "beside": "read" })))]
    change: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Batch {
    #[schemars(length(min = 1))]
    pub(crate) ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Deleted {
    pub(crate) deleted: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Repair {
    id: Id,
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::User, READ)
        .owned::<database::Entity>()
        .ui(List::new("hosting.database.list.title")
            .search(["name"])
            .column(
                Column::new("name", ColumnType::Link)
                    .to(logins::LIST, [("database", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(Column::new("owner", ColumnType::Text))
            .column(Column::new("serverId", ColumnType::Text).filter_remote(SERVERS))
            .column(Column::new("version", ColumnType::Text))
            .column(Column::new("users", ColumnType::Number))
            .column(
                Column::new("sizeBytes", ColumnType::Bytes)
                    .sortable()
                    .total(Total::Sum),
            )
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        (database::STATE_PENDING, Tone::Neutral),
                        (database::STATE_ACTIVE, Tone::Success),
                        (database::STATE_ERROR, Tone::Danger),
                    ])
                    .filter_options([
                        database::STATE_PENDING,
                        database::STATE_ACTIVE,
                        database::STATE_ERROR,
                    ]),
            )
            .column(Column::new("error", ColumnType::Text).message())
            .column(
                Column::new("detail", ColumnType::Text)
                    .message()
                    .level(Level::Admin),
            )
            .column(
                Column::new("accountId", ColumnType::Text)
                    .level(Level::Reseller)
                    .filter_remote("keel.account.options"),
            )
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .params([("access", "new")])
                    .icon("plus"),
            )
            .action(
                Action::new("users", ActionRole::Button)
                    .screen(logins::LIST)
                    .params([("database", "$id")])
                    .icon("key"),
            )
            .action(
                Action::new("repair", ActionRole::Button)
                    .function(REPAIR)
                    .params([("id", "$id")])
                    .icon("wrench")
                    .hidden_if("state != 'error'"),
            )
            .action(
                Action::new("unassigned", ActionRole::Button)
                    .screen(UNASSIGNED)
                    .icon("inbox")
                    .count_from(UNASSIGNED_COUNT)
                    .hidden_if(NOT_ADMIN),
            )
            .action(
                Action::new("release", ActionRole::Group)
                    .function(RELEASE)
                    .icon("unlink")
                    .hidden_if(&format!(
                        "origin != '{}' || {NOT_ADMIN}",
                        database::ORIGIN_ADOPTED
                    ))
                    .confirm_with(ConfirmDetails {
                        destructive: false,
                        items: Some("name".to_owned()),
                        input: None,
                        ..ConfirmDetails::default()
                    }),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .hidden_if(&format!("origin == '{}'", database::ORIGIN_ADOPTED))
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["users", "repair", "release", "delete"])
            .empty("hosting.database.empty", Some("create"))
            .invalidate_on(["hosting.database.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Listing)
}

pub(crate) fn create() -> FunctionDef {
    function::<DatabaseCreate, database::Model>(CREATE)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<database::Entity>()
        .ui(Form::new("hosting.database.create.title")
            .read(DEFAULTS)
            .submit("hosting.database.create.submit")
            .page("main", ["name", "owner", "server"])
            .page(
                "user",
                [
                    "access", "existing", "login", "password", "hosts", "read", "write", "change",
                ],
            )
            .note_after("hosting.database.note.addresses")
            .note_if("access != 'none'")
            .field("server")
            .required_if("$mode == 'create'")
            .recompute(RECOMPUTE)
            .field("owner")
            .recompute(RECOMPUTE)
            .field("existing")
            .show_if("access == 'existing'")
            .required_if("access == 'existing'")
            .field("login")
            .show_if("access == 'new'")
            .required_if("access == 'new'")
            .field("password")
            .show_if("access == 'new'")
            .required_if("access == 'new'")
            .field("hosts")
            .show_if("access == 'new'")
            .field("read")
            .show_if("access != 'none'")
            .field("write")
            .show_if("access != 'none'")
            .field("change")
            .show_if("access != 'none'"))
        .handler(|call: Call<DatabaseCreate>| async move {
            let params = call.params();
            let tx = call.tx()?;
            let place = Place::held(&call, &params.server).await?;
            let name = params.name.clone();
            let max = place.database_max(DATABASE_MAX);
            let owner = owner_on(&call, &name, params.owner.as_deref(), max, &place).await?;
            let account = call.resolve_account(Some(owner.account)).await?;
            let rights = completed(keel_dbclient::api::Rights {
                read: params.read,
                write: params.write,
                change: params.change,
            });
            let fresh = match params.access {
                WithUser::New => Some(
                    Fresh::checked(
                        &call,
                        &place,
                        params.login.as_deref(),
                        Some(&owner.id.to_string()),
                        params.password.as_ref(),
                        params.hosts.as_deref(),
                    )
                    .await?
                    .0,
                ),
                _ => None,
            };
            limit::databases(&call, &account).await?;
            if fresh.is_some() {
                limit::logins(&call, &account).await?;
            }
            place.refuse_database(tx, &name).await?;
            refuse_taken(tx, &place.row.id, &name).await?;
            let now = call.require::<dyn Clock>()?.now();
            let row = database::ActiveModel {
                id: Set(Id::generate().to_string()),
                account_id: Set(account.to_string()),
                user_id: Set(owner.id.to_string()),
                server_id: Set(place.row.id.clone()),
                name: Set(name.clone()),
                owner_role: Set(place.owner_role(&name)),
                encoding: Set(None),
                size_bytes: Set(None),
                size_at: Set(None),
                origin: Set(database::ORIGIN_CREATED.to_owned()),
                state: Set(database::STATE_PENDING.to_owned()),
                error: Set(None),
                detail: Set(None),
                on_host: Set(None),
                undumped: Set(false),
                created_at: Set(now),
                updated_at: Set(now),
            }
            .insert(tx)
            .await
            .map_err(|error| taken_or(error, EXISTS, &name))?;
            let follow = match (params.access, fresh) {
                (WithUser::New, Some(fresh)) => {
                    let made = fresh.insert(tx, &place, &account, &owner.id, now).await?;
                    let id = made.id.clone();
                    logins::ask(tx, &id, &[Asked::of(&row.id, rights)]).await?;
                    Follow::New(id, fresh.password)
                }
                (WithUser::Existing, _) => {
                    let id = params.existing.ok_or_else(|| {
                        KeelError::validation(logins::CHOOSE_LOGIN).field("existing")
                    })?;
                    let held = logins::hold_for_grant(tx, &id, &account, &place.row.id).await?;
                    logins::ask(tx, &held.id, &[Asked::of(&row.id, rights)]).await?;
                    Follow::Existing(held.id)
                }
                _ => Follow::Alone,
            };
            let effects = Effects::of(&call)?;
            let id = row.id.clone();
            call.after_commit(move |ctx| async move {
                let made = effects.create_database(&ctx, &id, false).await;
                match follow {
                    Follow::Alone => made,
                    Follow::New(login, password) => {
                        if made.is_err() {
                            effects.never_made(&ctx, &login).await?;
                            return made;
                        }
                        effects
                            .create_login(&ctx, &login, Some(&password), false)
                            .await
                    }
                    Follow::Existing(login) => {
                        if made.is_err() {
                            effects.grant_unmade(&ctx, &login, &id).await?;
                            return made;
                        }
                        effects
                            .send_right(&ctx, &login, &id, login::usable, None)
                            .await
                    }
                }
            });
            Ok(row)
        })
}

enum Follow {
    Alone,
    New(String, Secret),
    Existing(String),
}

pub(crate) fn repair() -> FunctionDef {
    function::<Repair, database::Model>(REPAIR)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .key("id")
        .owned::<database::Entity>()
        .handler(|call: Call<Repair>| async move {
            let tx = call.tx()?;
            let row = database::Entity::find_by_id(call.params().id.to_string())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
            if database::dropping(&row) {
                return Err(
                    KeelError::conflict(database::DROPPING).param("name", row.name.as_str())
                );
            }
            if row.state != database::STATE_ERROR {
                return Err(KeelError::conflict(NOT_FAILED).param("name", row.name.as_str()));
            }
            let effects = Effects::of(&call)?;
            let id = row.id.clone();
            call.after_commit(
                move |ctx| async move { effects.create_database(&ctx, &id, true).await },
            );
            Ok(row)
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .key("ids")
        .owned::<database::Entity>()
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            refuse_adopted(tx, &ids).await?;
            let now = call.require::<dyn Clock>()?.now();
            let dropped = drop_rows(tx, database::Column::Id.is_in(ids), Some(now)).await?;
            let deleted = dropped.deleted;
            drop_after_commit(&call, dropped)?;
            Ok(Deleted { deleted })
        })
}

async fn refuse_adopted<C: ConnectionTrait>(db: &C, ids: &[String]) -> Result<()> {
    let adopted = database::Entity::find()
        .filter(database::Column::Id.is_in(ids.iter().cloned()))
        .filter(database::Column::Origin.eq(database::ORIGIN_ADOPTED))
        .order_by_asc(database::Column::Name)
        .one(db)
        .await?;
    match adopted {
        Some(row) => Err(KeelError::conflict(ADOPTED).param("name", row.name.as_str())),
        None => Ok(()),
    }
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::User, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let mut select = call.account_scope().apply(database::Entity::find());
            let server = query.scope.get(SCOPE_SERVER).and_then(Value::as_str);
            if let Some(server) = server {
                select = select.filter(database::Column::ServerId.eq(server));
            }
            let login = choices::scoped_login(&call, &query.scope).await?;
            select = select.filter(match &login {
                Some(login) => choices::owners_databases(call.db(), login).await?,
                None => database::ready(),
            });
            let limit = if query.values.is_empty() {
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select =
                        select.filter(Expr::col(database::Column::Name).ilike(pattern.as_str()));
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(database::Column::Id.gt(cursor.as_str()));
                }
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                select = select.filter(database::Column::Id.is_in(query.values.iter().cloned()));
                MAX_OPTIONS
            };
            let mut rows = select
                .order_by_asc(database::Column::Id)
                .limit(u64::from(limit) + 1)
                .all(call.db())
                .await?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            let narrowed = server.is_some() || login.is_some();
            let data = choices::database_choices(&call, rows, narrowed, login.as_ref()).await?;
            Ok(Choices {
                data,
                more,
                total: None,
            })
        })
}

pub(crate) async fn hold_rows<C: ConnectionTrait>(
    db: &C,
    filter: impl keel::sdk::sea_orm::sea_query::IntoCondition,
) -> Result<()> {
    database::Entity::find()
        .select_only()
        .column(database::Column::Id)
        .filter(filter.into_condition())
        .order_by_asc(database::Column::Name)
        .lock_exclusive()
        .into_tuple::<String>()
        .all(db)
        .await?;
    Ok(())
}

pub(crate) struct Dropped {
    pub(crate) deleted: u64,
    pub(crate) gone: Vec<Gone>,
    pub(crate) marked: Vec<String>,
}

pub(crate) async fn networked<C: ConnectionTrait>(
    db: &C,
    servers: impl IntoIterator<Item = String>,
) -> Result<BTreeSet<String>> {
    let ids: BTreeSet<String> = servers.into_iter().collect();
    if ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    Ok(server::Entity::find()
        .filter(server::Column::Id.is_in(ids))
        .filter(server::Column::Via.eq(VIA_NETWORK))
        .all(db)
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect())
}

pub(crate) async fn drop_rows<C: ConnectionTrait>(
    db: &C,
    filter: impl keel::sdk::sea_orm::sea_query::IntoCondition,
    marking: Option<DateTime<Utc>>,
) -> Result<Dropped> {
    let rows = database::Entity::find()
        .filter(filter.into_condition())
        .order_by_asc(database::Column::Name)
        .lock_exclusive()
        .all(db)
        .await?;
    let network = networked(db, rows.iter().map(|row| row.server_id.clone())).await?;
    let mut dropped = Dropped {
        deleted: 0,
        gone: Vec::new(),
        marked: Vec::new(),
    };
    let mut removed = Vec::new();
    for row in rows {
        if marking.is_some() && database::dropping(&row) {
            dropped.deleted += 1;
            continue;
        }
        if !database::sends_drop(&row) {
            removed.push(row.id);
            continue;
        }
        if marking.is_some() && network.contains(&row.server_id) {
            dropped.marked.push(row.id);
            continue;
        }
        let logins: Vec<String> = grant::Entity::find()
            .filter(grant::Column::DatabaseId.eq(row.id.as_str()))
            .all(db)
            .await?
            .into_iter()
            .map(|grant| grant.database_user_id)
            .collect();
        let grantees = if logins.is_empty() {
            Vec::new()
        } else {
            login::Entity::find()
                .filter(login::Column::Id.is_in(logins))
                .filter(login::Column::State.is_in([login::STATE_ACTIVE, login::STATE_SUSPENDED]))
                .filter(login::not_refused())
                .order_by_asc(login::Column::Name)
                .all(db)
                .await?
                .into_iter()
                .map(|login| login.name)
                .collect()
        };
        removed.push(row.id);
        dropped.gone.push(Gone {
            server: row.server_id,
            name: row.name,
            owner_role: row.owner_role,
            grantees,
        });
    }
    if !removed.is_empty() {
        dropped.deleted += database::Entity::delete_many()
            .filter(database::Column::Id.is_in(removed))
            .exec(db)
            .await?
            .rows_affected;
    }
    if let (Some(now), false) = (marking, dropped.marked.is_empty()) {
        dropped.deleted += database::Entity::update_many()
            .col_expr(
                database::Column::State,
                Expr::value(database::STATE_PENDING),
            )
            .col_expr(database::Column::Error, Expr::value(database::DROPPING))
            .col_expr(
                database::Column::Detail,
                Expr::value(Option::<String>::None),
            )
            .col_expr(database::Column::OnHost, Expr::value(Some(true)))
            .col_expr(database::Column::UpdatedAt, Expr::value(now))
            .filter(database::Column::Id.is_in(dropped.marked.iter().cloned()))
            .exec(db)
            .await?
            .rows_affected;
    }
    Ok(dropped)
}

pub(crate) fn drop_after_commit<P>(call: &Call<P>, dropped: Dropped) -> Result<()> {
    if dropped.gone.is_empty() && dropped.marked.is_empty() {
        return Ok(());
    }
    let effects = Effects::of(call)?;
    let Dropped { gone, marked, .. } = dropped;
    call.after_commit(move |ctx| async move {
        let late = effects.drop_databases(&ctx, &gone).await;
        effects.drop_marked_databases(&ctx, &marked).await?;
        late
    });
    Ok(())
}

async fn refuse_taken<C: ConnectionTrait>(db: &C, server: &str, name: &str) -> Result<()> {
    let taken = database::Entity::find()
        .filter(database::Column::ServerId.eq(server))
        .filter(database::Column::Name.eq(name))
        .one(db)
        .await?;
    match taken {
        Some(_) => Err(KeelError::conflict(EXISTS)
            .field("name")
            .param("name", name)),
        None => Ok(()),
    }
}

pub(crate) fn taken_or(error: DbErr, key: &str, name: &str) -> KeelError {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(_)) => {
            KeelError::conflict(key).field("name").param("name", name)
        }
        _ => error.into(),
    }
}
