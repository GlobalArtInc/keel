use std::collections::BTreeSet;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::{Expr, LockBehavior, LockType, PgFunc, SimpleExpr};
use keel_sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};
use keel_sdk::system::ContextExt;

use super::clean::unfinished;
use super::entity::{Column, Entity};
use super::send::ERROR_STOPPED;
use super::service::Ledger;
use super::{DELETING, PASS, QUEUED, SENDING, begin, commit};
use crate::backup::storage::reason::kept;
use crate::backup::storage::{MANAGE, WORKS, entity as storage};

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Moment {
    Start,
    Hour,
    Day,
}

pub(super) fn pass() -> FunctionDef {
    function::<Round, Passed>(PASS)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .internal()
        .handler(|call: Call<Round>| async move {
            let ledger = call.require::<Ledger>()?;
            let moment = if call.params().daily {
                Moment::Day
            } else {
                Moment::Hour
            };
            passed(call.tx()?, &ledger, moment).await
        })
}

pub(super) async fn resumed(ctx: &Context) -> Result<()> {
    let ledger = ctx.require::<Ledger>()?;
    let resumed = async {
        let tx = begin(&ctx.db()).await?;
        passed(&tx, &ledger, Moment::Start).await?;
        commit(tx).await
    };
    if let Err(error) = resumed.await {
        tracing::error!(error = %error, "the copies on their way could not be taken up again; the hourly pass does it");
    }
    Ok(())
}

pub(in crate::backup::storage) async fn awake<P>(call: &Call<P>, storage: &str) -> Result<()> {
    let ledger = call.require::<Ledger>()?;
    let now = ledger.parts()?.clock.now();
    let tx = call.tx()?;
    let waiting = Condition::all()
        .add(Column::StorageId.eq(storage))
        .add(Column::State.eq(QUEUED));
    let waiting = names(free(tx, waiting).await?);
    if due_now(tx, waiting, now).await? > 0 {
        ledger.send(tx, storage, false).await?;
    }
    Ok(())
}

async fn passed(tx: &Db, ledger: &Ledger, moment: Moment) -> Result<Passed> {
    let now = ledger.parts()?.clock.now();
    let storages = storage::Entity::find()
        .order_by_asc(storage::Column::Id)
        .lock(LockType::KeyShare)
        .all(tx)
        .await?;
    let passed = Passed {
        returned: returned(tx, ledger, now).await?,
        expired: expired(tx, now).await?,
    };
    if moment == Moment::Start {
        let stopped = Condition::all()
            .add(Column::State.eq(QUEUED))
            .add(Column::Error.eq(kept(&KeelError::unavailable(ERROR_STOPPED))));
        let stopped = names(free(tx, stopped).await?);
        due_now(tx, stopped, now).await?;
    }
    let due = Condition::all()
        .add(Column::State.eq(QUEUED))
        .add(Column::NextAt.lte(now));
    let due = having(tx, due).await?;
    let left = having(tx, unfinished()).await?;
    for storage in &storages {
        let id = storage.id.as_str();
        if (due.contains(id) || storage.state != WORKS) && !ledger.is_busy(id) {
            ledger.send(tx, id, true).await?;
        }
        if moment == Moment::Day || left.contains(id) {
            ledger.clean(tx, id, moment == Moment::Day).await?;
        }
    }
    Ok(passed)
}

async fn returned(tx: &Db, ledger: &Ledger, now: DateTime<Utc>) -> Result<u64> {
    let sending = Condition::all().add(Column::State.eq(SENDING));
    let mut lost = names(free(tx, sending).await?);
    lost.retain(|id| !ledger.is_live(id));
    let returned = due_now(tx, lost, now).await?;
    if returned > 0 {
        tracing::warn!(
            copies = returned,
            "copies whose sending is over were still marked as being sent; they go again"
        );
    }
    Ok(returned)
}

async fn expired(tx: &Db, now: DateTime<Utc>) -> Result<u64> {
    let over = Condition::all()
        .add(Column::ExpiresAt.lte(now))
        .add(Column::State.ne(DELETING));
    let (untried, tried): (Vec<_>, Vec<_>) = free(tx, over)
        .await?
        .into_iter()
        .partition(|(_, attempts)| *attempts == 0);
    let deleted = Entity::delete_many()
        .filter(among(names(untried)))
        .exec(tx)
        .await?;
    let marked = Entity::update_many()
        .col_expr(Column::State, Expr::value(DELETING))
        .col_expr(Column::UpdatedAt, Expr::value(now))
        .filter(among(names(tried)))
        .exec(tx)
        .await?;
    Ok(deleted.rows_affected + marked.rows_affected)
}

async fn free(tx: &Db, which: Condition) -> Result<Vec<(String, i32)>> {
    Ok(Entity::find()
        .select_only()
        .column(Column::Id)
        .column(Column::Attempts)
        .filter(which)
        .order_by_asc(Column::Id)
        .lock_with_behavior(LockType::Update, LockBehavior::SkipLocked)
        .into_tuple::<(String, i32)>()
        .all(tx)
        .await?)
}

pub(super) async fn due_now(tx: &Db, ids: Vec<String>, now: DateTime<Utc>) -> Result<u64> {
    let due = Entity::update_many()
        .col_expr(Column::State, Expr::value(QUEUED))
        .col_expr(Column::NextAt, Expr::value(now))
        .col_expr(Column::UpdatedAt, Expr::value(now))
        .filter(among(ids))
        .exec(tx)
        .await?;
    Ok(due.rows_affected)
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

fn names(rows: Vec<(String, i32)>) -> Vec<String> {
    rows.into_iter().map(|(id, _)| id).collect()
}

fn among(ids: Vec<String>) -> SimpleExpr {
    Column::Id.into_expr().eq(PgFunc::any(ids))
}
