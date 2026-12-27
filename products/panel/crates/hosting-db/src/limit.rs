use keel::prelude::*;
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, PaginatorTrait, QueryFilter, Statement,
};
use keel::sdk::serde_json;
use keel::sdk::system::Texts;

use crate::{DATABASE_LIMIT, LOGIN_LIMIT, database, login};

const SERIALISE: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('hosting_database:' || $1, 0))";
const NAMED: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1 || $2 || ':' || $3, 0))";
pub(crate) const DATABASE_NAME: &str = "hosting_database.database:";
pub(crate) const LOGIN_NAME: &str = "hosting_database.user:";
const TURNED_OFF: &str = "hosting.user.error.turned_off";
const TITLE: &str = "hosting.database.component.title";
const BUSY: &str = "hosting.database.error.user_busy";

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

fn note<P>(call: &Call<P>) -> Result<String> {
    if call.require::<dyn Components>()?.shown("hosting.database") {
        return Ok(String::new());
    }
    let texts = call.require::<dyn Texts>()?;
    let say = |key: &str, params: Value| {
        texts
            .text(&call.principal().lang, key, &params)
            .ok_or_else(|| KeelError::internal("keel.error.internal").param("key", key))
    };
    let name = say(TITLE, json!({}))?;
    Ok(format!(". {}", say(TURNED_OFF, json!({ "name": name }))?))
}
