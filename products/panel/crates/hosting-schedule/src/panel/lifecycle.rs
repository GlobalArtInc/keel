use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
use keel_host::api::Origin;
use keel_hosting_users::api::HostingUserWatch;

use super::entity::task;
use super::keeper::Keeper;
use super::{COMPONENT, LIMIT, STATE_PENDING};
use crate::PRODUCT;

const BACKUP: &str = "hosting_schedule.confirmed";

pub(crate) fn deliver_after_commit<P>(
    call: &Call<P>,
    keeper: Arc<Keeper>,
    names: BTreeSet<String>,
) {
    if names.is_empty() {
        return;
    }
    call.after_commit(move |ctx| async move {
        let origin = Origin::new(PRODUCT, ctx.principal(), ctx.request_id());
        keeper.deliver(ctx.db()?, &origin, names).await;
        Ok(())
    });
}

pub(crate) fn account(keeper: Arc<Keeper>) -> AccountLifecycle {
    let suspending = Arc::clone(&keeper);
    let resuming = Arc::clone(&keeper);
    AccountLifecycle::new()
        .on_suspend(move |call: Call<Id>| {
            let keeper = Arc::clone(&suspending);
            async move { switch(&call, keeper).await }
        })
        .on_resume(move |call: Call<Id>| {
            let keeper = Arc::clone(&resuming);
            async move { switch(&call, keeper).await }
        })
        .on_delete(move |call: Call<Id>| {
            let keeper = Arc::clone(&keeper);
            async move { remove(&call, keeper).await }
        })
}

pub(crate) fn users(keeper: Arc<Keeper>) -> HostingUserWatch {
    HostingUserWatch::new(move |_| {
        let keeper = Arc::clone(&keeper);
        async move {
            keeper.sweep_soon();
            Ok(())
        }
    })
}

async fn switch(call: &Call<Id>, keeper: Arc<Keeper>) -> Result<()> {
    let tx = call.tx()?;
    let account = call.params().to_string();
    let owned = task::Entity::find().filter(task::Column::AccountId.eq(account.as_str()));
    let names = keeper.names_of(tx, owned).await?;
    if names.is_empty() {
        return Ok(());
    }
    let now = call.require::<dyn Clock>()?.now();
    task::Entity::update_many()
        .col_expr(task::Column::State, Expr::value(STATE_PENDING))
        .col_expr(task::Column::UpdatedAt, Expr::value(now))
        .filter(task::Column::AccountId.eq(account.as_str()))
        .filter(task::Column::Confirmed.eq(true))
        .exec(tx)
        .await?;
    deliver_after_commit(call, keeper, names);
    Ok(())
}

async fn remove(call: &Call<Id>, keeper: Arc<Keeper>) -> Result<()> {
    let tx = call.tx()?;
    let account = call.params().to_string();
    let owned = task::Entity::find().filter(task::Column::AccountId.eq(account.as_str()));
    let names = keeper.names_of(tx, owned).await?;
    let gone = task::Entity::delete_many()
        .filter(task::Column::AccountId.eq(account.as_str()))
        .exec(tx)
        .await?
        .rows_affected;
    if gone > 0
        && let Some(task) = call.task()
    {
        task.log(&format!(
            "removed {gone} scheduled task(s) of account {account}"
        ))
        .await?;
    }
    deliver_after_commit(call, keeper, names);
    Ok(())
}

pub(crate) fn component() -> ComponentDef {
    ComponentDef::new(COMPONENT, "hosting.schedule.component.title")
        .icon("clock")
        .order(80)
        .covers(["hosting_schedule"])
        .pause("hosting.schedule.component.keeps")
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let tasks = task::Entity::find().count(call.db()).await?;
    Ok(ComponentFacts::new().holds("hosting.schedule.component.tasks", tasks))
}

pub(crate) fn usage() -> LimitUsage {
    LimitUsage::counting(LIMIT, |owner, db| async move {
        Ok(task::Entity::find()
            .filter(task::Column::AccountId.eq(owner.to_string()))
            .count(&db)
            .await?)
    })
}

pub(crate) fn backup() -> BackupSource {
    BackupSource::new(BACKUP, |_| async { Ok(()) })
        .restore(|_| async { Ok(()) })
        .forget("hosting_schedule_task", "confirmed")
}
