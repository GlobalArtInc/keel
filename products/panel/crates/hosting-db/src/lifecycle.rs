use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::{Expr, Query};
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};
use keel::sdk::system::ContextExt;

use crate::host::{Effects, Errand, begin, commit};
use crate::{database, databases, grant, kept, limit, login, logins, server};

const INTERRUPTED: &str = "hosting.database.error.interrupted";

pub(crate) fn contribution() -> AccountLifecycle {
    AccountLifecycle::new()
        .on_suspend(suspend)
        .on_resume(resume)
        .on_delete(remove)
}

async fn suspend(call: Call<Id>) -> Result<()> {
    switch(&call, login::STATE_ACTIVE, login::STATE_SUSPENDED).await
}

async fn resume(call: Call<Id>) -> Result<()> {
    switch(&call, login::STATE_SUSPENDED, login::STATE_ACTIVE).await
}

async fn switch(call: &Call<Id>, from: &str, to: &str) -> Result<()> {
    let account = call.params().to_string();
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    limit::serialise(tx, &account).await?;
    let rows = login::Entity::find()
        .filter(login::Column::AccountId.eq(account.as_str()))
        .filter(login::within_reach())
        .order_by_asc(login::Column::Name)
        .lock_exclusive()
        .all(tx)
        .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let on_this_host = server::ids_on_this_host(tx).await?;
    let here = rows
        .iter()
        .filter(|row| on_this_host.contains(&row.server_id))
        .count();
    let ids: Vec<String> = rows.into_iter().map(|row| row.id).collect();
    login::Entity::update_many()
        .col_expr(login::Column::Behind, Expr::value(true))
        .filter(login::Column::Id.is_in(ids.clone()))
        .exec(tx)
        .await?;
    let turned = turn(tx, &account, from, to, now).await?;
    let effects = Effects::of(call)?;
    if let Some(task) = call.task() {
        let (sent, later) = if to == login::STATE_SUSPENDED {
            (
                "lock",
                "locked now only when their server still runs, and otherwise once it is on again",
            )
        } else {
            ("unlock", "unlocked once it is on again")
        };
        let mut line = format!(
            "{turned} database user(s) of account {account} turn {to}, and the {sent} goes out to the servers of {} next; on a database server the lock refuses new sessions and the sessions already open stay open",
            ids.len()
        );
        if here > 0 && effects.paused() {
            line.push_str(&format!(
                "; Databases is turned off, so {here} on this server are {later}"
            ));
        }
        task.log(&line).await?;
    }
    call.after_commit(move |ctx| async move { effects.align(&Errand::of(&ctx)?, &ids).await });
    Ok(())
}

async fn turn(tx: &Db, account: &str, from: &str, to: &str, now: DateTime<Utc>) -> Result<u64> {
    Ok(login::Entity::update_many()
        .col_expr(login::Column::State, Expr::value(to))
        .col_expr(login::Column::Behind, Expr::value(true))
        .col_expr(login::Column::UpdatedAt, Expr::value(now))
        .filter(login::Column::AccountId.eq(account))
        .filter(login::Column::State.eq(from))
        .exec(tx)
        .await?
        .rows_affected)
}

pub(crate) async fn catch_up(effects: &Effects, db: &Db, now: DateTime<Utc>) -> Result<()> {
    let kept: Vec<(String, String)> = login::Entity::find()
        .select_only()
        .column(login::Column::AccountId)
        .column(login::Column::State)
        .distinct()
        .filter(login::Column::State.is_in([login::STATE_ACTIVE, login::STATE_SUSPENDED]))
        .order_by_asc(login::Column::AccountId)
        .into_tuple()
        .all(db)
        .await?;
    for (account, state) in kept {
        if let Err(error) = caught_up(effects, db, &account, &state, now).await {
            tracing::error!(
                account,
                error = %error,
                "the database users of an account could not be compared with its state"
            );
        }
    }
    Ok(())
}

fn wanted(serves: bool) -> &'static str {
    if serves {
        login::STATE_ACTIVE
    } else {
        login::STATE_SUSPENDED
    }
}

async fn caught_up(
    effects: &Effects,
    db: &Db,
    account: &str,
    state: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    if state == wanted(effects.in_service(db, account).await?) {
        return Ok(());
    }
    let tx = begin(db).await?;
    limit::serialise(&tx, account).await?;
    let to = wanted(effects.in_service(&tx, account).await?);
    let turned = if state == to {
        0
    } else {
        turn(&tx, account, state, to, now).await?
    };
    commit(tx).await?;
    if turned > 0 {
        tracing::warn!(
            account,
            turned,
            to,
            "database users missed a suspension or a resumption of their account"
        );
    }
    Ok(())
}

async fn remove(call: Call<Id>) -> Result<()> {
    let account = call.params().to_string();
    let tx = call.tx()?;
    limit::refuse_stranding(&call, &account).await?;
    databases::hold_rows(tx, database::Column::AccountId.eq(account.as_str())).await?;
    let users = logins::drop_rows(tx, login::Column::AccountId.eq(account.as_str()), None).await?;
    let gone =
        databases::drop_rows(tx, database::Column::AccountId.eq(account.as_str()), None).await?;
    if let Some(task) = call.task() {
        task.log(&format!(
            "removed {} database(s) and {} database user(s) of account {account}",
            gone.deleted, users.deleted
        ))
        .await?;
        let (settled, unknown): (Vec<_>, Vec<_>) = users
            .left
            .iter()
            .partition(|row| login::exists(&row.state) && !row.behind);
        let (locked, open): (Vec<_>, Vec<_>) = settled
            .into_iter()
            .partition(|row| row.state == login::STATE_SUSPENDED);
        for (rows, left) in [
            (
                locked,
                "stay on their servers locked, and nothing unlocks them; an administrator of the server opens one with ALTER ROLE ... LOGIN",
            ),
            (
                open,
                "stay on their servers and can still sign in; an administrator of the server closes one with ALTER ROLE ... NOLOGIN",
            ),
            (
                unknown,
                "stay on their servers, and no server confirmed their lock; an administrator of the server closes one with ALTER ROLE ... NOLOGIN",
            ),
        ] {
            if !rows.is_empty() {
                task.log(&format!(
                    "taken-over database user(s) {} {left}",
                    on_servers(&rows)
                ))
                .await?;
            }
        }
    }
    logins::drop_after_commit(&call, users)?;
    databases::drop_after_commit(&call, gone)
}

fn on_servers(rows: &[&login::Model]) -> String {
    rows.iter()
        .map(|row| format!("{} on {}", row.name, row.server_id))
        .collect::<Vec<_>>()
        .join(", ")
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
    let waiting = Query::select()
        .column(login::Column::Id)
        .from(login::Entity)
        .cond_where(
            Condition::any()
                .add(login::Column::OnHost.eq(false))
                .add(login::Column::Error.eq(kept::THERE)),
        )
        .to_owned();
    let grants = grant::Entity::update_many()
        .col_expr(grant::Column::State, Expr::value(grant::STATE_ERROR))
        .col_expr(grant::Column::Error, Expr::value(INTERRUPTED))
        .col_expr(grant::Column::Detail, Expr::value(Option::<String>::None))
        .filter(grant::Column::State.eq(grant::STATE_PENDING))
        .filter(grant::Column::DatabaseUserId.not_in_subquery(waiting))
        .exec(db)
        .await?
        .rows_affected;
    if databases + logins + grants > 0 {
        tracing::warn!(
            databases,
            logins,
            grants,
            "rows the last run left pending lost the hook that would have finished them"
        );
    }
    Ok(())
}

pub(crate) fn lock_interrupted(ctx: &Context) -> Result<()> {
    let effects = Effects::at_start(ctx)?;
    let db = ctx.db();
    ctx.spawn(async move {
        if let Err(error) = lock_suspended(&effects, db).await {
            tracing::error!(
                error = %error,
                "the database users of suspended accounts the last run left unfinished could not be read"
            );
        }
    });
    Ok(())
}

async fn lock_suspended(effects: &Effects, db: Db) -> Result<()> {
    let rows = login::Entity::find()
        .filter(login::Column::State.eq(login::STATE_ERROR))
        .filter(login::Column::Error.eq(INTERRUPTED))
        .filter(login::within_reach())
        .order_by_asc(login::Column::Name)
        .all(&db)
        .await?;
    let mut ids = Vec::new();
    for row in rows {
        if !effects.in_service(&db, &row.account_id).await? {
            ids.push(row.id);
        }
    }
    effects.align_at_start(&Errand::at_start(db), ids).await;
    Ok(())
}
