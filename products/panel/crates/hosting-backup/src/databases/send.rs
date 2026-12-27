use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set};
use keel_system::backup::api::{Copies, CopyKind, Parcel, choices};

use super::SOURCE;
use super::row::{ActiveModel, Column, Entity, Model};
use super::shelf::label_of;
use super::vault::Vault;
use crate::away::{Sent, begin, commit};
use crate::{STATE_ACTIVE, told};

const UNSOUND: &str = "hosting.backup.database.error.row";

pub(crate) async fn send<P>(call: &Call<P>, row: &Model) -> Result<Sent> {
    let Some(storage) = row.storage_id.as_deref() else {
        return Ok(Sent::Nowhere);
    };
    let Err(refused) = queue(call, row, storage).await else {
        return Ok(Sent::Queued);
    };
    let db = call.db();
    let stands = choices(db).await?.iter().any(|known| known.id == storage);
    tracing::warn!(
        backup = %row.id,
        error = %refused,
        again = stands,
        "the copy of a database could not be queued for its storage and stays on this server"
    );
    let mut kept = ActiveModel {
        unsent: Set(stands.then(|| told::written(&refused))),
        ..Default::default()
    };
    if !stands {
        kept.storage_id = Set(None);
    }
    Entity::update_many()
        .set(kept)
        .filter(Column::Id.eq(row.id.as_str()))
        .filter(Column::StorageId.eq(storage))
        .exec(db)
        .await?;
    Ok(if stands { Sent::Refused } else { Sent::Nowhere })
}

pub(crate) async fn stay<P>(call: &Call<P>, row: &Model) -> Result<()> {
    let tx = begin(call.db()).await?;
    let fresh = locked(&tx, &row.id).await?;
    if fresh.is_some() && !is_known(call, &tx, &row.id).await? {
        Entity::update_many()
            .set(ActiveModel {
                storage_id: Set(None),
                unsent: Set(None),
                ..Default::default()
            })
            .filter(Column::Id.eq(row.id.as_str()))
            .exec(&tx)
            .await?;
    }
    commit(tx).await
}

async fn locked(tx: &Db, id: &str) -> Result<Option<Model>> {
    Ok(Entity::find_by_id(id).lock_exclusive().one(tx).await?)
}

async fn is_known<P>(call: &Call<P>, tx: &Db, id: &str) -> Result<bool> {
    let copies = call.require::<dyn Copies>()?;
    let known = copies.of(tx, SOURCE, &[id.to_owned()]).await?;
    Ok(!known.is_empty())
}

async fn queue<P>(call: &Call<P>, row: &Model, storage: &str) -> Result<()> {
    let copies = call.require::<dyn Copies>()?;
    let vault = call.require::<Vault>()?;
    let tx = begin(call.db()).await?;
    let Some(fresh) = locked(&tx, &row.id)
        .await?
        .filter(|fresh| is_due(fresh, storage))
    else {
        return Ok(());
    };
    if is_known(call, &tx, &row.id).await? {
        return Ok(());
    }
    copies.queue(&tx, storage, parcel(&fresh, &vault)?).await?;
    Entity::update_many()
        .set(ActiveModel {
            unsent: Set(None),
            ..Default::default()
        })
        .filter(Column::Id.eq(row.id.as_str()))
        .exec(&tx)
        .await?;
    commit(tx).await
}

fn is_due(row: &Model, storage: &str) -> bool {
    row.local && row.state == STATE_ACTIVE && row.storage_id.as_deref() == Some(storage)
}

fn parcel(row: &Model, vault: &Vault) -> Result<Parcel> {
    let unsound = |field: &str| {
        KeelError::internal(UNSOUND)
            .param("id", row.id.as_str())
            .param("field", field)
    };
    let account = row
        .account_id
        .as_deref()
        .map(|account| account.parse::<Id>().map_err(|_| unsound("account_id")))
        .transpose()?;
    let size = row
        .bytes
        .and_then(|bytes| u64::try_from(bytes).ok())
        .ok_or_else(|| unsound("bytes"))?;
    Ok(Parcel {
        kind: CopyKind::Database,
        source: SOURCE.to_owned(),
        source_id: row.id.clone(),
        account_id: account,
        label: label_of(row),
        path: vault.path(&row.file)?,
        size,
        digest: row.digest.clone().ok_or_else(|| unsound("digest"))?,
        details: json!({
            "server": row.server_name,
            "database": row.database,
            "owner": row.owner,
            "postgresql": row.major,
            "takenAt": row.created_at,
            "scheduled": row.scheduled,
        }),
    })
}
