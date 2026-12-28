use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::OnConflict;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter, QueryOrder,
    QuerySelect, Set,
};
use keel::sdk::serde_json;
use keel_hosting_db::api::{RemoteServer, names_of_servers};
use keel_system::backup::api::{StorageUse, StorageUser};
use keel_system::cron::api::{Pace, Timing};

use super::functions::with_a_nul;
use super::making::{SERVER_GONE, known};
use super::screen::{self, OPTIONS};
use super::{NAME_MAX, NAMES_MAX, NOT_THERE, returned};
use crate::backup::Names;
use crate::rules::{Away, RuleView, STORAGE_MAX, STORAGES, hold, sound, stored};
use crate::schedules::present;
use crate::seat::Voice;
use crate::{KEEP_MAX, KEEP_REMOTE_MAX, MANAGE, READ, names, rule};

const GET: &str = "hosting.backup.database.rule.get";
pub(crate) const EDIT: &str = "hosting.backup.database.rule.edit";
const NO_NAMES: &str = "hosting.backup.database.rule.error.names";
const EVERY_NIGHT: &str = "0 1 * * *";
const EVERY_HOUR: &str = "0 * * * *";
const KEEP_HERE: i32 = 3;
const KEEP_HERE_BESIDE_A_STORAGE: i32 = 1;
const KEEP_THERE: i32 = 30;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(super) struct OfServer {
    pub(super) server: Id,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupDatabaseWhich",
    rename_all = "lowercase"
)]
enum Which {
    All,
    Chosen,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingBackupDatabaseTick")]
struct Tick {
    #[schemars(length(min = 1, max = NAME_MAX), extend("x-ui" = json!({ "key": true })))]
    database: String,
    #[serde(default)]
    copy: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Edit {
    server: Id,
    enabled: bool,
    #[serde(flatten)]
    timing: Timing,
    #[schemars(extend("x-ui" = json!({ "control": "switcher" })))]
    which: Which,
    #[serde(default)]
    #[schemars(
        with = "Vec<Tick>",
        length(max = NAMES_MAX),
        extend("x-keel" = json!({ "options": OPTIONS }), "x-ui" = json!({ "control": "matrix" }))
    )]
    databases: Option<Vec<Tick>>,
    #[schemars(
        range(min = 0, max = KEEP_MAX),
        extend("x-ui" = json!({ "help": "hosting.backup.help.keepLocal" }))
    )]
    keep_local: u32,
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Option<u32>",
        range(min = 0, max = KEEP_REMOTE_MAX),
        extend("x-ui" = json!({ "help": "hosting.backup.help.keepRemote", "unlimited": false }))
    )]
    keep_remote: Option<Option<u32>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Option<String>",
        length(min = 1, max = STORAGE_MAX),
        extend(
            "x-keel" = json!({ "options": STORAGES }),
            "x-ui" = json!({ "help": "hosting.backup.help.storage", "helpFrom": "storageHint", "clearable": true })
        )
    )]
    storage: Option<Option<String>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupDatabaseRule",
    rename_all = "camelCase"
)]
pub(super) struct ServerRule {
    server: String,
    server_name: String,
    which: Which,
    databases: Vec<Tick>,
    #[serde(flatten)]
    pub(super) rule: RuleView,
    error: Option<String>,
    error_at: Option<DateTime<Utc>>,
}

impl ServerRule {
    pub(super) fn takes(&self, database: &str) -> bool {
        self.which == Which::All || self.databases.iter().any(|tick| tick.database == database)
    }
}

pub(crate) fn ruled(saved: Option<rule::Model>) -> RuleView {
    match saved {
        Some(row) => RuleView::of(Some(row)),
        None => RuleView {
            enabled: false,
            schedule: EVERY_NIGHT.to_owned(),
            pace: Pace::of(EVERY_NIGHT),
            keep_local: KEEP_HERE,
            keep_remote: KEEP_THERE,
            storage: None,
            next_at: None,
        },
    }
}

impl ServerRule {
    async fn of<P>(
        call: &Call<P>,
        server: RemoteServer,
        saved: Option<rule::Model>,
    ) -> Result<Self> {
        let error = match saved
            .as_ref()
            .and_then(|row| row.error.as_deref().map(|key| (row, key)))
        {
            Some((row, key)) => {
                let params = row.error_params.clone().unwrap_or_default();
                Some(Voice::of(call).await?.say(key, params))
            }
            None => None,
        };
        let every = saved.as_ref().is_none_or(rule::Model::takes_all);
        let chosen = saved.as_ref().map(rule::Model::chosen).unwrap_or_default();
        Ok(Self {
            server: server.id,
            server_name: server.name,
            which: if every { Which::All } else { Which::Chosen },
            databases: chosen
                .into_iter()
                .map(|database| Tick {
                    database,
                    copy: true,
                })
                .collect(),
            error,
            error_at: saved.as_ref().and_then(|row| row.error_at),
            rule: ruled(saved),
        })
    }
}

pub(super) async fn viewed<P>(call: &Call<P>, server: RemoteServer) -> Result<ServerRule> {
    let saved = rule::of_server(&server.id).one(call.db()).await?;
    shown(call, server, saved).await
}

pub(super) async fn offered<P>(
    call: &Call<P>,
    server: RemoteServer,
    beside: Option<String>,
) -> Result<ServerRule> {
    let saved = rule::of_server(&server.id).one(call.db()).await?;
    let is_new = saved.is_none();
    let mut view = shown(call, server, saved).await?;
    if is_new && beside.is_some() {
        view.rule.keep_local = KEEP_HERE_BESIDE_A_STORAGE;
        view.rule.storage = beside;
    }
    Ok(view)
}

async fn shown<P>(
    call: &Call<P>,
    server: RemoteServer,
    saved: Option<rule::Model>,
) -> Result<ServerRule> {
    let mut view = ServerRule::of(call, server, saved).await?;
    if view.rule.storage.is_none() {
        view.rule.keep_remote = KEEP_THERE;
    }
    Ok(view)
}

pub(crate) fn get() -> FunctionDef {
    function::<OfServer, ServerRule>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OfServer>| async move {
            let server = known(&call, &call.params().server.to_string()).await?;
            viewed(&call, server).await
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<Edit, ServerRule>(EDIT)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .key("server")
        .unowned()
        .ui(screen::form())
        .handler(|call: Call<Edit>| async move {
            let params = call.params();
            let now = call.require::<dyn Clock>()?.now();
            let (text, next_at) = names::next_run(&params.timing.expression()?, now)?;
            let keep_local = stored(params.keep_local);
            let every = params.which == Which::All;
            let ticked: Option<Vec<String>> = params.databases.as_ref().map(|rows| {
                rows.iter()
                    .filter(|row| row.copy)
                    .map(|row| row.database.clone())
                    .collect()
            });
            let server = known(&call, &params.server.to_string()).await?;
            if let Some(name) = ticked.as_deref().and_then(with_a_nul) {
                return Err(KeelError::validation(NOT_THERE)
                    .field("databases")
                    .param("database", name)
                    .param("server", server.name.as_str()));
            }
            let away = |row: Option<&rule::Model>| {
                Away::of(params.keep_remote, params.storage.as_ref(), row)
            };
            let tx = call.tx()?;
            let kept = away(rule::of_server(&server.id).one(tx).await?.as_ref());
            sound(keep_local, kept.number, kept.storage.as_deref())?;
            if let Some(storage) = &kept.storage {
                hold(tx, storage).await?;
            }
            let wanted = rule::ActiveModel {
                enabled: Set(params.enabled),
                schedule: Set(text),
                keep_local: Set(keep_local),
                keep_remote: Set(kept.number.unwrap_or(0)),
                storage_id: Set(kept.storage.clone()),
                next_at: Set(next_at),
                every: Set(Some(every)),
                updated_at: Set(now),
                ..Default::default()
            };
            let row = own_row(tx, &server.id, wanted.clone(), now).await?;
            kept.refuse_changed(&away(Some(&row)))?;
            let chosen: BTreeSet<String> =
                ticked.unwrap_or_else(|| row.chosen()).into_iter().collect();
            if params.enabled && !every && chosen.is_empty() {
                return Err(KeelError::validation(NO_NAMES).field("databases"));
            }
            let wanted = rule::ActiveModel {
                names: Set(Some(Names(chosen.into_iter().collect()))),
                ..wanted
            };
            let settled = match (params.enabled, &row.error) {
                (true, None) => wanted,
                (true, Some(_)) => rule::ActiveModel {
                    next_at: Set(next_at.min(next_hour(now)?)),
                    ..wanted
                },
                (false, _) => rule::ActiveModel {
                    error: Set(None),
                    error_params: Set(None),
                    error_at: Set(None),
                    ..wanted
                },
            };
            let id = row.into_active_model().id;
            let saved = rule::ActiveModel { id, ..settled }.update(tx).await?;
            ServerRule::of(&call, server, Some(saved)).await
        })
}

async fn own_row(
    tx: &Db,
    server: &str,
    wanted: rule::ActiveModel,
    now: DateTime<Utc>,
) -> Result<rule::Model> {
    let first = rule::ActiveModel {
        id: Set(Id::generate().to_string()),
        scope: Set(rule::DATABASES.to_owned()),
        server_id: Set(Some(server.to_owned())),
        created_at: Set(now),
        ..wanted
    };
    rule::Entity::insert(first)
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(tx)
        .await?;
    rule::of_server(server)
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(|| KeelError::not_found(SERVER_GONE).param("server", server))
}

pub(super) fn next_hour(now: DateTime<Utc>) -> Result<DateTime<Utc>> {
    names::next_run(EVERY_HOUR, now).map(|(_, next)| next)
}

pub(crate) fn uses() -> StorageUse {
    StorageUse::new(|db, storage| async move {
        let servers: Vec<String> = rule::of_servers()
            .select_only()
            .column(rule::Column::ServerId)
            .filter(rule::Column::StorageId.eq(storage.as_str()))
            .into_tuple()
            .all(&db)
            .await?;
        let names = names_of_servers(&db, &servers).await?;
        Ok(names.into_iter().map(StorageUser::Named).collect())
    })
}

pub(crate) async fn forget_servers(call: Call<Value>) -> Result<()> {
    let params = call.params();
    let gone: Vec<String> = match params.get("ids") {
        Some(ids) => serde_json::from_value(ids.clone())?,
        None => vec![serde_json::from_value(params["id"].clone())?],
    };
    let tx = call.tx()?;
    returned::forget(tx, &gone).await?;
    forget(tx, &gone).await.map(drop)
}

pub(super) async fn forget(tx: &Db, servers: &[String]) -> Result<usize> {
    let rules: Vec<String> = rule::of_servers()
        .select_only()
        .column(rule::Column::Id)
        .filter(rule::Column::ServerId.is_in(servers))
        .order_by_asc(rule::Column::Id)
        .lock_exclusive()
        .into_tuple()
        .all(tx)
        .await?;
    if rules.is_empty() {
        return Ok(0);
    }
    let forgotten = rules.len();
    rule::Entity::delete_many()
        .filter(rule::Column::Id.is_in(rules))
        .exec(tx)
        .await?;
    Ok(forgotten)
}
