use std::collections::BTreeMap;

use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};

use super::QUEUED;
use super::entity::{Column, Entity};
use crate::backup::storage::{DOWN, FULL, entity as storage};
use crate::notify::api::{ProblemSource, Raise, Severity};

const SOURCE: &str = "backup.storage.state";
const PROBLEM_DOWN: &str = "backup.storage.problem.down";
const PROBLEM_FULL: &str = "backup.storage.problem.full";

pub(super) fn source() -> ProblemSource {
    ProblemSource::new(SOURCE, |db| async move { raised(&db).await })
}

async fn raised(db: &Db) -> Result<Vec<Raise>> {
    let storages = storage::Entity::find()
        .filter(storage::Column::State.is_in([DOWN, FULL]))
        .order_by_asc(storage::Column::Id)
        .all(db)
        .await?;
    if storages.is_empty() {
        return Ok(Vec::new());
    }
    let waiting: Vec<(String, i64)> = Entity::find()
        .select_only()
        .column(Column::StorageId)
        .column_as(Column::Id.count(), "waiting")
        .filter(Column::State.eq(QUEUED))
        .group_by(Column::StorageId)
        .into_tuple()
        .all(db)
        .await?;
    let waiting: BTreeMap<String, i64> = waiting.into_iter().collect();
    storages
        .into_iter()
        .map(|storage| {
            let key = if storage.state == FULL {
                PROBLEM_FULL
            } else {
                PROBLEM_DOWN
            };
            let waiting = waiting.get(&storage.id).copied().unwrap_or_default();
            Raise::new(key, &storage.id, Severity::Warning)
                .params(json!({ "name": storage.name, "waiting": waiting }))
        })
        .collect()
}
