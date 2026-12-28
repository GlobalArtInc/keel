use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::serde_json;
use keel::sdk::system::ContextExt;
use keel_host::api::{HostExecutor, Origin};
use keel_system::backup::api::Copies;

use crate::databases::Vault;
use crate::{PRODUCT, backup, databases, part, rebuild, run, schedule};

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
    let vault = ctx.require::<Vault>()?;
    vault.attach(ctx.data_dir())?;
    if let Err(error) = databases::interrupted(&ctx.db(), now, &taking, &vault).await {
        tracing::error!(
            error = %error,
            "what copies of databases cut short by the last stop had left was not all cleared; the hourly job tries again"
        );
    }
    if let Err(error) = databases::unknown(&ctx.db(), &vault).await {
        tracing::error!(
            error = %error,
            "whether there are copies of databases the panel has no record of could not be found out"
        );
    }
    let started = Id::generate();
    let executor = ctx.require::<dyn HostExecutor>()?;
    ctx.spawn(async move {
        let host = executor.on(Origin::installation(PRODUCT, &started.to_string()));
        for (root, run_of) in run::LEFT_BEHIND {
            match run::sweep(&host, root, run_of, &started).await {
                Ok(0) => {}
                Ok(files) => tracing::warn!(
                    root,
                    files,
                    "removed the files that site backups and restores cut short by the last stop had left"
                ),
                Err(error) => tracing::error!(
                    root,
                    error = %error,
                    "the files left by site backups and restores cut short by the last stop were not all removed; the next start tries again"
                ),
            }
        }
    });
    Ok(())
}

pub(crate) fn contribution() -> AccountLifecycle {
    AccountLifecycle::new().on_delete(|call: Call<Id>| async move {
        let account = call.params().to_string();
        let tx = call.tx()?;
        let copies = call.require::<dyn Copies>()?;
        let now = call.require::<dyn Clock>()?.now();
        rebuild::forget(tx, rebuild::Column::AccountId.eq(account.as_str())).await?;
        let theirs = backup::Column::AccountId.eq(account.as_str());
        part::locked(tx, theirs.clone()).await?;
        let left = databases::forget_account(tx, &account).await?;
        let parted = part::with_the_site(tx, copies.as_ref(), now, theirs).await?;
        schedule::Entity::delete_many()
            .filter(schedule::Column::AccountId.eq(account.as_str()))
            .exec(tx)
            .await?;
        if let Some(task) = call.task() {
            task.log(&format!(
                "removed {} site backup(s) of account {account}, {left} database copy(ies) stay",
                parted.backups
            ))
            .await?;
        }
        run::forget_after_commit(&call, parted.files)
    })
}

pub(crate) async fn forget_sites(call: Call<Value>) -> Result<()> {
    let ids: Vec<Id> = serde_json::from_value(call.params()["ids"].clone())?;
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let tx = call.tx()?;
    let copies = call.require::<dyn Copies>()?;
    let now = call.require::<dyn Clock>()?.now();
    rebuild::forget(tx, rebuild::Column::SiteId.is_in(ids.clone())).await?;
    let theirs = backup::Column::SiteId.is_in(ids.clone());
    let parted = part::with_the_site(tx, copies.as_ref(), now, theirs).await?;
    schedule::Entity::delete_many()
        .filter(schedule::Column::SiteId.is_in(ids))
        .exec(tx)
        .await?;
    run::forget_after_commit(&call, parted.files)
}
