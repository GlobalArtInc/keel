use std::collections::{BTreeMap, BTreeSet, HashMap};

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::Texts;
use keel_hosting_users::api::{HostingUser, HostingUsers};

use crate::databases::MANAGE;
use crate::grant::{self, ALL};
use crate::road::Engine;
use crate::server::{self, LOCAL, VIA_NETWORK};
use crate::{FEATURE, database, login, logins, servers};

pub(crate) const RECOMPUTE: &str = "hosting.database.recompute";
pub(crate) const SCOPE_SERVER: &str = "server";
const SCOPE_LOGIN: &str = "id";
const FIELD_SERVER: &str = "server";
const FIELD_OWNER: &str = "owner";
const FIELD_EXISTING: &str = "existing";
const FIELD_RIGHTS: &str = "rights";
const RIGHTS: [&str; 3] = ["read", "write", "change"];
const CHANGE: &str = "change";
const ROW_DATABASE: &str = "database";
const OWNED_HERE: &str = "hosting.database.hint.owned_here";
const OWNED_PANEL: &str = "hosting.database.hint.owned_panel";
const OWNED_BY: &str = "hosting.database.hint.owned_by";
const MAX_DATABASES: u64 = 200;
const MAX_LOGINS: u64 = 100;

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Changed {
    values: Map<String, Value>,
    changed: String,
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Narrowed {
    values: Map<String, Value>,
    options: BTreeMap<String, Vec<Choice>>,
}

pub(crate) async fn servers_of(
    db: &Db,
    ids: impl IntoIterator<Item = String>,
) -> Result<HashMap<String, server::Model>> {
    let ids: BTreeSet<String> = ids.into_iter().collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(server::Entity::find()
        .filter(server::Column::Id.is_in(ids))
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.id.clone(), row))
        .collect())
}

pub(crate) async fn owner_names<P>(
    call: &Call<P>,
    ids: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, String>> {
    let users = call.require::<dyn HostingUsers>()?;
    let ids: BTreeSet<&str> = ids.into_iter().collect();
    let mut names = HashMap::new();
    for id in ids {
        let Ok(parsed) = id.parse::<Id>() else {
            continue;
        };
        if let Some(user) = users.get(call.db(), &parsed).await? {
            names.insert(id.to_owned(), user.name);
        }
    }
    Ok(names)
}

pub(crate) async fn scoped_login<P>(
    call: &Call<P>,
    scope: &Map<String, Value>,
) -> Result<Option<login::Model>> {
    let Some(id) = scope.get(SCOPE_LOGIN).and_then(Value::as_str) else {
        return Ok(None);
    };
    Ok(call
        .account_scope()
        .apply(login::Entity::find())
        .filter(login::Column::Id.eq(id))
        .one(call.db())
        .await?)
}

pub(crate) async fn owners_databases(db: &Db, login: &login::Model) -> Result<Condition> {
    let granted: Vec<String> = grant::Entity::find()
        .filter(grant::Column::DatabaseUserId.eq(login.id.as_str()))
        .all(db)
        .await?
        .into_iter()
        .map(|grant| grant.database_id)
        .collect();
    Ok(Condition::all()
        .add(database::Column::ServerId.eq(login.server_id.as_str()))
        .add(database::Column::AccountId.eq(login.account_id.as_str()))
        .add(
            Condition::any()
                .add(database::Column::UserId.eq(login.user_id.as_str()))
                .add(database::Column::Id.is_in(granted)),
        ))
}

fn prefixed(server: Option<String>, ownership: Option<String>) -> Option<String> {
    match (server, ownership) {
        (Some(server), Some(ownership)) => Some(format!("{server} · {ownership}")),
        (server, ownership) => server.or(ownership),
    }
}

pub(crate) async fn database_choices<P>(
    call: &Call<P>,
    rows: Vec<database::Model>,
    narrowed: bool,
    login: Option<&login::Model>,
) -> Result<Vec<Choice>> {
    let complete: BTreeSet<String> = match login {
        Some(login) => logins::grants_of(call.db(), &login.id)
            .await?
            .into_iter()
            .filter(|grant| grant.rights() == ALL)
            .map(|grant| grant.database_id)
            .collect(),
        None => BTreeSet::new(),
    };
    let name = login.map(|login| login.name.as_str());
    let servers = servers_of(call.db(), rows.iter().map(|row| row.server_id.clone())).await?;
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    let mut choices = Vec::with_capacity(rows.len());
    for row in rows {
        let server = servers.get(&row.server_id);
        let postgresql = server.is_some_and(|server| {
            server.via == VIA_NETWORK && Engine::of(&server.kind) == Some(Engine::Postgresql)
        });
        let ownership = row
            .owner_role
            .as_deref()
            .filter(|_| postgresql)
            .map(|role| {
                let key = if name == Some(role) {
                    OWNED_HERE
                } else if database::owns_itself(&row) {
                    OWNED_PANEL
                } else {
                    OWNED_BY
                };
                servers::say(texts.as_ref(), lang, key, json!({ "role": role }))
            });
        let named = server
            .filter(|_| !narrowed && row.server_id != LOCAL)
            .map(|server| servers::shown_name(texts.as_ref(), lang, server));
        let foreign = postgresql && !database::owns_itself(&row);
        let owned =
            complete.contains(&row.id) && login.is_some_and(|login| logins::owns(login, &row));
        let mut choice = Choice::new(row.id, row.name);
        if let Some(hint) = prefixed(named, ownership) {
            choice = choice.hint(hint);
        }
        if owned {
            choice = choice.locked(RIGHTS);
        } else if foreign {
            choice = choice.locked([CHANGE]);
        }
        choices.push(choice);
    }
    Ok(choices)
}

pub(crate) async fn login_choices<P>(
    call: &Call<P>,
    rows: Vec<login::Model>,
    narrowed: bool,
) -> Result<Vec<Choice>> {
    let servers = servers_of(call.db(), rows.iter().map(|row| row.server_id.clone())).await?;
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    Ok(rows
        .into_iter()
        .map(|row| {
            let named = servers
                .get(&row.server_id)
                .filter(|_| !narrowed && row.server_id != LOCAL)
                .map(|server| servers::shown_name(texts.as_ref(), lang, server));
            let choice = Choice::new(row.id, row.name);
            match named {
                Some(named) => choice.hint(named),
                None => choice,
            }
        })
        .collect())
}

async fn owner_in_scope<P>(call: &Call<P>, value: &str) -> Result<Option<HostingUser>> {
    let users = call.require::<dyn HostingUsers>()?;
    let by_id = match value.parse::<Id>() {
        Ok(id) => users.get(call.db(), &id).await?,
        Err(_) => None,
    };
    let found = match by_id {
        Some(user) => Some(user),
        None => users.named(call.db(), value).await?,
    };
    match found {
        Some(user)
            if call
                .account_scope()
                .includes(call.db(), user.account)
                .await? =>
        {
            Ok(Some(user))
        }
        _ => Ok(None),
    }
}

async fn narrowed_to(
    call: &Call<Changed>,
    server: &str,
    owner: Option<&HostingUser>,
) -> Result<(Vec<database::Model>, Vec<login::Model>)> {
    let mut databases = call
        .account_scope()
        .apply(database::Entity::find())
        .filter(database::Column::ServerId.eq(server))
        .filter(database::Column::State.eq(database::STATE_ACTIVE))
        .filter(database::not_refused());
    let mut logins = call
        .account_scope()
        .apply(login::Entity::find())
        .filter(login::Column::ServerId.eq(server))
        .filter(login::Column::State.is_in([login::STATE_ACTIVE, login::STATE_SUSPENDED]))
        .filter(login::not_refused());
    if let Some(owner) = owner {
        databases = databases.filter(database::Column::UserId.eq(owner.id.to_string()));
        logins = logins.filter(login::Column::UserId.eq(owner.id.to_string()));
    }
    Ok((
        databases
            .order_by_asc(database::Column::Name)
            .limit(MAX_DATABASES)
            .all(call.db())
            .await?,
        logins
            .order_by_asc(login::Column::Name)
            .limit(MAX_LOGINS)
            .all(call.db())
            .await?,
    ))
}

fn still_offered(
    values: &Map<String, Value>,
    databases: &[database::Model],
    logins: &[login::Model],
) -> Map<String, Value> {
    let mut patch = Map::new();
    let chosen = values.get(FIELD_EXISTING).and_then(Value::as_str);
    if !chosen.is_some_and(|chosen| logins.iter().any(|login| login.id == chosen)) {
        patch.insert(FIELD_EXISTING.to_owned(), serde_json::Value::Null);
    }
    let rights: Vec<&Value> = values
        .get(FIELD_RIGHTS)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|row| {
            row.get(ROW_DATABASE)
                .and_then(Value::as_str)
                .is_some_and(|id| databases.iter().any(|database| database.id == id))
        })
        .collect();
    patch.insert(FIELD_RIGHTS.to_owned(), json!(rights));
    patch
}

pub(crate) fn recompute() -> FunctionDef {
    function::<Changed, Narrowed>(RECOMPUTE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::User, MANAGE)
        .feature(FEATURE)
        .unowned()
        .handler(|call: Call<Changed>| async move {
            let params = call.params();
            if params.changed != FIELD_SERVER && params.changed != FIELD_OWNER {
                return Ok(Narrowed::default());
            }
            let text = |field: &str| {
                params
                    .values
                    .get(field)
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
            };
            let server = text(FIELD_SERVER).unwrap_or(LOCAL);
            let (databases, logins) = match text(FIELD_OWNER) {
                Some(value) => match owner_in_scope(&call, value).await? {
                    Some(owner) => narrowed_to(&call, server, Some(&owner)).await?,
                    None => (Vec::new(), Vec::new()),
                },
                None => narrowed_to(&call, server, None).await?,
            };
            Ok(Narrowed {
                values: still_offered(&params.values, &databases, &logins),
                options: BTreeMap::from([
                    (
                        FIELD_EXISTING.to_owned(),
                        login_choices(&call, logins, true).await?,
                    ),
                    (
                        FIELD_RIGHTS.to_owned(),
                        database_choices(&call, databases, true, None).await?,
                    ),
                ]),
            })
        })
}
