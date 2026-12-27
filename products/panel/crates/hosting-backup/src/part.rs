use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Duration, Utc};
use keel::sdk::sea_orm::sea_query::IntoCondition;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use keel_system::backup::api::Copies;

use crate::away::{SOURCE, settled};
use crate::backup;

pub(crate) const KEPT_AFTERWARDS: Duration = Duration::days(30);
const ONLY_THERE: &str = "hosting.backup.error.only_there";

pub(crate) struct Parted {
    pub(crate) backups: u64,
    pub(crate) files: Vec<String>,
}

pub(crate) async fn locked(tx: &Db, filter: impl IntoCondition) -> Result<Vec<backup::Model>> {
    Ok(backup::Entity::find()
        .filter(filter.into_condition())
        .order_by_asc(backup::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?)
}

async fn drop_rows(tx: &Db, ids: Vec<String>) -> Result<()> {
    if !ids.is_empty() {
        backup::Entity::delete_many()
            .filter(backup::Column::Id.is_in(ids))
            .exec(tx)
            .await?;
    }
    Ok(())
}

pub(crate) async fn with_the_site(
    tx: &Db,
    copies: &dyn Copies,
    now: DateTime<Utc>,
    filter: impl IntoCondition,
) -> Result<Parted> {
    let rows = locked(tx, filter).await?;
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let places = settled(tx, copies, SOURCE, &ids).await?;
    let (stored, unsent): (Vec<String>, Vec<String>) =
        ids.iter().cloned().partition(|id| places.is_stored(id));
    copies
        .release(tx, SOURCE, &stored, now + KEPT_AFTERWARDS)
        .await?;
    copies.forget(tx, SOURCE, &unsent).await?;
    drop_rows(tx, ids).await?;
    Ok(parted(rows))
}

pub(crate) async fn everywhere(
    tx: &Db,
    copies: &dyn Copies,
    filter: impl IntoCondition,
) -> Result<Parted> {
    let rows = locked(tx, filter).await?;
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    copies.forget(tx, SOURCE, &ids).await?;
    drop_rows(tx, ids).await?;
    Ok(parted(rows))
}

pub(crate) async fn here(
    tx: &Db,
    copies: &dyn Copies,
    now: DateTime<Utc>,
    filter: impl IntoCondition,
) -> Result<Parted> {
    let rows = locked(tx, filter).await?;
    if let Some(row) = rows.iter().find(|row| !row.local) {
        return Err(KeelError::conflict(ONLY_THERE).param("site", row.domain.as_str()));
    }
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let places = settled(tx, copies, SOURCE, &ids).await?;
    let (stored, unsent): (Vec<String>, Vec<String>) =
        ids.into_iter().partition(|id| places.is_stored(id));
    copies.forget(tx, SOURCE, &unsent).await?;
    drop_rows(tx, unsent).await?;
    if !stored.is_empty() {
        backup::Entity::update_many()
            .set(backup::ActiveModel {
                local: Set(false),
                updated_at: Set(now),
                ..Default::default()
            })
            .filter(backup::Column::Id.is_in(stored))
            .exec(tx)
            .await?;
    }
    Ok(parted(rows))
}

fn parted(rows: Vec<backup::Model>) -> Parted {
    Parted {
        backups: u64::try_from(rows.len()).unwrap_or(u64::MAX),
        files: rows
            .into_iter()
            .filter(|row| row.local)
            .map(|row| row.file)
            .collect(),
    }
}
