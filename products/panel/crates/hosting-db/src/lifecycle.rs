use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::host::Effects;
use crate::{database, databases, limit, login, logins};

const INTERRUPTED: &str = "hosting.database.error.interrupted";

pub(crate) fn contribution() -> AccountLifecycle {
    AccountLifecycle::new()
        .on_suspend(suspend)
        .on_resume(resume)
        .on_delete(remove)
}

async fn suspend(call: Call<Id>) -> Result<()> {
    switch(&call, login::STATE_ACTIVE, login::STATE_SUSPENDED, true).await
}

async fn resume(call: Call<Id>) -> Result<()> {
    switch(&call, login::STATE_SUSPENDED, login::STATE_ACTIVE, false).await
}

async fn switch(call: &Call<Id>, from: &str, to: &str, locked: bool) -> Result<()> {
    let account = call.params().to_string();
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    limit::serialise(tx, &account).await?;
    let names: Vec<String> = login::Entity::find()
        .filter(login::Column::AccountId.eq(account.as_str()))
        .filter(login::Column::State.eq(from))
        .filter(login::not_refused())
        .all(tx)
        .await?
        .into_iter()
        .map(|row| row.name)
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    login::Entity::update_many()
        .col_expr(login::Column::State, Expr::value(to))
        .col_expr(login::Column::UpdatedAt, Expr::value(now))
        .filter(login::Column::AccountId.eq(account.as_str()))
        .filter(login::Column::State.eq(from))
        .exec(tx)
        .await?;
    let effects = Effects::of(call)?;
    call.after_commit(move |ctx| async move { effects.lock(&ctx, &names, locked).await });
    Ok(())
}

async fn remove(call: Call<Id>) -> Result<()> {
    let account = call.params().to_string();
    let tx = call.tx()?;
    databases::hold_rows(tx, database::Column::AccountId.eq(account.as_str())).await?;
    let (logins_removed, users) =
        logins::drop_rows(tx, login::Column::AccountId.eq(account.as_str())).await?;
    let (databases_removed, gone) =
        databases::drop_rows(tx, database::Column::AccountId.eq(account.as_str())).await?;
    if let Some(task) = call.task() {
        task.log(&format!(
            "removed {databases_removed} database(s) and {logins_removed} database user(s) of account {account}"
        ))
        .await?;
    }
    logins::drop_after_commit(&call, users)?;
    databases::drop_after_commit(&call, gone)
}

pub(crate) async fn interrupt(db: &Db, now: DateTime<Utc>) -> Result<()> {
    let databases = database::Entity::update_many()
        .col_expr(database::Column::State, Expr::value(database::STATE_ERROR))
        .col_expr(database::Column::Error, Expr::value(INTERRUPTED))
        .col_expr(database::Column::UpdatedAt, Expr::value(now))
        .filter(database::Column::State.eq(database::STATE_PENDING))
        .exec(db)
        .await?
        .rows_affected;
    let logins = login::Entity::update_many()
        .col_expr(login::Column::State, Expr::value(login::STATE_ERROR))
        .col_expr(login::Column::Error, Expr::value(INTERRUPTED))
        .col_expr(login::Column::UpdatedAt, Expr::value(now))
        .filter(login::Column::State.eq(login::STATE_PENDING))
        .exec(db)
        .await?
        .rows_affected;
    if databases + logins > 0 {
        tracing::warn!(
            databases,
            logins,
            "rows the last run left pending lost the hook that would have finished them"
        );
    }
    Ok(())
}
