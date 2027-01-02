use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::system::ContextExt;
use keel_host::api::HostExecutor;

use crate::confirm;
use crate::functions::{drop_rows, remove_after_commit};
use crate::host::Effects;
use crate::user;

const INTERRUPTED: &str = "hosting.user.error.interrupted";

pub(crate) async fn interrupted(ctx: &Context) -> Result<()> {
    let now = ctx.require::<dyn Clock>()?.now();
    let moved = user::Entity::update_many()
        .col_expr(user::Column::State, Expr::value(user::STATE_ERROR))
        .col_expr(user::Column::Error, Expr::value(INTERRUPTED))
        .col_expr(user::Column::UpdatedAt, Expr::value(now))
        .filter(user::Column::State.eq(user::STATE_PENDING))
        .exec(&ctx.db())
        .await?
        .rows_affected;
    if moved > 0 {
        tracing::warn!(
            rows = moved,
            "hosting users were still pending when the panel started; the process that made them is gone and they wait for a retry"
        );
    }
    Ok(())
}

pub(crate) async fn unfinished(ctx: Context) -> Result<()> {
    let effects = Effects::started(&ctx)?;
    ctx.spawn(effects.follow(ctx.db()));
    ctx.spawn(Effects::started(&ctx)?.finish_removals(ctx.db()));
    ctx.spawn(Effects::started(&ctx)?.finish_locks(ctx.db()));
    ctx.spawn(confirm::follow(
        ctx.require::<dyn HostExecutor>()?,
        ctx.require::<dyn Clock>()?,
        ctx.db(),
    ));
    Ok(())
}

pub(crate) fn contribution() -> AccountLifecycle {
    AccountLifecycle::new()
        .on_suspend(suspend)
        .on_resume(resume)
        .on_delete(remove)
}

async fn suspend(call: Call<Id>) -> Result<()> {
    switch(&call, user::STATE_ACTIVE, user::STATE_SUSPENDED).await
}

async fn resume(call: Call<Id>) -> Result<()> {
    switch(&call, user::STATE_SUSPENDED, user::STATE_ACTIVE).await
}

async fn switch(call: &Call<Id>, from: &str, to: &str) -> Result<()> {
    let account = call.params().to_string();
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    let ids: Vec<String> = user::Entity::find()
        .filter(user::Column::AccountId.eq(account.as_str()))
        .filter(user::Column::State.eq(from))
        .filter(user::not_refused())
        .all(tx)
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    user::Entity::update_many()
        .col_expr(user::Column::State, Expr::value(to))
        .col_expr(user::Column::Behind, Expr::value(true))
        .col_expr(user::Column::UpdatedAt, Expr::value(now))
        .filter(user::Column::AccountId.eq(account.as_str()))
        .filter(user::Column::State.eq(from))
        .exec(tx)
        .await?;
    let effects = Effects::of(call)?;
    call.after_commit(move |ctx| async move { effects.align(&ctx, &ids).await });
    Ok(())
}

async fn remove(call: Call<Id>) -> Result<()> {
    let account = call.params().to_string();
    let (removed, rows) = drop_rows(&call, user::Column::AccountId.eq(account.as_str())).await?;
    if let Some(task) = call.task() {
        task.log(&format!(
            "removed {removed} hosting user(s) of account {account}"
        ))
        .await?;
    }
    remove_after_commit(&call, rows)
}
