use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::serde_json;
use keel::sdk::system::ContextExt;
use keel_host::api::{HostExecutor, Origin};

use crate::{PRODUCT, backup, run, schedule};

pub(crate) async fn interrupted(ctx: &Context) -> Result<()> {
    let now = ctx.require::<dyn Clock>()?.now();
    let taking = ctx.require::<run::Taking>()?;
    let moved = run::interrupt(&ctx.db(), now, &taking).await?;
    if moved > 0 {
        tracing::warn!(
            rows = moved,
            "site backups were still pending when the panel started; the tasks that made them are gone"
        );
    }
    let started = Id::generate();
    let executor = ctx.require::<dyn HostExecutor>()?;
    ctx.spawn(async move {
        let host = executor.on(Origin::installation(PRODUCT, &started.to_string()));
        match run::sweep_dumps(&host, &started).await {
            Ok(0) => {}
            Ok(files) => tracing::warn!(
                files,
                "removed the dumps that site backups and restores cut short by the last stop had left"
            ),
            Err(error) => tracing::error!(
                error = %error,
                "the dumps left by site backups and restores cut short by the last stop were not all removed; the next start tries again"
            ),
        }
    });
    Ok(())
}

pub(crate) fn contribution() -> AccountLifecycle {
    AccountLifecycle::new().on_delete(|call: Call<Id>| async move {
        let account = call.params().to_string();
        let tx = call.tx()?;
        schedule::Entity::delete_many()
            .filter(schedule::Column::AccountId.eq(account.as_str()))
            .exec(tx)
            .await?;
        let files = run::drop_backups(tx, backup::Column::AccountId.eq(account.as_str())).await?;
        if let Some(task) = call.task() {
            task.log(&format!(
                "removed {} site backup(s) of account {account}",
                files.len()
            ))
            .await?;
        }
        run::forget_after_commit(&call, files)
    })
}

pub(crate) async fn forget_sites(call: Call<Value>) -> Result<()> {
    let ids: Vec<Id> = serde_json::from_value(call.params()["ids"].clone())?;
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let tx = call.tx()?;
    schedule::Entity::delete_many()
        .filter(schedule::Column::SiteId.is_in(ids.clone()))
        .exec(tx)
        .await?;
    let files = run::drop_backups(tx, backup::Column::SiteId.is_in(ids)).await?;
    run::forget_after_commit(&call, files)
}
