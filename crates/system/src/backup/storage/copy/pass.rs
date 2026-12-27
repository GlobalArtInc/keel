use std::collections::BTreeSet;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::{Expr, LockType};
use keel_sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};
use keel_sdk::system::ContextExt;

use super::clean::unfinished;
use super::entity::{Column, Entity};
use super::service::Ledger;
use super::{DELETING, PASS, QUEUED, SENDING, begin, commit};
use crate::backup::storage::{MANAGE, entity as storage};

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupCopyRound")]
struct Round {
    #[serde(default)]
    daily: bool,
}

#[derive(Default, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupCopyPassed")]
struct Passed {
    returned: u64,
    expired: u64,
}

pub(super) fn pass() -> FunctionDef {
    function::<Round, Passed>(PASS)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .internal()
        .handler(|call: Call<Round>| async move {
            let ledger = call.require::<Ledger>()?;
            passed(call.tx()?, &ledger, call.params().daily).await
        })
}

pub(super) async fn resumed(ctx: &Context) -> Result<()> {
    let ledger = ctx.require::<Ledger>()?;
    let resumed = async {
        let tx = begin(&ctx.db()).await?;
        passed(&tx, &ledger, false).await?;
        commit(tx).await
    };
    if let Err(error) = resumed.await {
        tracing::error!(error = %error, "the copies on their way could not be taken up again; the hourly pass does it");
    }
    Ok(())
}

async fn passed(tx: &Db, ledger: &Ledger, is_daily: bool) -> Result<Passed> {
    let now = ledger.parts()?.clock.now();
    let storages: Vec<String> = storage::Entity::find()
        .order_by_asc(storage::Column::Id)
        .lock(LockType::KeyShare)
        .all(tx)
        .await?
        .into_iter()
        .map(|storage| storage.id)
        .collect();
    let passed = Passed {
        returned: returned(tx, ledger, now).await?,
        expired: Entity::update_many()
            .col_expr(Column::State, Expr::value(DELETING))
            .col_expr(Column::UpdatedAt, Expr::value(now))
            .filter(Column::ExpiresAt.lte(now))
            .filter(Column::State.ne(DELETING))
            .exec(tx)
            .await?
            .rows_affected,
    };
    let due = Condition::all()
        .add(Column::State.eq(QUEUED))
        .add(Column::NextAt.lte(now));
    let due = having(tx, due).await?;
    let left = having(tx, unfinished()).await?;
    for storage in &storages {
        if due.contains(storage) && !ledger.is_busy(storage) {
            ledger.send(tx, storage, true).await?;
        }
        if is_daily || left.contains(storage) {
            ledger.clean(tx, storage, is_daily).await?;
        }
    }
    Ok(passed)
}

async fn returned(tx: &Db, ledger: &Ledger, now: DateTime<Utc>) -> Result<u64> {
    let sending: Vec<(String, i32)> = Entity::find()
        .select_only()
        .column(Column::Id)
        .column(Column::Attempts)
        .filter(Column::State.eq(SENDING))
        .into_tuple()
        .all(tx)
        .await?;
    let mut returned = 0;
    for (id, attempts) in sending {
        if ledger.is_live(&id) {
            continue;
        }
        returned += Entity::update_many()
            .col_expr(Column::State, Expr::value(QUEUED))
            .col_expr(Column::NextAt, Expr::value(now))
            .col_expr(Column::UpdatedAt, Expr::value(now))
            .filter(Column::Id.eq(id))
            .filter(Column::State.eq(SENDING))
            .filter(Column::Attempts.eq(attempts))
            .exec(tx)
            .await?
            .rows_affected;
    }
    if returned > 0 {
        tracing::warn!(
            copies = returned,
            "copies whose sending is over were still marked as being sent; they go again"
        );
    }
    Ok(returned)
}

async fn having(tx: &Db, which: Condition) -> Result<BTreeSet<String>> {
    let storages: Vec<String> = Entity::find()
        .select_only()
        .column(Column::StorageId)
        .distinct()
        .filter(which)
        .into_tuple()
        .all(tx)
        .await?;
    Ok(storages.into_iter().collect())
}
