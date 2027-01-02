mod archive;
mod clean;
mod describe;
mod entity;
mod fetch;
mod found;
mod open;
mod pass;
mod place;
mod problems;
mod read;
mod room;
mod send;
mod service;
mod tell;

use std::collections::BTreeMap;
use std::time::Duration as Span;

use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::Expr;
use keel_sdk::sea_orm::{
    ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect, TransactionTrait,
};
use keel_sdk::system::{Installation, PanelCopies};
use keel_storage::Fault;
use tokio::time::timeout;

use super::shelf::Shelf;
use super::uses::StorageUse;
use crate::backup::unfinished;
use crate::cron::api::CronJob;

pub(in crate::backup) use archive::hex;
pub use fetch::{Fetched, room_for};
use found::Finder;
pub use open::Opened;
pub(super) use pass::awake;
pub(super) use place::{followed, movable};
pub(in crate::backup) use room::ERROR_OPEN;
use service::Ledger;
pub(in crate::backup) use service::copies_of;
pub use service::{Copies, CopyFault, CopyKind, CopyState, CopyView, Parcel};

pub const SEND: &str = "backup.copy.send";
pub const CLEAN: &str = "backup.copy.clean";
pub const PASS: &str = "backup.copy.pass";
pub const TOLD: &str = "backup.copy.told";
pub const FUNCTIONS: [&str; 4] = [SEND, CLEAN, PASS, TOLD];
pub const HOURLY: &str = "backup.copy.hourly";
pub const DAILY: &str = "backup.copy.daily";
const EVERY_HOUR: &str = "23 * * * *";
const EVERY_DAY: &str = "47 3 * * *";
const QUEUED: &str = "queued";
const SENDING: &str = "sending";
const STORED: &str = "stored";
const ERROR: &str = "error";
const DELETING: &str = "deleting";
const TAKING_ROOM: [&str; 3] = [SENDING, STORED, DELETING];
const ROOM_TAKEN: &str = "COALESCE(SUM(bytes), 0)::BIGINT";
const PATIENCE: Span = Span::from_secs(30);
const BEFORE_THE_NEXT_PASS: Duration = Duration::minutes(45);
const ERROR_NO_DATABASE: &str = "keel.error.unavailable";

pub(super) fn register(r: &mut Registrar) {
    let ledger = Arc::new(Ledger::default());
    r.require::<Installation>()
        .provide::<Ledger>(ledger.clone())
        .provide::<dyn Copies>(ledger)
        .provide::<dyn PanelCopies>(Arc::new(Finder))
        .function(send::send())
        .function(clean::clean())
        .function(pass::pass())
        .function(tell::told())
        .contribute(CronJob::new(HOURLY, EVERY_HOUR, |run| async move {
            run.invoke(PASS, json!({ "daily": false })).await.map(drop)
        }))
        .contribute(CronJob::new(DAILY, EVERY_DAY, |run| async move {
            run.invoke(PASS, json!({ "daily": true })).await.map(drop)
        }))
        .contribute(problems::source())
        .start(|ctx| async move {
            unfinished::attached(&ctx)?;
            service::filled(&ctx)
        })
        .ready(|ctx| async move { pass::resumed(&ctx).await });
}

pub(super) async fn count(db: &Db, storage: &str) -> Result<u64> {
    Ok(entity::Entity::find()
        .filter(entity::Column::StorageId.eq(storage))
        .filter(entity::Column::State.is_in([STORED, DELETING]))
        .count(db)
        .await?)
}

#[derive(Clone, Copy, Default)]
pub(super) struct Usage {
    pub used: i64,
    pub copies: u64,
    pub sent_at: Option<DateTime<Utc>>,
}

pub(super) async fn usage(db: &Db, storages: &[String]) -> Result<BTreeMap<String, Usage>> {
    let rows = entity::Entity::find()
        .select_only()
        .column(entity::Column::StorageId)
        .column_as(Expr::cust(ROOM_TAKEN), "used")
        .column_as(
            Expr::cust_with_values("COUNT(*) FILTER (WHERE state = $1)", [STORED]),
            "copies",
        )
        .column_as(entity::Column::StoredAt.max(), "sent_at")
        .filter(entity::Column::StorageId.is_in(storages))
        .filter(entity::Column::State.is_in(TAKING_ROOM))
        .group_by(entity::Column::StorageId)
        .into_tuple::<(String, i64, i64, Option<DateTime<Utc>>)>()
        .all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(storage, used, copies, sent_at)| {
            let usage = Usage {
                used,
                copies: copies.unsigned_abs(),
                sent_at,
            };
            (storage, usage)
        })
        .collect())
}

pub(super) fn uses<P>(call: &Call<P>) -> Result<Vec<StorageUse>> {
    Ok(call.require::<Ledger>()?.parts()?.uses.clone())
}

pub(super) fn shelves<P>(call: &Call<P>) -> Result<Vec<Shelf>> {
    Ok(call.require::<Ledger>()?.parts()?.shelves.clone())
}

fn later(now: DateTime<Utc>) -> DateTime<Utc> {
    now + BEFORE_THE_NEXT_PASS
}

pub(in crate::backup) async fn begin(db: &Db) -> Result<Db> {
    let transaction = db
        .connection()
        .ok_or_else(|| KeelError::unavailable(ERROR_NO_DATABASE))?
        .begin()
        .await?;
    Ok(Db::from_transaction(transaction))
}

pub(in crate::backup) async fn commit(tx: Db) -> Result<()> {
    let transaction = tx
        .into_transaction()
        .ok()
        .flatten()
        .ok_or_else(|| KeelError::unavailable(ERROR_NO_DATABASE))?;
    Ok(transaction.commit().await?)
}

fn halt<P>(call: &Call<P>) -> Result<()> {
    if let Some(task) = call.task()
        && let Some(stop) = task.stop()
    {
        return Err(task.stopped(stop));
    }
    Ok(())
}

async fn brief<T>(work: impl Future<Output = Result<T, Fault>>) -> Result<T, Fault> {
    timeout(PATIENCE, work).await.unwrap_or(Err(Fault::Slow))
}
