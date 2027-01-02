use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::{StreamExt, stream};
use keel::sdk::sea_orm::sea_query::{Expr, OnConflict};
use keel::sdk::sea_orm::{
    ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use keel::sdk::serde_json;
use keel::sdk::system::{LimitSource, SecretCipher, Texts};
use keel::types::list::{FilterOp, FilterValue};
use keel_dbclient::api::{Database, DbClient, Login};
use keel_host::api::{HostExecutor, Origin};
use keel_hosting_users::api::{HostingUser, HostingUsers};

use crate::component::servers_off;
use crate::databases::USERS;
use crate::host::Effects;
use crate::names::OWNER;
use crate::place::{Place, refuse_resting};
use crate::road::Ways;
use crate::server::{self, LOCAL, VIA_AGENT};
use crate::servers::{self, Own};
use crate::survey::{self, bounded, detail_of, valid_name};
use crate::{DATABASE_LIMIT, LOGIN_LIMIT, PRODUCT, choices, database, grant, limit, login};

pub(crate) const LIST: &str = "hosting.database.unassigned.list";
pub(crate) const COUNT: &str = "hosting.database.unassigned.count";
pub(crate) const ADOPT: &str = "hosting.database.adopt";
const NAME_OPTIONS: &str = "hosting.database.unassigned.options";
const MAX_OPTIONS: u32 = 100;
const SERVER_OPTIONS: &str = "hosting.database.server.options";
const REASON_TAKEN: &str = "hosting.database.adopt.reason.taken";
const REASON_OWN: &str = "hosting.database.adopt.reason.own";
const REASON_GONE: &str = "hosting.database.adopt.reason.gone";
const REASON_HIDDEN: &str = "hosting.database.adopt.reason.hidden";
const REASON_NAME: &str = "hosting.database.adopt.reason.name";
const REASON_LOCAL: &str = "hosting.database.adopt.reason.local";
const REASON_LEFT: &str = "hosting.database.adopt.reason.left";
const REASON_FOREIGN: &str = "hosting.database.adopt.reason.foreign";
const REASON_OWNER_FOREIGN: &str = "hosting.database.adopt.reason.owner_foreign";
const REASON_OTHER_DATABASE: &str = "hosting.database.adopt.reason.other_database";
const REASON_MEMBER: &str = "hosting.database.adopt.reason.member";
const REASON_UNALTERABLE: &str = "hosting.database.adopt.reason.unalterable";
const NOTICE_REFUSED: &str = "hosting.database.adopt.notice.refused";
const NOTICE_REFUSED_LOGIN: &str = "hosting.database.adopt.notice.refused_login";
const NOTICE_OVER_DATABASES: &str = "hosting.database.adopt.notice.over_databases";
const NOTICE_OVER_LOGINS: &str = "hosting.database.adopt.notice.over_logins";
const NOTE_FAILED: &str = "hosting.database.unassigned.note.failed";
const NOTE_LOGINS: &str = "hosting.database.unassigned.note.logins";
const ERROR_LOCAL: &str = "hosting.database.adopt.error.local";
const ERROR_CHOOSE: &str = "hosting.database.error.owner";
const ERROR_CHANGED: &str = "hosting.database.server.error.changed";
const ERROR_MOVED: &str = "hosting.database.server.error.moved";
const ERROR_AGENT: &str = "hosting.database.server.error.agent";
const ERROR_UNKNOWN: &str = "keel.error.list.not_filterable";
const ERROR_OP: &str = "keel.error.list.list_value_op";
const OUT_OF_SERVICE: &str = "hosting.user.error.out_of_service";
const LIST_WAIT: Duration = Duration::from_secs(8);
const HEADING: &str = "hosting.database.unassigned.list.heading";
const NOTE_ABOUT: &str = "hosting.database.unassigned.note.about";
const ERROR_ONE_SERVER: &str = "hosting.database.error.one_server";
const ERROR_REQUIRED: &str = "keel.schema.required";
const ADOPT_WAIT: Duration = Duration::from_secs(4);
const LIST_AT_ONCE: usize = 4;
const ID_MAX: usize = 64;
const MAX_NAMES: usize = 200;
const NAMED_LOGINS: usize = 20;
const SERVER_ID: &str = "serverId";
const NAME: &str = "name";
const OWNER_KEY: &str = "owner";
const ENCODING: &str = "encoding";
const SIZE: &str = "sizeBytes";

#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingDatabaseUnassigned",
    rename_all = "camelCase"
)]
struct Unassigned {
    id: String,
    server_id: String,
    name: String,
    owner: Option<String>,
    size_bytes: Option<u64>,
    encoding: Option<String>,
    take_over: bool,
    reason: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Adopt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = ID_MAX), extend("x-keel" = json!({ "options": SERVER_OPTIONS })))]
    server: Option<String>,
    #[schemars(length(min = 1, max = MAX_NAMES), extend("x-keel" = json!({ "options": NAME_OPTIONS }), "x-ui" = json!({ "control": "select" })))]
    names: Vec<String>,
    #[schemars(pattern(OWNER), extend("x-keel" = json!({ "options": USERS }), "x-ui" = json!({ "help": "hosting.database.adopt.hint.owner" })))]
    owner: String,
    #[serde(default)]
    logins: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    found: Option<Found>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Found {
    seen: DateTime<Utc>,
    identity: Option<String>,
    databases: Vec<Seen>,
    logins: Vec<SeenLogin>,
    owned: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Seen {
    name: String,
    owner: Option<String>,
    encoding: Option<String>,
    size_bytes: Option<u64>,
    open: bool,
    reserved: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct SeenLogin {
    name: String,
    usable: bool,
    alone: bool,
    alterable: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingDatabaseAdopted",
    rename_all = "camelCase"
)]
struct Adopted {
    adopted: Vec<String>,
    refused: Vec<Refusal>,
    logins: Vec<String>,
    refused_logins: Vec<Refusal>,
    over_limit: Vec<Over>,
    #[schemars(extend("x-ui" = json!({ "notice": true })))]
    notices: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingDatabaseRefusal")]
struct Refusal {
    name: String,
    reason: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    params: BTreeMap<String, String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingDatabaseOverLimit")]
struct Over {
    limit: String,
    max: u64,
    kept: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingDatabaseUnassignedCount"
)]
struct Counted {
    count: Option<i64>,
}

struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Unassigned;

    async fn fetch(&self, call: &Call<ListQuery>, _spec: &ListSpec) -> Result<Page<Unassigned>> {
        let query = call.params();
        let wanted = wanted_servers(query)?;
        let Gathered {
            servers,
            rows,
            mut notes,
            heard,
        } = gathered(call, wanted.as_ref()).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        if let Some(here) = servers.iter().find(|row| row.via == VIA_AGENT && heard) {
            let logins = left_logins(call, here).await?;
            if !logins.is_empty() {
                notes.push(servers::say(
                    texts.as_ref(),
                    lang,
                    NOTE_LOGINS,
                    json!({
                        "name": servers::shown_name(texts.as_ref(), lang, here),
                        "logins": shortened(&logins),
                    }),
                ));
            }
        }
        let reason = |key: &str| servers::say(texts.as_ref(), lang, key, json!({}));
        let mut rows = filtered(rows, query)?;
        sort(&mut rows, query);
        let total = rows.len() as u64;
        let size = query.page_size.max(1) as usize;
        let skip = (query.page.max(1) as usize - 1).saturating_mul(size);
        let heading = sole_server(&rows).map(|server| {
            let name = servers
                .iter()
                .find(|row| row.id == server)
                .map(|row| servers::shown_name(texts.as_ref(), lang, row))
                .unwrap_or_default();
            servers::say(texts.as_ref(), lang, HEADING, json!({ "server": name }))
        });
        if !rows.is_empty() {
            notes.insert(0, reason(NOTE_ABOUT));
        }
        let data = rows.into_iter().skip(skip).take(size).collect();
        let page = Page::new(data, total).notes(notes);
        Ok(match heading {
            Some(heading) => page.heading(heading),
            None => page,
        })
    }
}

struct Gathered {
    servers: Vec<server::Model>,
    rows: Vec<Unassigned>,
    notes: Vec<String>,
    heard: bool,
}

struct Answer {
    databases: Vec<Database>,
    ours: HashSet<String>,
}

async fn gathered<P>(call: &Call<P>, wanted: Option<&BTreeSet<String>>) -> Result<Gathered> {
    let db = call.db();
    let parts = call.require::<dyn Components>()?;
    let servers = server::Entity::find()
        .filter(server::Column::Id.is_not_in(servers_off(parts.as_ref(), db).await?))
        .order_by_asc(server::Column::Name)
        .all(db)
        .await?;
    let own = servers::own(db).await?;
    let kept: Vec<(String, String)> = database::Entity::find()
        .select_only()
        .column(database::Column::ServerId)
        .column(database::Column::Name)
        .into_tuple()
        .all(db)
        .await?;
    let taken: HashSet<&str> = kept.iter().map(|(_, name)| name.as_str()).collect();
    let ways = Ways::of(call)?;
    let origin = Origin::new(PRODUCT, call.principal(), call.request_id());
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    let reason = |key: &str| servers::say(texts.as_ref(), lang, key, json!({}));
    let mut rows = Vec::new();
    let mut notes = Vec::new();
    let mut heard = false;
    let asked: Vec<_> = servers
        .iter()
        .filter(|row| wanted.is_none_or(|wanted| wanted.contains(&row.id)))
        .map(|row| {
            let answer = found_on(&ways, row, origin.clone());
            async move { (row, answer.await) }
        })
        .collect();
    let answers: Vec<_> = stream::iter(asked).buffered(LIST_AT_ONCE).collect().await;
    for (row, answer) in answers {
        let Answer { databases, ours } = match answer {
            Ok(answer) => answer,
            Err(failure) if wanted.is_none() && row.via == VIA_AGENT => {
                tracing::debug!(
                    detail = detail_of(&failure),
                    "this server offered no databases to show"
                );
                continue;
            }
            Err(failure) => {
                notes.push(servers::say(
                    texts.as_ref(),
                    lang,
                    NOTE_FAILED,
                    json!({
                        "name": servers::shown_name(texts.as_ref(), lang, row),
                        "detail": detail_of(&failure),
                    }),
                ));
                continue;
            }
        };
        heard |= row.via == VIA_AGENT;
        let here: HashSet<&str> = kept
            .iter()
            .filter(|(server, _)| *server == row.id)
            .map(|(_, name)| name.as_str())
            .collect();
        for database in loose(&Place::of(row.clone())?, &own, &here, databases) {
            let refusal = if ours.contains(&database.name) {
                Some(REASON_LEFT)
            } else if row.via == VIA_AGENT {
                Some(REASON_LOCAL)
            } else if !valid_name(&database.name) {
                Some(REASON_NAME)
            } else if !database.accepts_connections {
                Some(REASON_HIDDEN)
            } else if taken.contains(database.name.as_str()) {
                Some(REASON_TAKEN)
            } else {
                None
            };
            rows.push(Unassigned {
                id: format!("{}/{}", row.id, database.name),
                server_id: row.id.clone(),
                owner: database.owner,
                size_bytes: database.size_bytes,
                encoding: database.encoding,
                take_over: refusal.is_none(),
                reason: refusal.map(reason),
                name: database.name,
            });
        }
    }
    Ok(Gathered {
        servers,
        rows,
        notes,
        heard,
    })
}

async fn left_logins<P>(call: &Call<P>, here: &server::Model) -> Result<Vec<String>> {
    let host = call.require::<dyn HostExecutor>()?;
    let origin = Origin::new(PRODUCT, call.principal(), call.request_id());
    let listed = match bounded(LIST_WAIT, survey::agent_logins(host.as_ref(), origin)).await {
        Ok(listed) => listed,
        Err(unread) => {
            tracing::warn!(
                error = unread.key(),
                detail = detail_of(&unread),
                "the database users of this server were not listed, so none left behind is named"
            );
            return Ok(Vec::new());
        }
    };
    let kept: Vec<String> = login::Entity::find()
        .select_only()
        .column(login::Column::Name)
        .filter(login::Column::ServerId.eq(here.id.as_str()))
        .into_tuple()
        .all(call.db())
        .await?;
    Ok(listed.there().filter(|name| !kept.contains(name)).collect())
}

fn shortened(names: &[String]) -> String {
    let shown = names
        .iter()
        .take(NAMED_LOGINS)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > NAMED_LOGINS {
        format!("{shown}, …")
    } else {
        shown
    }
}

async fn offered(call: &Call<OptionsQuery>) -> Result<Choices> {
    let query = call.params();
    if !query.values.is_empty() {
        let data = named(call, &query.values).await?;
        return Ok(Choices {
            data,
            more: false,
            total: None,
        });
    }
    if split_server(&query.search).0.is_some() {
        let data = named(call, std::slice::from_ref(&query.search)).await?;
        return Ok(Choices {
            data,
            more: false,
            total: None,
        });
    }
    let Gathered {
        servers,
        mut rows,
        notes,
        ..
    } = gathered(call, None).await?;
    for note in notes {
        tracing::warn!(note, "a database server offered no databases to take over");
    }
    let needle = query.search.to_lowercase();
    rows.retain(|row| {
        row.take_over
            && row.name.to_lowercase().contains(&needle)
            && query.cursor.as_ref().is_none_or(|cursor| row.id > *cursor)
    });
    rows.sort_by(|left, right| left.id.cmp(&right.id));
    let limit = query.limit.clamp(1, MAX_OPTIONS) as usize;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    let data = rows
        .into_iter()
        .map(
            |row| match servers.iter().find(|server| server.id == row.server_id) {
                Some(server) => {
                    let server = servers::shown_name(texts.as_ref(), lang, server);
                    choice_of(row.id, &row.name, &server)
                }
                None => Choice::new(row.id, row.name),
            },
        )
        .collect();
    Ok(Choices {
        data,
        more,
        total: None,
    })
}

async fn named<P>(call: &Call<P>, keys: &[String]) -> Result<Vec<Choice>> {
    let parts: Vec<(&str, &str, &str)> = keys
        .iter()
        .filter_map(|key| match split_server(key) {
            (Some(server), name) if valid_name(name) => Some((key.as_str(), server, name)),
            _ => None,
        })
        .collect();
    let ids = parts.iter().map(|(_, server, _)| (*server).to_owned());
    let servers = choices::servers_of(call.db(), ids).await?;
    let components = call.require::<dyn Components>()?;
    let off = servers_off(components.as_ref(), call.db()).await?;
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    Ok(parts
        .into_iter()
        .filter_map(|(key, server, name)| {
            let server = servers
                .get(server)
                .filter(|row| row.via != VIA_AGENT && !off.contains(&row.id))?;
            let server = servers::shown_name(texts.as_ref(), lang, server);
            Some(choice_of(key, name, &server))
        })
        .collect())
}

fn choice_of(key: impl Into<String>, name: &str, server: &str) -> Choice {
    Choice::new(key.into(), format!("{name} · {server}"))
}

fn sole_server(rows: &[Unassigned]) -> Option<String> {
    let first = rows.first()?.server_id.as_str();
    rows.iter()
        .all(|row| row.server_id == first)
        .then(|| first.to_owned())
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Unassigned>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .ui(List::new("hosting.database.unassigned.list.title")
            .search([NAME, OWNER_KEY])
            .column(Column::new(NAME, ColumnType::Text).sortable().primary())
            .column(Column::new(OWNER_KEY, ColumnType::Text).sortable())
            .column(
                Column::new(SIZE, ColumnType::Bytes)
                    .sortable()
                    .total(Total::Sum),
            )
            .column(Column::new(ENCODING, ColumnType::Text))
            .column(
                Column::new(SERVER_ID, ColumnType::Text)
                    .sortable()
                    .filter_remote(SERVER_OPTIONS),
            )
            .column(Column::new("reason", ColumnType::Text))
            .action(
                Action::new("adopt", ActionRole::Button)
                    .screen(ADOPT)
                    .params([("names", "$selected"), ("logins", "true")])
                    .icon("inbox"),
            )
            .fixed_if("takeOver == false")
            .empty("hosting.database.unassigned.empty", None)
            .invalidate_on(["hosting.database.*"]))
        .default_sort(NAME, SortDir::Asc)
        .source(Listing)
}

pub(crate) fn adopt() -> FunctionDef {
    function::<Adopt, Adopted>(ADOPT)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new("hosting.database.adopt.title")
            .submit("hosting.database.adopt.submit")
            .submit_icon("inbox")
            .page("main", ["names", "owner", "logins"])
            .note("hosting.database.adopt.note"))
        .handler(|call: Call<Adopt>| async move { adopted(&call).await })
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(NAME_OPTIONS)
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move { offered(&call).await })
}

fn split_server(key: &str) -> (Option<&str>, &str) {
    match key.split_once('/') {
        Some((server, name)) if server == LOCAL || server.parse::<Id>().is_ok() => {
            (Some(server), name)
        }
        _ => (None, key),
    }
}

fn of_one_server(given: Option<&str>, keys: &[String]) -> Result<(String, Vec<String>)> {
    let mut server = given.map(str::to_owned);
    let mut names = Vec::with_capacity(keys.len());
    for key in keys {
        let (named, name) = split_server(key);
        if let Some(named) = named
            && server.get_or_insert_with(|| named.to_owned()) != named
        {
            return Err(KeelError::validation(ERROR_ONE_SERVER).field("names"));
        }
        names.push(name.to_owned());
    }
    let server = server.ok_or_else(|| KeelError::validation(ERROR_REQUIRED).field("server"))?;
    Ok((server, names))
}

pub(crate) async fn probe_adopt(call: Call<Value>) -> Result<Before> {
    let given: Adopt = serde_json::from_value(call.params().clone())?;
    if given.found.is_some() {
        return Err(servers::forged());
    }
    let (server, names) = of_one_server(given.server.as_deref(), &given.names)?;
    let row = server::Entity::find_by_id(server.as_str())
        .one(call.db())
        .await?
        .ok_or_else(servers::missing)?;
    if row.via == VIA_AGENT {
        return Err(KeelError::forbidden(ERROR_LOCAL).field("server"));
    }
    refuse_resting(&call, call.db(), &row).await?;
    let target = servers::target(&row, call.require::<dyn SecretCipher>()?.as_ref())?;
    let client = call.require::<dyn DbClient>()?;
    let wanted: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    let (probe, databases, logins) = bounded(ADOPT_WAIT, async {
        let probe = client.probe(&target).await?;
        let databases = client.databases(&target).await?;
        let logins = if given.logins {
            client.logins(&target).await?
        } else {
            Vec::new()
        };
        Ok((probe, databases, logins))
    })
    .await
    .map_err(|failure| failure.field("server"))?;
    if probe.agent_journal {
        return Err(KeelError::validation(ERROR_AGENT).field("server"));
    }
    let holders: BTreeSet<String> = databases
        .iter()
        .filter(|database| wanted.contains(database.name.as_str()))
        .filter_map(|database| database.owner.clone())
        .collect();
    let mut owned: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for database in &databases {
        if let Some(owner) = &database.owner
            && holders.contains(owner)
        {
            owned
                .entry(owner.clone())
                .or_default()
                .insert(database.name.clone());
        }
    }
    let databases: Vec<Seen> = databases
        .into_iter()
        .filter(|database| wanted.contains(database.name.as_str()))
        .map(seen)
        .collect();
    let logins: Vec<SeenLogin> = logins
        .into_iter()
        .filter(|login| holders.contains(&login.name))
        .map(seen_login)
        .collect();
    let found = Found {
        seen: row.updated_at,
        identity: probe.identity,
        databases,
        logins,
        owned,
    };
    Ok(Before::Enrich(
        json!({ "server": server, "names": names, "found": found }),
    ))
}

async fn adopted(call: &Call<Adopt>) -> Result<Adopted> {
    let params = call.params();
    let found = params.found.clone().ok_or_else(servers::unchecked)?;
    let tx = call.tx()?;
    let owner = chosen(call, &params.owner).await?;
    let account = owner.account.to_string();
    limit::serialise(tx, &account).await?;
    if params.logins && !Effects::of(call)?.in_service(tx, &account).await? {
        return Err(KeelError::validation(OUT_OF_SERVICE)
            .field("owner")
            .param("name", owner.name.as_str()));
    }
    let server = params.server.as_deref().ok_or_else(servers::unchecked)?;
    let row = server::Entity::find_by_id(server)
        .lock_shared()
        .one(tx)
        .await?
        .ok_or_else(servers::missing)?;
    if row.via == VIA_AGENT {
        return Err(KeelError::forbidden(ERROR_LOCAL).field("server"));
    }
    server::refuse_leaving(&row).map_err(|refused| refused.field("server"))?;
    refuse_resting(call, tx, &row).await?;
    if row.updated_at != found.seen {
        return Err(KeelError::conflict(ERROR_CHANGED).param("name", row.name.as_str()));
    }
    if let (Some(stored), Some(seen)) = (row.identity.as_deref(), found.identity.as_deref())
        && stored != seen
    {
        return Err(KeelError::conflict(ERROR_MOVED)
            .field("server")
            .param("detail", "the identity of the server changed"));
    }
    let own = servers::own(tx).await?;
    let place = Place::of(row.clone())?;
    let now = call.require::<dyn Clock>()?.now();
    let seen: BTreeMap<&str, &Seen> = found
        .databases
        .iter()
        .map(|database| (database.name.as_str(), database))
        .collect();
    let names: BTreeSet<&str> = params.names.iter().map(String::as_str).collect();
    let mut answer = Adopted {
        adopted: Vec::new(),
        refused: Vec::new(),
        logins: Vec::new(),
        refused_logins: Vec::new(),
        over_limit: Vec::new(),
        notices: Vec::new(),
    };
    let mut open: Vec<(&str, &Seen)> = Vec::new();
    for name in names {
        let checked = if !valid_name(name) {
            Err(REASON_NAME)
        } else if place.own_database(&own, name) {
            Err(REASON_OWN)
        } else {
            match seen.get(name) {
                None => Err(REASON_GONE),
                Some(database)
                    if database.reserved
                        || !database.open
                        || place.reserved_database(&own, name) =>
                {
                    Err(REASON_HIDDEN)
                }
                Some(database) => Ok(*database),
            }
        };
        match checked {
            Ok(database) => open.push((name, database)),
            Err(reason) => answer.refused.push(refusal_of(name, reason)),
        }
    }
    for (name, _) in &open {
        limit::hold_name(tx, limit::DATABASE_NAME, &row.id, name).await?;
    }
    let roles: BTreeSet<&str> = open
        .iter()
        .filter_map(|(_, held)| held.owner.as_deref())
        .collect();
    for role in &roles {
        limit::hold_name(tx, limit::LOGIN_NAME, &row.id, role).await?;
    }
    let mut foreign: HashSet<String> = login::Entity::find()
        .select_only()
        .column(login::Column::Name)
        .filter(login::Column::ServerId.eq(row.id.as_str()))
        .filter(login::Column::AccountId.ne(account.as_str()))
        .filter(login::Column::Name.is_in(roles.iter().copied()))
        .filter(login::not_refused())
        .into_tuple::<String>()
        .all(tx)
        .await?
        .into_iter()
        .collect();
    foreign.extend(
        database::Entity::find()
            .select_only()
            .column(database::Column::OwnerRole)
            .filter(database::Column::ServerId.eq(row.id.as_str()))
            .filter(database::Column::AccountId.ne(account.as_str()))
            .filter(database::Column::OwnerRole.is_in(roles))
            .filter(database::not_refused())
            .into_tuple::<Option<String>>()
            .all(tx)
            .await?
            .into_iter()
            .flatten(),
    );
    let mut owners: BTreeSet<String> = BTreeSet::new();
    for (name, held) in open {
        if let Some(role) = held.owner.as_ref().filter(|role| foreign.contains(*role)) {
            answer
                .refused
                .push(refusal_of(name, REASON_OWNER_FOREIGN).with("owner", role));
            continue;
        }
        let inserted = database::Entity::insert(database::ActiveModel {
            id: Set(Id::generate().to_string()),
            account_id: Set(account.clone()),
            user_id: Set(owner.id.to_string()),
            server_id: Set(row.id.clone()),
            name: Set(name.to_owned()),
            state: Set(database::STATE_ACTIVE.to_owned()),
            error: Set(None),
            detail: Set(None),
            on_host: Set(Some(true)),
            undumped: Set(false),
            owner_role: Set(held.owner.clone()),
            encoding: Set(held.encoding.clone()),
            size_bytes: Set(held.size_bytes.and_then(|size| i64::try_from(size).ok())),
            size_at: Set(held.size_bytes.map(|_| now)),
            origin: Set(database::ORIGIN_ADOPTED.to_owned()),
            leaving: Set(false),
            created_at: Set(now),
            updated_at: Set(now),
        })
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(tx)
        .await?;
        if inserted == 0 {
            answer.refused.push(refusal_of(name, REASON_TAKEN));
            continue;
        }
        answer.adopted.push(name.to_owned());
        if let Some(role) = &held.owner {
            owners.insert(role.clone());
        }
    }
    if params.logins {
        let service = row.login.as_deref().unwrap_or_default();
        let rows = owned_rows(tx, &row.id, &account, &owners).await?;
        for role in &owners {
            let refusal = if !valid_name(role) {
                Some(refusal_of(role, REASON_NAME))
            } else if place.own_role(&own, role) {
                Some(refusal_of(role, REASON_OWN))
            } else {
                match found.logins.iter().find(|login| login.name == *role) {
                    Some(login) if login.usable && !place.reserved_login(&own, role) => {
                        if !login.alone {
                            Some(refusal_of(role, REASON_MEMBER))
                        } else if !login.alterable {
                            Some(
                                refusal_of(role, REASON_UNALTERABLE)
                                    .with("owner", role)
                                    .with("login", service),
                            )
                        } else {
                            outside(tx, &row.id, &account, found.owned.get(role))
                                .await?
                                .map(|database| {
                                    refusal_of(role, REASON_OTHER_DATABASE)
                                        .with("database", &database)
                                })
                        }
                    }
                    _ => Some(refusal_of(role, REASON_HIDDEN)),
                }
            };
            if let Some(refusal) = refusal {
                answer.refused_logins.push(refusal);
                continue;
            }
            match login_of(tx, &row.id, role, &owner, &account, now).await? {
                Ok(login) => {
                    let reached = found.owned.get(role).ok_or_else(servers::unchecked)?;
                    for base in rows.iter().filter(|base| {
                        base.owner_role.as_ref() == Some(role) && reached.contains(&base.name)
                    }) {
                        grant::Entity::insert(grant::ActiveModel {
                            database_user_id: Set(login.clone()),
                            database_id: Set(base.id.clone()),
                            can_read: Set(true),
                            can_write: Set(true),
                            can_change: Set(true),
                            state: Set(grant::STATE_ACTIVE.to_owned()),
                            error: Set(None),
                            detail: Set(None),
                        })
                        .on_conflict(OnConflict::new().do_nothing().to_owned())
                        .exec_without_returning(tx)
                        .await?;
                    }
                    answer.logins.push(role.clone());
                }
                Err(reason) => answer.refused_logins.push(refusal_of(role, reason)),
            }
        }
    }
    let limits = call.require::<dyn LimitSource>()?;
    if !answer.adopted.is_empty() {
        let kept = database::Entity::find()
            .filter(database::Column::AccountId.eq(account.as_str()))
            .count(tx)
            .await?;
        if let Some(over) = over(limits.as_ref(), DATABASE_LIMIT, owner.account, kept, tx).await? {
            answer.over_limit.push(over);
        }
    }
    if !answer.logins.is_empty() {
        let kept = login::Entity::find()
            .filter(login::Column::AccountId.eq(account.as_str()))
            .count(tx)
            .await?;
        if let Some(over) = over(limits.as_ref(), LOGIN_LIMIT, owner.account, kept, tx).await? {
            answer.over_limit.push(over);
        }
    }
    let texts = call.require::<dyn Texts>()?;
    answer.notices = notices(texts.as_ref(), call.principal().lang.as_str(), &answer);
    let taken = i32::try_from(answer.adopted.len()).unwrap_or(i32::MAX);
    if taken > 0 {
        let server = row.id;
        call.after_commit(move |ctx| async move { correct(ctx.db()?, &server, -taken).await });
    }
    Ok(answer)
}

fn notices(texts: &dyn Texts, lang: &str, answer: &Adopted) -> Vec<String> {
    let refused = |key: &str, refusal: &Refusal| {
        let mut params = json!(refusal.params);
        params["name"] = json!(refusal.name);
        params["reason"] = json!(refusal.reason);
        servers::say(texts, lang, key, params)
    };
    let databases = answer
        .refused
        .iter()
        .map(|refusal| refused(NOTICE_REFUSED, refusal));
    let logins = answer
        .refused_logins
        .iter()
        .map(|refusal| refused(NOTICE_REFUSED_LOGIN, refusal));
    let limits = answer.over_limit.iter().map(|over| {
        let key = if over.limit == LOGIN_LIMIT {
            NOTICE_OVER_LOGINS
        } else {
            NOTICE_OVER_DATABASES
        };
        let params = json!({ "kept": over.kept, "max": over.max });
        servers::say(texts, lang, key, params)
    });
    databases.chain(logins).chain(limits).collect()
}

async fn outside(
    tx: &Db,
    server: &str,
    account: &str,
    owned: Option<&BTreeSet<String>>,
) -> Result<Option<String>> {
    let Some(owned) = owned else {
        return Err(servers::unchecked());
    };
    let kept: HashSet<String> = database::Entity::find()
        .select_only()
        .column(database::Column::Name)
        .filter(database::Column::ServerId.eq(server))
        .filter(database::Column::AccountId.eq(account))
        .filter(database::Column::OnHost.eq(true))
        .into_tuple::<String>()
        .all(tx)
        .await?
        .into_iter()
        .collect();
    Ok(owned.iter().find(|name| !kept.contains(*name)).cloned())
}

async fn owned_rows(
    tx: &Db,
    server: &str,
    account: &str,
    roles: &BTreeSet<String>,
) -> Result<Vec<database::Model>> {
    Ok(database::Entity::find()
        .filter(database::Column::ServerId.eq(server))
        .filter(database::Column::AccountId.eq(account))
        .filter(database::Column::OwnerRole.is_in(roles.iter().map(String::as_str)))
        .filter(database::Column::OnHost.eq(true))
        .order_by_asc(database::Column::Name)
        .lock_shared()
        .all(tx)
        .await?)
}

async fn login_of(
    tx: &Db,
    server: &str,
    role: &str,
    owner: &HostingUser,
    account: &str,
    now: DateTime<Utc>,
) -> Result<std::result::Result<String, &'static str>> {
    let existing = login::Entity::find()
        .filter(login::Column::ServerId.eq(server))
        .filter(login::Column::Name.eq(role))
        .lock_shared()
        .one(tx)
        .await?;
    if let Some(existing) = existing {
        return Ok(
            if existing.account_id == account && login::usable(&existing) {
                Ok(existing.id)
            } else {
                Err(REASON_FOREIGN)
            },
        );
    }
    let id = Id::generate().to_string();
    let inserted = login::Entity::insert(login::ActiveModel {
        id: Set(id.clone()),
        account_id: Set(account.to_owned()),
        user_id: Set(owner.id.to_string()),
        server_id: Set(server.to_owned()),
        name: Set(role.to_owned()),
        state: Set(login::STATE_ACTIVE.to_owned()),
        error: Set(None),
        detail: Set(None),
        on_host: Set(Some(true)),
        behind: Set(false),
        uncompared: Set(false),
        kept_method: Set(None),
        kept_secret_enc: Set(None),
        hosts: Set(Vec::new()),
        origin: Set(login::ORIGIN_ADOPTED.to_owned()),
        leaving: Set(false),
        created_at: Set(now),
        updated_at: Set(now),
    })
    .on_conflict(OnConflict::new().do_nothing().to_owned())
    .exec_without_returning(tx)
    .await?;
    Ok(if inserted == 0 {
        Err(REASON_TAKEN)
    } else {
        Ok(id)
    })
}

async fn over(
    limits: &dyn LimitSource,
    key: &str,
    account: Id,
    kept: u64,
    tx: &Db,
) -> Result<Option<Over>> {
    Ok(match limits.effective(key, account, tx).await? {
        Some(max) if kept > max => Some(Over {
            limit: key.to_owned(),
            max,
            kept,
        }),
        _ => None,
    })
}

async fn chosen(call: &Call<Adopt>, value: &str) -> Result<HostingUser> {
    let users = call.require::<dyn HostingUsers>()?;
    let tx = call.tx()?;
    let by_id = match value.parse::<Id>() {
        Ok(id) => users.get(tx, &id).await?,
        Err(_) => None,
    };
    let found = match by_id {
        Some(user) => Some(user),
        None => users.named(tx, value).await?,
    };
    match found {
        Some(user) if call.account_scope().includes(tx, user.account).await? => Ok(user),
        _ => Err(KeelError::validation(ERROR_CHOOSE)
            .field("owner")
            .param("owner", value)),
    }
}

async fn found_on(ways: &Ways, row: &server::Model, origin: Origin) -> Result<Answer> {
    if row.via == VIA_AGENT {
        let listed = bounded(LIST_WAIT, survey::agent_list(ways.host.as_ref(), origin)).await?;
        return Ok(Answer {
            databases: listed.found(),
            ours: listed.ours().map(|found| found.name.clone()).collect(),
        });
    }
    let target = servers::target(row, ways.cipher.as_ref())?;
    Ok(Answer {
        databases: bounded(LIST_WAIT, ways.client.databases(&target)).await?,
        ours: HashSet::new(),
    })
}

fn loose(
    place: &Place,
    own: &Own,
    here: &HashSet<&str>,
    found: Vec<Database>,
) -> impl Iterator<Item = Database> {
    found.into_iter().filter(|database| {
        !database.reserved
            && !place.reserved_database(own, &database.name)
            && !here.contains(database.name.as_str())
    })
}

pub(crate) async fn recount(db: &Db, row: &server::Model, found: Vec<Database>) -> Result<()> {
    let own = servers::own(db).await?;
    let kept: Vec<String> = database::Entity::find()
        .select_only()
        .column(database::Column::Name)
        .filter(database::Column::ServerId.eq(row.id.as_str()))
        .into_tuple()
        .all(db)
        .await?;
    let here: HashSet<&str> = kept.iter().map(String::as_str).collect();
    let count = loose(&Place::of(row.clone())?, &own, &here, found).count();
    server::Entity::update_many()
        .col_expr(
            server::Column::UnassignedCount,
            Expr::value(i32::try_from(count).unwrap_or(i32::MAX)),
        )
        .filter(server::Column::Id.eq(row.id.as_str()))
        .exec(db)
        .await?;
    Ok(())
}

pub(crate) async fn correct(db: &Db, server: &str, by: i32) -> Result<()> {
    server::Entity::update_many()
        .col_expr(
            server::Column::UnassignedCount,
            Expr::cust_with_values("GREATEST(unassigned_count + $1, 0)", [by]),
        )
        .filter(server::Column::Id.eq(server))
        .filter(server::Column::UnassignedCount.is_not_null())
        .exec(db)
        .await?;
    Ok(())
}

pub(crate) fn count() -> FunctionDef {
    function::<Nothing, Counted>(COUNT)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let parts = call.require::<dyn Components>()?;
            let off = servers_off(parts.as_ref(), call.db()).await?;
            let count = server::Entity::find()
                .filter(server::Column::Id.is_not_in(off))
                .select_only()
                .column_as(server::Column::UnassignedCount.sum(), "count")
                .into_tuple::<Option<i64>>()
                .one(call.db())
                .await?
                .flatten()
                .filter(|count| *count > 0);
            Ok(Counted { count })
        })
}

fn seen(database: Database) -> Seen {
    Seen {
        name: database.name,
        owner: database.owner,
        encoding: database.encoding,
        size_bytes: database.size_bytes,
        open: database.accepts_connections,
        reserved: database.reserved,
    }
}

fn seen_login(login: Login) -> SeenLogin {
    SeenLogin {
        usable: login.can_login && !login.superuser && !login.reserved,
        alone: login.member == Some(false),
        alterable: login.alterable == Some(true),
        name: login.name,
    }
}

fn refusal_of(name: &str, reason: &str) -> Refusal {
    Refusal {
        name: name.to_owned(),
        reason: reason.to_owned(),
        params: BTreeMap::new(),
    }
}

impl Refusal {
    fn with(mut self, name: &str, value: &str) -> Self {
        self.params.insert(name.to_owned(), value.to_owned());
        self
    }
}

fn wanted_servers(query: &ListQuery) -> Result<Option<BTreeSet<String>>> {
    let mut wanted: Option<BTreeSet<String>> = None;
    for filter in &query.filters {
        if filter.key != SERVER_ID || filter.op != FilterOp::Eq {
            continue;
        }
        let values: BTreeSet<String> = match &filter.value {
            FilterValue::One(value) => [value.clone()].into(),
            FilterValue::Many(values) => values.iter().cloned().collect(),
        };
        wanted = Some(match wanted {
            Some(before) => before.intersection(&values).cloned().collect(),
            None => values,
        });
    }
    Ok(wanted)
}

fn filtered(rows: Vec<Unassigned>, query: &ListQuery) -> Result<Vec<Unassigned>> {
    let search = query.search.to_lowercase();
    let mut kept = Vec::with_capacity(rows.len());
    'rows: for row in rows {
        if !search.is_empty()
            && !row.name.to_lowercase().contains(&search)
            && !row
                .owner
                .as_deref()
                .is_some_and(|owner| owner.to_lowercase().contains(&search))
        {
            continue;
        }
        for (index, filter) in query.filters.iter().enumerate() {
            let value = match filter.key.as_str() {
                SERVER_ID => Some(row.server_id.as_str()),
                NAME => Some(row.name.as_str()),
                OWNER_KEY => row.owner.as_deref(),
                ENCODING => row.encoding.as_deref(),
                _ => {
                    return Err(KeelError::validation(ERROR_UNKNOWN)
                        .field(format!("filters[{index}].key"))
                        .param("field", filter.key.clone()));
                }
            };
            let matches = match &filter.value {
                FilterValue::One(given) => value == Some(given.as_str()),
                FilterValue::Many(given) => given.iter().any(|given| value == Some(given.as_str())),
            };
            let holds = match filter.op {
                FilterOp::Eq => matches,
                FilterOp::Ne => !matches,
                _ => {
                    return Err(KeelError::validation(ERROR_OP)
                        .field(format!("filters[{index}].op"))
                        .param("field", filter.key.clone()));
                }
            };
            if !holds {
                continue 'rows;
            }
        }
        kept.push(row);
    }
    Ok(kept)
}

fn sort(rows: &mut [Unassigned], query: &ListQuery) {
    let (key, dir) = query
        .sort
        .as_ref()
        .map_or((NAME, SortDir::Asc), |sort| (sort.key.as_str(), sort.dir));
    rows.sort_by(|a, b| {
        let order = match key {
            SIZE => a.size_bytes.cmp(&b.size_bytes),
            SERVER_ID => a.server_id.cmp(&b.server_id),
            OWNER_KEY => a.owner.cmp(&b.owner),
            _ => Ordering::Equal,
        }
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.server_id.cmp(&b.server_id));
        match dir {
            SortDir::Asc => order,
            SortDir::Desc => order.reverse(),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_keys_name_one_server_and_are_cut_to_the_names() {
        let (one, other) = (Id::generate().to_string(), Id::generate().to_string());
        let cut = of_one_server(None, &[format!("{one}/shop"), format!("{one}/blog")]);
        assert_eq!(
            cut.expect("one server"),
            (one.clone(), vec!["shop".to_owned(), "blog".to_owned()])
        );
        let bare = of_one_server(Some(&one), &["shop".to_owned(), "a/b".to_owned()]);
        assert_eq!(
            bare.expect("bare names"),
            (one.clone(), vec!["shop".to_owned(), "a/b".to_owned()])
        );
        for (given, list) in [
            (None, vec![format!("{one}/shop"), format!("{other}/shop")]),
            (Some(one.as_str()), vec![format!("{other}/shop")]),
        ] {
            assert!(of_one_server(given, &list).is_err(), "{given:?} {list:?}");
        }
        assert!(of_one_server(None, &["shop".to_owned()]).is_err());
    }

    #[test]
    fn a_database_is_unassigned_when_it_is_neither_reserved_nor_of_the_panel_nor_in_its_rows() {
        let now = keel::sdk::chrono::Utc::now();
        let place = Place::of(server::Model {
            id: "db1".to_owned(),
            name: "db1".to_owned(),
            kind: server::KIND_POSTGRESQL.to_owned(),
            via: server::VIA_NETWORK.to_owned(),
            host: None,
            port: None,
            login: Some("service".to_owned()),
            password_enc: None,
            maintenance_db: Some("maintenance".to_owned()),
            tls: None,
            ca_pem: None,
            default_hosts: Vec::new(),
            identity: None,
            version: None,
            superuser: false,
            rights_missing: Vec::new(),
            public_schema_open: false,
            state: server::STATE_CONNECTED.to_owned(),
            error: None,
            detail: None,
            checked_at: None,
            unassigned_count: None,
            cluster: None,
            socket: None,
            created_at: now,
            updated_at: now,
        })
        .expect("a server");
        let own = Own {
            identity: Some("uid".to_owned()),
            database: "panel".to_owned(),
            role: "panel".to_owned(),
        };
        let found = |name: &str, reserved: bool| Database {
            name: name.to_owned(),
            owner: None,
            encoding: None,
            size_bytes: None,
            accepts_connections: name != "closed",
            reserved,
        };
        let left: Vec<String> = loose(
            &place,
            &own,
            &HashSet::from(["kept"]),
            vec![
                found("shop", false),
                found("closed", false),
                found("kept", false),
                found("template", true),
                found("postgres", false),
                found("maintenance", false),
                found("panel", false),
            ],
        )
        .map(|database| database.name)
        .collect();
        assert_eq!(left, ["shop", "closed"]);
        assert!(place.reserved_login(&own, "service") && place.reserved_login(&own, "pg_read"));
        assert!(!place.reserved_login(&own, "shop"));
    }
}
