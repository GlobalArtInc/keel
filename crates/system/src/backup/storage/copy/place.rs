use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel_storage::Step;

use super::entity::{Column, Entity};
use super::{SENDING, STORED};
use crate::backup::storage::probe::Reach;
use crate::backup::storage::reason::Reason;

const ERROR_BUSY: &str = "backup.storage.error.busy";
const ERROR_ELSEWHERE: &str = "backup.storage.error.elsewhere";

pub(in crate::backup::storage) struct Newest {
    pub id: String,
    object: String,
    bytes: i64,
}

pub(in crate::backup::storage) async fn movable(db: &Db, storage: &str) -> Result<Option<Newest>> {
    let sending = Entity::find()
        .filter(Column::StorageId.eq(storage))
        .filter(Column::State.eq(SENDING))
        .one(db)
        .await?;
    if sending.is_some() {
        return Err(KeelError::conflict(ERROR_BUSY));
    }
    Ok(Entity::find()
        .filter(Column::StorageId.eq(storage))
        .filter(Column::State.eq(STORED))
        .order_by_desc(Column::StoredAt)
        .order_by_desc(Column::Id)
        .one(db)
        .await?
        .map(|row| Newest {
            id: row.id,
            object: row.object,
            bytes: row.bytes,
        }))
}

pub(in crate::backup::storage) async fn followed(
    reach: &Reach,
    newest: &Newest,
    now: DateTime<Utc>,
) -> Result<()> {
    match reach.head(&newest.object).await {
        Ok(Some(size)) if size == newest.bytes.unsigned_abs() => Ok(()),
        Ok(_) => Err(KeelError::conflict(ERROR_ELSEWHERE)),
        Err(fault) => Err(Reason::of(Step::Read, &fault, reach.place(), now).refusal()),
    }
}
