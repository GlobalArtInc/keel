use keel::prelude::*;
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, PaginatorTrait, QueryFilter, Statement,
};
use keel::sdk::serde_json;
use keel::sdk::system::Texts;

use crate::component::{ID, TITLE};
use crate::{DATABASE_LIMIT, LOGIN_LIMIT, database, login, server};

const SERIALISE: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('hosting_database:' || $1, 0))";
const NAMED: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1 || $2 || ':' || $3, 0))";
pub(crate) const DATABASE_NAME: &str = "hosting_database.database:";
pub(crate) const LOGIN_NAME: &str = "hosting_database.user:";
const TURNED_OFF: &str = "hosting.user.error.turned_off";
const BUSY: &str = "hosting.database.error.user_busy";
const ACCOUNT_TURNED_OFF: &str = "hosting.database.error.account_turned_off";

pub(crate) async fn databases<P>(call: &Call<P>, account: &Id) -> Result<()> {
    let account = serialised(call, account).await?;
    let kept = databases_kept(call.tx()?, &account).await?;
    call.check_limit(DATABASE_LIMIT, kept).await
}

pub(crate) async fn logins<P>(call: &Call<P>, account: &Id) -> Result<()> {
    let account = serialised(call, account).await?;
    let kept = logins_kept(call.tx()?, &account).await?;
    call.check_limit(LOGIN_LIMIT, kept).await
}

async fn databases_kept<C: ConnectionTrait>(db: &C, account: &str) -> Result<u64> {
    Ok(database::Entity::find()
        .filter(database::Column::AccountId.eq(account))
        .count(db)
        .await?)
}

async fn logins_kept<C: ConnectionTrait>(db: &C, account: &str) -> Result<u64> {
    Ok(login::Entity::find()
        .filter(login::Column::AccountId.eq(account))
        .count(db)
        .await?)
}

pub(crate) fn database_usage() -> LimitUsage {
    LimitUsage::counting(DATABASE_LIMIT, |account, db| async move {
        databases_kept(&db, &account.to_string()).await
    })
}

pub(crate) fn login_usage() -> LimitUsage {
    LimitUsage::counting(LOGIN_LIMIT, |account, db| async move {
        logins_kept(&db, &account.to_string()).await
    })
}

async fn serialised<P>(call: &Call<P>, account: &Id) -> Result<String> {
    let account = account.to_string();
    serialise(call.tx()?, &account).await?;
    Ok(account)
}

pub(crate) async fn serialise<C: ConnectionTrait>(db: &C, account: &str) -> Result<()> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        SERIALISE,
        [account.into()],
    ))
    .await?;
    Ok(())
}

pub(crate) async fn hold_name<C: ConnectionTrait>(
    db: &C,
    space: &str,
    server: &str,
    name: &str,
) -> Result<()> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        NAMED,
        [space.into(), server.into(), name.into()],
    ))
    .await?;
    Ok(())
}

pub(crate) async fn refuse_busy_users(call: Call<Value>) -> Result<()> {
    let ids: Vec<Id> = serde_json::from_value(call.params()["ids"].clone())?;
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let tx = call.tx()?;
    let databases = database::Entity::find()
        .filter(database::Column::UserId.is_in(ids.clone()))
        .count(tx)
        .await?;
    let logins = login::Entity::find()
        .filter(login::Column::UserId.is_in(ids))
        .count(tx)
        .await?;
    if databases == 0 && logins == 0 {
        Ok(())
    } else {
        Err(KeelError::conflict(BUSY)
            .field("ids")
            .param("databases", databases)
            .param("users", logins)
            .param("note", note(&call)?))
    }
}

pub(crate) async fn refuse_stranded(call: Call<Value>) -> Result<()> {
    let account: Id = serde_json::from_value(call.params()["id"].clone())?;
    refuse_stranding(&call, &account.to_string()).await
}

pub(crate) async fn refuse_stranding<P>(call: &Call<P>, account: &str) -> Result<()> {
    if !call.require::<dyn Components>()?.paused(ID) {
        return Ok(());
    }
    let tx = call.tx()?;
    let here = server::ids_on_this_host(tx).await?;
    let databases = database::Entity::find()
        .filter(database::Column::ServerId.is_in(here.clone()))
        .filter(database::Column::AccountId.eq(account))
        .all(tx)
        .await?;
    let logins = login::Entity::find()
        .filter(login::Column::ServerId.is_in(here))
        .filter(login::Column::AccountId.eq(account))
        .all(tx)
        .await?;
    let databases = databases
        .iter()
        .filter(|row| database::sends_drop(row))
        .count();
    let logins = logins.iter().filter(|row| login::sends_drop(row)).count();
    if databases == 0 && logins == 0 {
        return Ok(());
    }
    Err(KeelError::conflict(ACCOUNT_TURNED_OFF)
        .param("databases", databases)
        .param("users", logins)
        .param("name", say(call, TITLE, json!({}))?))
}

fn note<P>(call: &Call<P>) -> Result<String> {
    if call.require::<dyn Components>()?.shown(ID) {
        return Ok(String::new());
    }
    let name = say(call, TITLE, json!({}))?;
    let text = say(call, TURNED_OFF, json!({ "name": name }))?;
    Ok(format!(". {text}"))
}

fn say<P>(call: &Call<P>, key: &str, params: Value) -> Result<String> {
    call.require::<dyn Texts>()?
        .text(&call.principal().lang, key, &params)
        .ok_or_else(|| KeelError::internal("keel.error.internal").param("key", key))
}
