use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use keel_system::backup::api::Copies;

use super::apart::let_go_of_the_gone;
use super::row::{ActiveModel, Column, Entity, Model, RUNNING};
use super::send::{send, stay};
use super::shelf::OfADatabase;
use super::vault::Vault;
use super::{PROBLEM, SOURCE, withdrawn};
use crate::away::Sent;
use crate::count::{Moment, count};
use crate::plan::Plan;
use crate::run::{INTERRUPTED, Taking};
use crate::tend::{Tended, calm};
use crate::{STATE_ACTIVE, STATE_ERROR};

pub(crate) async fn interrupted(
    db: &Db,
    now: DateTime<Utc>,
    taking: &Taking,
    vault: &Vault,
) -> Result<()> {
    let left = interrupt(db, now, taking).await?;
    if left > 0 {
        tracing::warn!(
            rows = left,
            "copies of databases whose tasks are over were still being made; they are errors now"
        );
    }
    let left = withdrawn::interrupt(db, now, taking).await?;
    if left > 0 {
        tracing::warn!(
            rows = left,
            "copies of databases were still being put back by tasks that are over; the hourly job removes what they left on the servers"
        );
    }
    let removed = sweep(taking, vault).await?;
    if removed > 0 {
        tracing::warn!(
            files = removed,
            "removed the files that copies of databases cut short had left"
        );
    }
    Ok(())
}

pub(super) async fn interrupt(db: &Db, now: DateTime<Utc>, taking: &Taking) -> Result<u64> {
    let mut left: Vec<String> = Entity::find()
        .select_only()
        .column(Column::Id)
        .filter(Column::State.eq(RUNNING))
        .into_tuple()
        .all(db)
        .await?;
    left.retain(|id| !taking.ids().contains(id));
    if left.is_empty() {
        return Ok(0);
    }
    Ok(Entity::update_many()
        .set(ActiveModel {
            state: Set(STATE_ERROR.to_owned()),
            error: Set(Some(INTERRUPTED.to_owned())),
            finished_at: Set(Some(now)),
            ..Default::default()
        })
        .filter(Column::Id.is_in(left))
        .filter(Column::State.eq(RUNNING))
        .exec(db)
        .await?
        .rows_affected)
}

async fn sweep(taking: &Taking, vault: &Vault) -> Result<usize> {
    let mut cut = vault.drafts().await?;
    cut.retain(|id| !taking.ids().contains(id));
    for id in &cut {
        vault.discard(id).await?;
    }
    Ok(cut.len())
}

pub(crate) async fn unknown(db: &Db, vault: &Vault) -> Result<()> {
    let mut files = vault.files().await?;
    if files.is_empty() {
        return Ok(());
    }
    let named: Vec<String> = Entity::find()
        .select_only()
        .column(Column::File)
        .into_tuple()
        .all(db)
        .await?;
    for file in &named {
        files.remove(file);
    }
    if !files.is_empty() {
        let directory = vault.directory()?;
        tracing::warn!(
            files = files.len(),
            directory = %directory.display(),
            "copies of databases the panel has no record of stay in their directory; when none of them is needed, delete them by hand"
        );
    }
    Ok(())
}

pub(crate) async fn total(db: &Db) -> Result<u64> {
    Ok(Entity::find().count(db).await?)
}

pub(crate) async fn storages(db: &Db) -> Result<Vec<String>> {
    Ok(Entity::find()
        .select_only()
        .column(Column::StorageId)
        .distinct()
        .filter(Column::StorageId.is_not_null())
        .into_tuple()
        .all(db)
        .await?)
}

pub(crate) async fn come_home(tx: &Db, gone: &[String]) -> Result<()> {
    let left: Vec<String> = Entity::find()
        .select_only()
        .column(Column::Id)
        .filter(Column::StorageId.is_in(gone))
        .order_by_asc(Column::Id)
        .lock_exclusive()
        .into_tuple()
        .all(tx)
        .await?;
    if left.is_empty() {
        return Ok(());
    }
    Entity::update_many()
        .set(ActiveModel {
            storage_id: Set(None),
            unsent: Set(None),
            ..Default::default()
        })
        .filter(Column::Id.is_in(left))
        .exec(tx)
        .await?;
    Ok(())
}

pub(crate) async fn tended<P>(call: &Call<P>, done: &mut Tended) -> Result<()> {
    let db = call.db();
    let vault = call.require::<Vault>()?;
    let taking = call.require::<Taking>()?;
    let now = call.require::<dyn Clock>()?.now();
    let mut outcome = interrupted(db, now, &taking, &vault).await;
    outcome = outcome.and(let_go_of_the_gone(call).await);
    outcome = outcome.and(withdrawn::tended(call).await);
    for row in unsent(call).await? {
        match offered(call, &row).await {
            Ok(Sent::Queued) => done.queued += 1,
            Ok(Sent::Nowhere | Sent::Refused) => {}
            Err(error) => outcome = outcome.and(Err(error)),
        }
    }
    let mut waiting = BTreeSet::new();
    for shelf in shelves(db).await? {
        match count(call, &shelf, &*vault, Moment::Hour).await {
            Ok(counted) => {
                done.removed += u64::try_from(counted.removed).unwrap_or(u64::MAX);
                if counted.is_waiting {
                    waiting.insert(shelf.subject());
                }
            }
            Err(error) => {
                tracing::error!(
                    server = %shelf.server,
                    database = %shelf.database,
                    error = %error,
                    "the copies of a database could not be counted"
                );
                waiting.insert(shelf.subject());
                outcome = outcome.and(Err(error));
            }
        }
    }
    calm(call, PROBLEM, &waiting).await?;
    outcome
}

async fn offered<P>(call: &Call<P>, row: &Model) -> Result<Sent> {
    let plan = Plan::of_server(call.db(), &row.server_id).await?;
    if plan.remote.is_none() {
        stay(call, row).await?;
        return Ok(Sent::Nowhere);
    }
    send(call, row).await
}

async fn shelves(db: &Db) -> Result<Vec<OfADatabase>> {
    let shelves: Vec<(String, String, Option<String>)> = Entity::find()
        .select_only()
        .column(Column::ServerId)
        .column(Column::Database)
        .column(Column::DatabaseId)
        .distinct()
        .filter(Column::State.eq(STATE_ACTIVE))
        .filter(
            Condition::any()
                .add(Column::StorageId.is_not_null())
                .add(Column::Local.eq(false)),
        )
        .into_tuple()
        .all(db)
        .await?;
    Ok(shelves
        .into_iter()
        .map(|(server, database, database_id)| OfADatabase {
            server,
            database,
            database_id,
        })
        .collect())
}

async fn unsent<P>(call: &Call<P>) -> Result<Vec<Model>> {
    let db = call.db();
    let mut rows = Entity::find()
        .filter(Column::State.eq(STATE_ACTIVE))
        .filter(Column::Local.eq(true))
        .filter(Column::StorageId.is_not_null())
        .all(db)
        .await?;
    if rows.is_empty() {
        return Ok(rows);
    }
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let known: BTreeSet<String> = call
        .require::<dyn Copies>()?
        .of(db, SOURCE, &ids)
        .await?
        .into_iter()
        .map(|copy| copy.source_id)
        .collect();
    rows.retain(|row| !known.contains(&row.id));
    Ok(rows)
}
