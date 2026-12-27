use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use keel_hosting_db::api::RemotePostgres;
use keel_system::backup::api::Copies;

use super::row::{ActiveModel, Column, Entity, Model};
use super::shelf::{change, locked};
use super::vault::Vault;
use super::{MISSING, SOURCE};
use crate::away::{begin, commit, settled};
use crate::count::{Change, Files, Standing};
use crate::part::KEPT_AFTERWARDS;

const ONLY_THERE: &str = "hosting.backup.database.error.only_there";

pub(super) async fn delete<P>(call: &Call<P>, ids: &[String], everywhere: bool) -> Result<u64> {
    let tx = call.tx()?;
    let copies = call.require::<dyn Copies>()?;
    let rows = locked(tx, Column::Id.is_in(ids)).await?;
    let known: BTreeSet<&String> = rows.iter().map(|row| &row.id).collect();
    if let Some(unknown) = ids.iter().find(|id| !known.contains(id)) {
        return Err(KeelError::not_found(MISSING).param("id", unknown.as_str()));
    }
    let wanted = if everywhere {
        copies.forget(tx, SOURCE, ids).await?;
        Change {
            gone: ids_of(&rows),
            ..Change::default()
        }
    } else {
        here(tx, copies.as_ref(), &rows).await?
    };
    change(tx, wanted).await?;
    let deleted = u64::try_from(rows.len()).unwrap_or(u64::MAX);
    let files = rows
        .into_iter()
        .filter(|row| row.local)
        .map(|row| row.file)
        .collect();
    remove_after_commit(call, files)?;
    Ok(deleted)
}

async fn here(tx: &Db, copies: &dyn Copies, rows: &[Standing]) -> Result<Change> {
    if let Some(row) = rows.iter().find(|row| !row.local) {
        return Err(KeelError::conflict(ONLY_THERE).param("database", row.label.as_str()));
    }
    let ids = ids_of(rows);
    let places = settled(tx, copies, SOURCE, &ids).await?;
    let (stored, unsent): (Vec<String>, Vec<String>) =
        ids.into_iter().partition(|id| places.is_stored(id));
    copies.forget(tx, SOURCE, &unsent).await?;
    Ok(Change {
        gone: unsent,
        only_there: stored,
        ..Change::default()
    })
}

fn ids_of(rows: &[Standing]) -> Vec<String> {
    rows.iter().map(|row| row.id.clone()).collect()
}

fn remove_after_commit<P>(call: &Call<P>, files: Vec<String>) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let vault = call.require::<Vault>()?;
    call.after_commit(move |_| async move {
        let mut outcome = Ok(());
        for file in files {
            outcome = outcome.and(vault.remove(&file).await);
        }
        outcome
    });
    Ok(())
}

pub(crate) async fn forget_account(tx: &Db, account: &str) -> Result<usize> {
    let rows = locked(tx, Column::AccountId.eq(account)).await?;
    if rows.is_empty() {
        return Ok(0);
    }
    Entity::update_many()
        .set(ActiveModel {
            account_id: Set(None),
            ..Default::default()
        })
        .filter(Column::Id.is_in(ids_of(&rows)))
        .exec(tx)
        .await?;
    Ok(rows.len())
}

pub(super) async fn let_go_of_the_gone<P>(call: &Call<P>) -> Result<()> {
    let db = call.db();
    let remote = call.require::<dyn RemotePostgres>()?;
    let seen = Entity::find().filter(bound()).all(db).await?;
    let unknown = without_a_row(db, remote.as_ref(), &seen).await?;
    let gone = not_on_servers(db, remote.as_ref(), &unknown).await;
    if gone.is_empty() {
        return Ok(());
    }
    let copies = call.require::<dyn Copies>()?;
    let now = call.require::<dyn Clock>()?.now();
    let tx = begin(db).await?;
    let rows = Entity::find()
        .filter(bound())
        .filter(Column::Id.is_in(gone))
        .order_by_asc(Column::Id)
        .lock_exclusive()
        .all(&tx)
        .await?;
    let gone: Vec<String> = without_a_row(&tx, remote.as_ref(), &rows)
        .await?
        .into_iter()
        .map(|row| row.id.clone())
        .collect();
    if gone.is_empty() {
        return Ok(());
    }
    leave_behind(&tx, copies.as_ref(), now, gone).await?;
    commit(tx).await
}

fn bound() -> Condition {
    Condition::all()
        .add(Column::StorageId.is_not_null())
        .add(Column::DatabaseId.is_not_null())
}

async fn not_on_servers(db: &Db, remote: &dyn RemotePostgres, rows: &[&Model]) -> Vec<String> {
    let servers: BTreeSet<&str> = rows.iter().map(|row| row.server_id.as_str()).collect();
    let mut gone = Vec::new();
    for server in servers {
        match remote.names(db, server).await {
            Ok(names) => gone.extend(
                rows.iter()
                    .filter(|row| row.server_id == server && !names.contains(&row.database))
                    .map(|row| row.id.clone()),
            ),
            Err(error) => tracing::warn!(
                server,
                error = %error,
                "a server did not say which databases it has, so the copies of those the panel no longer has are left as they are; the hourly job asks again"
            ),
        }
    }
    gone
}

async fn without_a_row<'a>(
    db: &Db,
    remote: &dyn RemotePostgres,
    rows: &'a [Model],
) -> Result<Vec<&'a Model>> {
    let named: BTreeSet<String> = rows
        .iter()
        .filter_map(|row| row.database_id.clone())
        .collect();
    let named: Vec<String> = named.into_iter().collect();
    let known = remote.known(db, &named).await?;
    let mut unknown: Vec<&Model> = rows
        .iter()
        .filter(|row| {
            row.database_id
                .as_ref()
                .is_some_and(|id| !known.contains(id))
        })
        .collect();
    if unknown.is_empty() {
        return Ok(unknown);
    }
    let servers: BTreeSet<String> = remote
        .servers(db)
        .await?
        .into_iter()
        .map(|server| server.id)
        .collect();
    unknown.retain(|row| servers.contains(&row.server_id));
    Ok(unknown)
}

async fn leave_behind(
    tx: &Db,
    copies: &dyn Copies,
    now: DateTime<Utc>,
    ids: Vec<String>,
) -> Result<()> {
    let places = settled(tx, copies, SOURCE, &ids).await?;
    let (mut stored, unsent): (Vec<String>, Vec<String>) =
        ids.iter().cloned().partition(|id| places.is_stored(id));
    stored.retain(|id| !places.is_parting(id));
    copies
        .release(tx, SOURCE, &stored, now + KEPT_AFTERWARDS)
        .await?;
    copies.forget(tx, SOURCE, &unsent).await?;
    let left = Change {
        only_here: ids,
        ..Change::default()
    };
    change(tx, left).await
}
