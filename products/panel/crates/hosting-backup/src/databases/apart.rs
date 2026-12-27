use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::IntoCondition;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};
use keel::sdk::serde_json;
use keel_system::backup::api::Copies;

use super::row::{ActiveModel, Column, Entity};
use super::shelf::{change, locked};
use super::vault::Vault;
use super::{MISSING, SOURCE};
use crate::away::settled;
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

pub(crate) async fn forget_databases(call: Call<Value>) -> Result<()> {
    let ids: Vec<Id> = serde_json::from_value(call.params()["ids"].clone())?;
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    leave_behind(&call, Column::DatabaseId.is_in(ids)).await?;
    Ok(())
}

pub(crate) async fn forget_accounts(call: &Call<Id>) -> Result<usize> {
    let account = call.params().to_string();
    let left = leave_behind(call, Column::AccountId.eq(account.as_str())).await?;
    Entity::update_many()
        .set(ActiveModel {
            account_id: Set(None),
            ..Default::default()
        })
        .filter(Column::AccountId.eq(account))
        .exec(call.tx()?)
        .await?;
    Ok(left)
}

async fn leave_behind<P>(call: &Call<P>, theirs: impl IntoCondition) -> Result<usize> {
    let tx = call.tx()?;
    let rows = locked(tx, theirs).await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let copies = call.require::<dyn Copies>()?;
    let now = call.require::<dyn Clock>()?.now();
    let ids = ids_of(&rows);
    let places = settled(tx, copies.as_ref(), SOURCE, &ids).await?;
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
    change(tx, left).await?;
    Ok(rows.len())
}
