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
use super::{NAME_MAX, NAMES_MAX, NOT_THERE};
use crate::backup::Names;
use crate::rules::{RuleView, STORAGE_MAX, hold, sound, stored};
use crate::seat::Voice;
use crate::{KEEP_MAX, KEEP_REMOTE_MAX, MANAGE, READ, names, rule};

const GET: &str = "hosting.backup.database.rule.get";
const EDIT: &str = "hosting.backup.database.rule.edit";
const NO_NAMES: &str = "hosting.backup.database.rule.error.names";
const EVERY_NIGHT: &str = "0 1 * * *";
const EVERY_HOUR: &str = "0 * * * *";
const KEEP_HERE: i32 = 3;
const KEEP_THERE: i32 = 30;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(super) struct OfServer {
    pub(super) server: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Edit {
    server: Id,
    enabled: bool,
    #[serde(flatten)]
    timing: Timing,
    all: bool,
    #[serde(default)]
    #[schemars(length(max = NAMES_MAX), inner(length(min = 1, max = NAME_MAX)))]
    names: Vec<String>,
    #[schemars(range(min = 0, max = KEEP_MAX))]
    keep_local: u32,
    #[serde(default)]
    #[schemars(range(min = 0, max = KEEP_REMOTE_MAX))]
    keep_remote: Option<u32>,
    #[serde(default)]
    #[schemars(length(min = 1, max = STORAGE_MAX))]
    storage: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupDatabaseRule",
    rename_all = "camelCase"
)]
struct ServerRule {
    server: String,
    server_name: String,
    all: bool,
    names: Vec<String>,
    #[serde(flatten)]
    rule: RuleView,
    error: Option<String>,
    error_at: Option<DateTime<Utc>>,
}

impl ServerRule {
    async fn of<P>(
        call: &Call<P>,
        server: RemoteServer,
        saved: Option<rule::Model>,
    ) -> Result<Self> {
        let Some(row) = saved else {
            return Ok(Self {
                server: server.id,
                server_name: server.name,
                all: true,
                names: Vec::new(),
                rule: RuleView {
                    enabled: false,
                    schedule: EVERY_NIGHT.to_owned(),
                    pace: Pace::of(EVERY_NIGHT),
                    keep_local: KEEP_HERE,
                    keep_remote: KEEP_THERE,
                    storage: None,
                    next_at: None,
                },
                error: None,
                error_at: None,
            });
        };
        let error = match row.error.as_deref() {
            Some(key) => {
                let params = row.error_params.clone().unwrap_or_default();
                Some(Voice::of(call).await?.say(key, params))
            }
            None => None,
        };
        Ok(Self {
            server: server.id,
            server_name: server.name,
            all: row.takes_all(),
            names: row.chosen(),
            error,
            error_at: row.error_at,
            rule: RuleView::of(Some(row)),
        })
    }
}

pub(crate) fn get() -> FunctionDef {
    function::<OfServer, ServerRule>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OfServer>| async move {
            let server = known(&call, &call.params().server.to_string()).await?;
            let saved = rule::of_server(&server.id).one(call.db()).await?;
            let mut view = ServerRule::of(&call, server, saved).await?;
            if view.rule.storage.is_none() {
                view.rule.keep_remote = KEEP_THERE;
            }
            Ok(view)
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<Edit, ServerRule>(EDIT)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<Edit>| async move {
            let params = call.params();
            let now = call.require::<dyn Clock>()?.now();
            let (text, next_at) = names::next_run(&params.timing.expression()?, now)?;
            let keep_local = stored(params.keep_local);
            let keep_remote = params.keep_remote.map(stored);
            sound(keep_local, keep_remote, params.storage.as_deref())?;
            if params.enabled && !params.all && params.names.is_empty() {
                return Err(KeelError::validation(NO_NAMES).field("names"));
            }
            let server = known(&call, &params.server.to_string()).await?;
            if let Some(name) = with_a_nul(&params.names) {
                return Err(KeelError::validation(NOT_THERE)
                    .field("names")
                    .param("database", name)
                    .param("server", server.name.as_str()));
            }
            let chosen: BTreeSet<String> = params.names.iter().cloned().collect();
            let tx = call.tx()?;
            if let Some(storage) = params.storage.as_deref() {
                hold(tx, storage).await?;
            }
            let wanted = rule::ActiveModel {
                enabled: Set(params.enabled),
                schedule: Set(text),
                keep_local: Set(keep_local),
                keep_remote: Set(keep_remote.unwrap_or(0)),
                storage_id: Set(params.storage.clone()),
                next_at: Set(next_at),
                every: Set(Some(params.all)),
                names: Set(Some(Names(chosen.into_iter().collect()))),
                updated_at: Set(now),
                ..Default::default()
            };
            let row = own_row(tx, &server.id, wanted.clone(), now).await?;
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
    forget(call.tx()?, &gone).await.map(drop)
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
