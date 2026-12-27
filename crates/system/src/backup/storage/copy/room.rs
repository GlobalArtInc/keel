use keel_age::sealed_size;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::Expr;
use keel_sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};

use super::entity::{ActiveModel, Column, Entity, Model};
use super::service::{CopyKind, Ledger, Turn};
use super::{DELETING, QUEUED, SENDING, STORED, begin, commit, later};
use crate::backup::storage::reason::kept;
use crate::backup::storage::seal::ERROR_KEY_SEALED;
use crate::backup::storage::{FULL, WORKS, entity as storage};

const ERROR_FULL: &str = "backup.storage.error.full";
pub(in crate::backup) const ERROR_OPEN: &str = "backup.copy.error.open";
const TENTH: i64 = (1 << 30) / 10;

pub(super) struct Plan {
    pub key_id: Option<String>,
    pub object: String,
    pub bytes: i64,
}

impl Plan {
    pub(super) fn of(
        storage: &storage::Model,
        instance: Option<Id>,
        kind: CopyKind,
        id: &str,
        size: i64,
    ) -> Result<Self> {
        let instance = instance.ok_or_else(|| KeelError::unavailable("keel.error.unavailable"))?;
        let key_id = match &storage.key_id {
            _ if !storage.encrypt && kind == CopyKind::Panel => {
                return Err(KeelError::conflict(ERROR_OPEN));
            }
            _ if !storage.encrypt => None,
            Some(key_id) => Some(key_id.clone()),
            None => return Err(KeelError::unavailable(ERROR_KEY_SEALED)),
        };
        let ending = match (&key_id, kind) {
            (Some(_), _) => "age",
            (None, CopyKind::Database) => "dump",
            (None, _) => "tar.zst",
        };
        let bytes = match key_id {
            Some(_) => i64::try_from(sealed_size(size.unsigned_abs())).unwrap_or(i64::MAX),
            None => size,
        };
        Ok(Self {
            key_id,
            object: format!("{}{id}.{ending}", within(instance, Some(kind))),
            bytes,
        })
    }

    fn fits(self, storage: &storage::Model, used: i64) -> Result<Self> {
        match storage.limit_bytes {
            Some(limit) if used.saturating_add(self.bytes) > limit => {
                Err(KeelError::conflict(ERROR_FULL)
                    .param("limit", gib(limit))
                    .param("used", gib(used))
                    .param("size", gib(self.bytes)))
            }
            _ => Ok(self),
        }
    }
}

pub(super) struct Taken<'a> {
    pub row: Model,
    pub storage: storage::Model,
    pub plan: Plan,
    _turn: Turn<'a>,
}

#[derive(Default)]
pub(super) struct Picked<'a> {
    pub taken: Option<Taken<'a>>,
    pub refused: Vec<String>,
}

pub(super) async fn take<'a>(
    db: &Db,
    ledger: &'a Ledger,
    storage_id: &str,
    again: bool,
) -> Result<Picked<'a>> {
    let parts = ledger.parts()?;
    let tx = begin(db).await?;
    let Some(storage) = locked(&tx, storage_id).await? else {
        return Ok(Picked::default());
    };
    if storage.state != WORKS && !again {
        return Ok(Picked::default());
    }
    let now = parts.clock.now();
    let used = used(&tx, storage_id).await?;
    let due = Entity::find()
        .filter(Column::StorageId.eq(storage_id))
        .filter(Column::State.eq(QUEUED))
        .filter(Column::NextAt.lte(now))
        .order_by_asc(Column::Attempts)
        .order_by_asc(Column::CreatedAt)
        .order_by_asc(Column::Id)
        .lock_exclusive()
        .all(&tx)
        .await?;
    let mut full = None;
    let mut refused = Vec::new();
    for row in due {
        let kind = CopyKind::of(&row)?;
        let plan = Plan::of(&storage, parts.instance, kind, &row.id, row.size)
            .and_then(|plan| plan.fits(&storage, used));
        let attempts = row.attempts;
        let earlier = row.error.clone();
        let mut taken: ActiveModel = row.into();
        taken.updated_at = Set(now);
        match plan {
            Ok(plan) => {
                taken.state = Set(SENDING.to_owned());
                taken.error = Set(None);
                taken.key_id = Set(plan.key_id.clone());
                taken.bytes = Set(plan.bytes);
                taken.attempts = Set(attempts.saturating_add(1));
                let row = taken.update(&tx).await?;
                let turn = ledger.begin(&row.id, storage_id);
                let storage = match full {
                    Some(error) => noted(&tx, storage, FULL, Some(error), now).await?,
                    None => storage,
                };
                commit(tx).await?;
                let taken = Taken {
                    row,
                    storage,
                    plan,
                    _turn: turn,
                };
                return Ok(Picked {
                    taken: Some(taken),
                    refused,
                });
            }
            Err(error) => {
                let text = kept(&error);
                taken.error = Set(Some(text.clone()));
                taken.next_at = Set(later(now));
                let row = taken.update(&tx).await?;
                if earlier.as_ref() != Some(&text) {
                    refused.push(row.id);
                }
                if error.key() == ERROR_FULL {
                    full = Some(text);
                }
            }
        }
    }
    if let Some(error) = full {
        noted(&tx, storage, FULL, Some(error), now).await?;
    }
    commit(tx).await?;
    Ok(Picked {
        taken: None,
        refused,
    })
}

pub(super) async fn locked(tx: &Db, storage: &str) -> Result<Option<storage::Model>> {
    Ok(storage::Entity::find_by_id(storage)
        .lock_exclusive()
        .one(tx)
        .await?)
}

pub(super) async fn noted(
    tx: &Db,
    storage: storage::Model,
    state: &str,
    error: Option<String>,
    now: DateTime<Utc>,
) -> Result<storage::Model> {
    let mut row: storage::ActiveModel = storage.into();
    row.state = Set(state.to_owned());
    row.error = Set(error);
    row.checked_at = Set(now);
    Ok(row.update(tx).await?)
}

pub(super) async fn shortage(tx: &Db, storage: &storage::Model) -> Result<Option<String>> {
    if storage.limit_bytes.is_none() {
        return Ok(None);
    }
    let waiting = Entity::find()
        .filter(Column::StorageId.eq(storage.id.as_str()))
        .filter(Column::State.eq(QUEUED))
        .filter(Column::Error.contains(ERROR_FULL))
        .order_by_desc(Column::UpdatedAt)
        .one(tx)
        .await?;
    Ok(waiting.and_then(|row| row.error))
}

async fn used(tx: &Db, storage: &str) -> Result<i64> {
    let used = Entity::find()
        .select_only()
        .column_as(Expr::cust("COALESCE(SUM(bytes), 0)::BIGINT"), "used")
        .filter(Column::StorageId.eq(storage))
        .filter(Column::State.is_in([SENDING, STORED, DELETING]))
        .into_tuple::<i64>()
        .one(tx)
        .await?;
    Ok(used.unwrap_or_default())
}

pub(super) fn within(instance: Id, kind: Option<CopyKind>) -> String {
    match kind {
        Some(kind) => format!("v1/{instance}/{}/", kind.as_str()),
        None => format!("v1/{instance}/"),
    }
}

fn gib(bytes: i64) -> String {
    let tenths = bytes / TENTH;
    format!("{}.{}", tenths / 10, tenths % 10)
}
