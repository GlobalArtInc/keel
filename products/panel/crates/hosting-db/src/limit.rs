use keel::prelude::*;
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, PaginatorTrait, QueryFilter, Statement,
};
use keel::sdk::serde_json;

use crate::{DATABASE_LIMIT, LOGIN_LIMIT, database, login};

const SERIALISE: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('hosting_database:' || $1, 0))";
const NAMED: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1 || $2, 0))";
pub(crate) const DATABASE_NAME: &str = "hosting_database.database:";
pub(crate) const LOGIN_NAME: &str = "hosting_database.user:";
const BUSY: &str = "hosting.database.error.user_busy";

pub(crate) async fn databases<P>(call: &Call<P>, account: &Id) -> Result<()> {
    let account = serialised(call, account).await?;
    let kept = database::Entity::find()
        .filter(database::Column::AccountId.eq(account))
        .count(call.tx()?)
        .await?;
    call.check_limit(DATABASE_LIMIT, kept).await
}

pub(crate) async fn logins<P>(call: &Call<P>, account: &Id) -> Result<()> {
    let account = serialised(call, account).await?;
    let kept = login::Entity::find()
        .filter(login::Column::AccountId.eq(account))
        .count(call.tx()?)
        .await?;
    call.check_limit(LOGIN_LIMIT, kept).await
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

pub(crate) async fn hold_name<C: ConnectionTrait>(db: &C, space: &str, name: &str) -> Result<()> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        NAMED,
        [space.into(), name.into()],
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
            .param("users", logins))
    }
}
