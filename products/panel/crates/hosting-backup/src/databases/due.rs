use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::future::join_all;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use keel::sdk::system::{Caller, TaskRunner};
use keel_hosting_db::api::{RemoteDatabase, RemotePostgres};
use keel_system::notify::api::{Problems, Raise, Severity};

use super::UNREACHED;
use super::making::known;
use super::rules::{OfServer, forget, next_hour};
use super::start::{Begun, enqueued, wake};
use super::tend::interrupt;
use crate::away::{begin, commit};
use crate::rule_run::NONE_STARTED;
use crate::run::{TOKEN_READ_ONLY, Taking};
use crate::tend::calm;
use crate::{MANAGE, names, rule};

pub(crate) const DUE: &str = "hosting.backup.database.due";
const RUN: &str = "hosting.backup.database.rule.run";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Default, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Started {
    started: usize,
}

pub(crate) fn run() -> FunctionDef {
    function::<OfServer, Begun>(RUN)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<OfServer>| async move {
            if !call.principal().scope.admits_write() {
                return Err(KeelError::forbidden(TOKEN_READ_ONLY).param("function", RUN));
            }
            let db = call.db();
            let server = known(&call, &call.params().server.to_string()).await?;
            let found = call
                .require::<dyn RemotePostgres>()?
                .databases(db, &server.id)
                .await?;
            let tx = begin(db).await?;
            let saved = rule::of_server(&server.id)
                .lock_exclusive()
                .one(&tx)
                .await?;
            let databases = chosen(saved.as_ref(), found);
            let tasks = enqueued(&call, &tx, &server.id, databases, true).await?;
            commit(tx).await?;
            let begun = Begun::of(&call, &tasks, NONE_STARTED)?;
            wake(call.require::<dyn TaskRunner>()?.as_ref(), tasks).await;
            Ok(begun)
        })
}

pub(crate) fn due() -> FunctionDef {
    function::<Nothing, Started>(DUE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Nothing>| async move {
            let db = call.db();
            let now = call.require::<dyn Clock>()?.now();
            let taking = call.require::<Taking>()?;
            let left = interrupt(db, now, &taking).await?;
            if left > 0 {
                tracing::warn!(
                    rows = left,
                    "copies of databases whose tasks are over were still being made; they are errors now"
                );
            }
            let servers = with_a_server(&call).await?;
            let claimed = claimed(db, now).await?;
            if call.require::<dyn Components>()?.paused(DUE) {
                if !claimed.is_empty() {
                    tracing::info!(
                        skipped = claimed.len(),
                        "the backups are turned off, so the databases of the servers whose rules came due are left out"
                    );
                }
                return Ok(Started::default());
            }
            let mut passes = Vec::with_capacity(claimed.len());
            for rule in claimed {
                passes.push(pass(&call, rule, &servers));
            }
            let mut done = Started::default();
            let mut outcome = Ok(());
            for passed in join_all(passes).await {
                match passed {
                    Ok(started) => done.started += started,
                    Err(error) => outcome = outcome.and(Err(error)),
                }
            }
            calm(&call, UNREACHED, &unreached(db).await?).await?;
            outcome.map(|()| done)
        })
}

fn chosen(rule: Option<&rule::Model>, found: Vec<RemoteDatabase>) -> BTreeSet<String> {
    match rule.filter(|rule| !rule.takes_all()) {
        Some(rule) => rule.chosen().into_iter().collect(),
        None => found.into_iter().map(|database| database.name).collect(),
    }
}

async fn with_a_server<P>(call: &Call<P>) -> Result<BTreeMap<String, String>> {
    let db = call.db();
    let mut ruled: Vec<String> = rule::of_servers()
        .select_only()
        .column(rule::Column::ServerId)
        .into_tuple()
        .all(db)
        .await?;
    if ruled.is_empty() {
        return Ok(BTreeMap::new());
    }
    let servers: BTreeMap<String, String> = call
        .require::<dyn RemotePostgres>()?
        .servers(db)
        .await?
        .into_iter()
        .map(|server| (server.id, server.name))
        .collect();
    ruled.retain(|server| !servers.contains_key(server));
    if !ruled.is_empty() {
        let tx = begin(db).await?;
        let forgotten = forget(&tx, &ruled).await?;
        commit(tx).await?;
        tracing::warn!(
            rules = forgotten,
            "rules for the databases of servers the panel no longer has were removed; the copies stay"
        );
    }
    Ok(servers)
}

async fn claimed(db: &Db, now: DateTime<Utc>) -> Result<Vec<rule::Model>> {
    let tx = begin(db).await?;
    let due = rule::of_servers()
        .filter(rule::Column::Enabled.eq(true))
        .filter(rule::Column::NextAt.lte(now))
        .order_by_asc(rule::Column::Id)
        .lock_exclusive()
        .all(&tx)
        .await?;
    for row in &due {
        let (_, next) = names::next_run(&row.schedule, now)?;
        let moved = rule::ActiveModel {
            next_at: Set(next),
            updated_at: Set(now),
            ..Default::default()
        };
        written(&tx, &row.id, moved).await?;
    }
    commit(tx).await?;
    Ok(due)
}

async fn pass<P>(
    call: &Call<P>,
    rule: rule::Model,
    servers: &BTreeMap<String, String>,
) -> Result<usize> {
    let Some(server) = rule.server_id.as_deref() else {
        return Ok(0);
    };
    let remote = call.require::<dyn RemotePostgres>()?;
    match remote.databases(call.db(), server).await {
        Ok(found) => began(call, &rule.id, server, found).await,
        Err(error) => {
            let name = servers.get(server).map_or(server, String::as_str);
            put_off(call, &rule.id, server, name, &error).await?;
            Ok(0)
        }
    }
}

async fn began<P>(
    call: &Call<P>,
    id: &str,
    server: &str,
    found: Vec<RemoteDatabase>,
) -> Result<usize> {
    let tx = begin(call.db()).await?;
    let Some(rule) = in_force(&tx, id).await? else {
        return Ok(0);
    };
    let databases = chosen(Some(&rule), found);
    let tasks = enqueued(call, &tx, server, databases, true).await?;
    if rule.error.is_some() {
        let answered = rule::ActiveModel {
            error: Set(None),
            error_params: Set(None),
            error_at: Set(None),
            ..Default::default()
        };
        written(&tx, id, answered).await?;
    }
    commit(tx).await?;
    let started = tasks.len();
    wake(call.require::<dyn TaskRunner>()?.as_ref(), tasks).await;
    Ok(started)
}

async fn put_off<P>(
    call: &Call<P>,
    id: &str,
    server: &str,
    name: &str,
    error: &KeelError,
) -> Result<()> {
    tracing::warn!(
        server,
        error = %error,
        "a server did not say which databases it has, so none of them is copied now; its rule comes due again in an hour"
    );
    let now = call.require::<dyn Clock>()?.now();
    let tx = begin(call.db()).await?;
    let Some(rule) = in_force(&tx, id).await? else {
        return Ok(());
    };
    let failed = rule::ActiveModel {
        error: Set(Some(error.key().to_owned())),
        error_params: Set(Some(Value::Object(error.params().clone()))),
        error_at: Set(Some(now)),
        next_at: Set(rule.next_at.min(next_hour(now)?)),
        ..Default::default()
    };
    written(&tx, id, failed).await?;
    commit(tx).await?;
    if let Err(error) = raised(call, server, name).await {
        tracing::error!(
            server,
            error = %error,
            "that the databases of a server are not copied could not be raised as a problem; its rule says so"
        );
    }
    Ok(())
}

async fn raised<P>(call: &Call<P>, server: &str, name: &str) -> Result<()> {
    let raise = Raise::new(UNREACHED, server, Severity::Warning)
        .params(json!({ "server": name }))?
        .source(UNREACHED);
    let caller = call.require::<dyn Caller>()?;
    Problems::raise(caller.as_ref(), raise).await.map(drop)
}

async fn in_force(tx: &Db, id: &str) -> Result<Option<rule::Model>> {
    let row = rule::Entity::find_by_id(id)
        .lock_exclusive()
        .one(tx)
        .await?;
    Ok(row.filter(|row| row.enabled))
}

async fn written(tx: &Db, id: &str, change: rule::ActiveModel) -> Result<()> {
    rule::Entity::update_many()
        .set(change)
        .filter(rule::Column::Id.eq(id))
        .exec(tx)
        .await?;
    Ok(())
}

async fn unreached(db: &Db) -> Result<BTreeSet<String>> {
    let servers: Vec<String> = rule::of_servers()
        .select_only()
        .column(rule::Column::ServerId)
        .filter(rule::Column::Enabled.eq(true))
        .filter(rule::Column::Error.is_not_null())
        .into_tuple()
        .all(db)
        .await?;
    Ok(servers.into_iter().collect())
}
