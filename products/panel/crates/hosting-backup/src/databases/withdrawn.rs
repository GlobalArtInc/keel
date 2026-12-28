use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Duration, Utc};
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use keel::sdk::serde_json;
use keel_dbclient::api::{DbReturns, Server};
use keel_hosting_db::api::RemotePostgres;

use super::returned::{self, ActiveModel, Column, DONE, Entity, Model, WAITING, moved, uncleared};
use super::row::RUNNING;
use crate::part::KEPT_AFTERWARDS;
use crate::run::Taking;
use crate::{STATE_ERROR, told};

pub(super) const EXISTS: &str = "dbclient.error.exists";
const CUT_SHORT: &str = "hosting.backup.database.error.cut_short";
const EXPIRED: &str = "hosting.backup.database.error.expired";
const UNFINISHED: &str = "hosting.backup.database.error.unfinished";
const PATIENCE: Duration = Duration::days(7);
const AT_A_TIME: u64 = 10;

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Handed {
    server: String,
    names: BTreeSet<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Created {
    #[serde(default)]
    server: Option<String>,
    name: String,
}

pub(crate) async fn refuse_adopted(call: Call<Value>) -> Result<()> {
    let handed: Handed = serde_json::from_value(call.params().clone())?;
    refuse_unfinished(call.tx()?, &handed.server, &handed.names).await
}

pub(crate) async fn refuse_created(call: Call<Value>) -> Result<()> {
    let created: Created = serde_json::from_value(call.params().clone())?;
    let Some(server) = created.server else {
        return Ok(());
    };
    refuse_unfinished(call.tx()?, &server, &BTreeSet::from([created.name])).await
}

async fn refuse_unfinished(db: &Db, server: &str, names: &BTreeSet<String>) -> Result<()> {
    let in_work = returned::in_work(db, server).await?;
    let unfinished: Vec<&str> = names.intersection(&in_work).map(String::as_str).collect();
    if unfinished.is_empty() {
        return Ok(());
    }
    Err(KeelError::conflict(UNFINISHED).param("databases", unfinished.join(", ")))
}

pub(super) enum Cleared {
    Whole,
    Nothing,
    Left {
        remains: Option<String>,
        is_whole: bool,
    },
}

pub(super) async fn clear<P>(
    call: &Call<P>,
    target: &Server,
    row: &Model,
    is_taken: bool,
) -> Cleared {
    match withdrawn(call, target, row, is_taken).await {
        Ok(cleared) => cleared,
        Err(error) => {
            tracing::warn!(
                server = %row.server_name,
                database = %row.restored,
                error = %error,
                "what an unfinished return left on a database server could not be removed; the hourly job tries again"
            );
            Cleared::Left {
                remains: None,
                is_whole: false,
            }
        }
    }
}

async fn withdrawn<P>(
    call: &Call<P>,
    target: &Server,
    row: &Model,
    is_taken: bool,
) -> Result<Cleared> {
    if is_held(call, row).await? {
        tracing::warn!(
            server = %row.server_name,
            database = %row.restored,
            "the database of an unfinished return belongs to a client by now and stays"
        );
        return Ok(Cleared::Nothing);
    }
    let withdrawn = call
        .require::<dyn DbReturns>()?
        .withdraw(target, &row.claim(), &row.restored)
        .await?;
    if withdrawn.is_finished && !is_taken {
        return Ok(Cleared::Whole);
    }
    if withdrawn.left.is_empty() {
        return Ok(Cleared::Nothing);
    }
    let left = withdrawn.left.join("; ");
    tracing::warn!(
        server = %row.server_name,
        database = %row.restored,
        left,
        "an unfinished return left something on a database server; the hourly job tries again"
    );
    Ok(Cleared::Left {
        remains: Some(left),
        is_whole: withdrawn.is_whole && !is_taken,
    })
}

async fn is_held<P>(call: &Call<P>, row: &Model) -> Result<bool> {
    let db = call.db();
    let remote = call.require::<dyn RemotePostgres>()?;
    let servers = remote.servers(db).await?;
    if servers.iter().all(|server| server.id != row.server_id) {
        return Ok(false);
    }
    let databases = remote.databases(db, &row.server_id).await?;
    Ok(databases
        .iter()
        .any(|database| database.name == row.restored && database.held.is_some()))
}

pub(super) async fn interrupt(db: &Db, now: DateTime<Utc>, taking: &Taking) -> Result<u64> {
    let mut left: Vec<String> = Entity::find()
        .select_only()
        .column(Column::Id)
        .filter(Column::State.eq(RUNNING))
        .into_tuple()
        .all(db)
        .await?;
    left.retain(|id| !taking.ids().contains(id));
    if left.is_empty() {
        return Ok(0);
    }
    Ok(Entity::update_many()
        .set(failed(CUT_SHORT, now))
        .filter(Column::Id.is_in(left))
        .filter(Column::State.eq(RUNNING))
        .exec(db)
        .await?
        .rows_affected)
}

fn failed(error: &str, now: DateTime<Utc>) -> ActiveModel {
    ActiveModel {
        state: Set(STATE_ERROR.to_owned()),
        error: Set(Some(error.to_owned())),
        commands: Set(None),
        cleared: Set(false),
        finished_at: Set(Some(now)),
        ..Default::default()
    }
}

pub(super) async fn tended<P>(call: &Call<P>) -> Result<()> {
    let db = call.db();
    let now = call.require::<dyn Clock>()?.now();
    let mut outcome = without_a_server(call).await;
    let taking = call.require::<Taking>()?;
    outcome = outcome.and(expire(db, now, &taking).await);
    let left = Entity::find()
        .filter(uncleared())
        .order_by_desc(Column::FinishedAt)
        .limit(AT_A_TIME)
        .all(db)
        .await?;
    for row in left {
        if let Err(error) = cleared_again(call, now, &row).await {
            tracing::warn!(
                server = %row.server_name,
                database = %row.restored,
                error = %error,
                "an unfinished return could not be cleared; the next hour tries again"
            );
        }
    }
    outcome.and(forgotten(db, now).await)
}

async fn without_a_server<P>(call: &Call<P>) -> Result<()> {
    let db = call.db();
    let named: Vec<String> = Entity::find()
        .select_only()
        .column(Column::ServerId)
        .distinct()
        .into_tuple()
        .all(db)
        .await?;
    if named.is_empty() {
        return Ok(());
    }
    let servers = call.require::<dyn RemotePostgres>()?.servers(db).await?;
    let known: BTreeSet<&str> = servers.iter().map(|server| server.id.as_str()).collect();
    let gone: Vec<String> = named
        .into_iter()
        .filter(|server| !known.contains(server.as_str()))
        .collect();
    if gone.is_empty() {
        return Ok(());
    }
    returned::forget(db, &gone).await
}

async fn expire(db: &Db, now: DateTime<Utc>, taking: &Taking) -> Result<()> {
    let underway: Vec<String> = taking.ids().iter().cloned().collect();
    Entity::update_many()
        .set(failed(EXPIRED, now))
        .filter(Column::State.eq(WAITING))
        .filter(Column::FinishedAt.lt(now - PATIENCE))
        .filter(Column::Id.is_not_in(underway))
        .exec(db)
        .await?;
    Ok(())
}

async fn cleared_again<P>(call: &Call<P>, now: DateTime<Utc>, row: &Model) -> Result<()> {
    let db = call.db();
    let target = call
        .require::<dyn RemotePostgres>()?
        .target(db, &row.server_id)
        .await?;
    let (key, _) = told::read(row.error.as_deref().unwrap_or_default());
    let change = match clear(call, &target, row, key == EXISTS).await {
        Cleared::Whole => ActiveModel {
            state: Set(DONE.to_owned()),
            error: Set(None),
            remains: Set(None),
            finished_at: Set(Some(now)),
            ..Default::default()
        },
        Cleared::Nothing => ActiveModel {
            cleared: Set(true),
            remains: Set(None),
            ..Default::default()
        },
        Cleared::Left { remains: None, .. } => return Ok(()),
        Cleared::Left { remains, is_whole } => ActiveModel {
            remains: Set(remains),
            whole: Set(row.whole || is_whole),
            ..Default::default()
        },
    };
    moved(db, &row.id, STATE_ERROR, change).await.map(drop)
}

async fn forgotten(db: &Db, now: DateTime<Utc>) -> Result<()> {
    let old = Column::FinishedAt.lt(now - KEPT_AFTERWARDS);
    let cleared = Condition::all()
        .add(Column::State.eq(STATE_ERROR))
        .add(Column::Cleared.eq(true));
    Entity::delete_many()
        .filter(old.clone())
        .filter(Condition::any().add(Column::State.eq(DONE)).add(cleared))
        .exec(db)
        .await?;
    let left = Entity::delete_many()
        .filter(old)
        .filter(uncleared())
        .exec_with_returning(db)
        .await?;
    for row in left {
        let remains = row.remains.as_deref().unwrap_or_default();
        if row.whole {
            tracing::warn!(
                server = %row.server_name,
                database = %row.restored,
                remains,
                "the panel stops trying to remove the temporary login of a return; the database is whole and stays, remove only that login by hand"
            );
        } else {
            tracing::warn!(
                server = %row.server_name,
                database = %row.restored,
                remains,
                "the panel stops trying to remove what an unfinished return left on a database server; remove it by hand"
            );
        }
    }
    Ok(())
}
