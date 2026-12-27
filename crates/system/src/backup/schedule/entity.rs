use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::{Db, KeelError, Result};
use keel_sdk::sea_orm;
use keel_sdk::sea_orm::entity::prelude::*;
use keel_sdk::sea_orm::{QuerySelect, Set};
use keel_sdk::serde_json::Value;

use crate::backup::keep::Keep;

pub(super) const PANEL: &str = "panel";
const EVERY_NIGHT: &str = "0 2 * * *";
const KEEP_LOCAL: i32 = 3;
const AT_LEAST_ONE: &str = "GREATEST(keep_local, 1)";

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "backup_schedule")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub enabled: bool,
    pub schedule: String,
    pub customer_data: bool,
    pub keep_local: i32,
    pub storage_id: Option<String>,
    pub keep_remote: i32,
    pub next_at: Option<DateTimeUtc>,
    pub last_at: Option<DateTimeUtc>,
    pub error: Option<String>,
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub error_params: Option<Json>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub customer_data: bool,
    pub storage: Option<String>,
    pub keep: Keep,
}

impl Model {
    pub(super) fn unset(now: DateTime<Utc>) -> Self {
        Self {
            id: PANEL.to_owned(),
            enabled: false,
            schedule: EVERY_NIGHT.to_owned(),
            customer_data: false,
            keep_local: KEEP_LOCAL,
            storage_id: None,
            keep_remote: 0,
            next_at: None,
            last_at: None,
            error: None,
            error_params: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub(super) fn plan(&self) -> Plan {
        let there = usize::try_from(self.keep_remote)
            .ok()
            .filter(|there| *there > 0 && self.storage_id.is_some());
        let least = usize::from(there.is_none());
        Plan {
            customer_data: self.customer_data,
            storage: self.storage_id.clone().filter(|_| there.is_some()),
            keep: Keep {
                here: usize::try_from(self.keep_local).unwrap_or(1).max(least),
                there,
            },
        }
    }
}

pub(super) async fn found(db: &Db) -> Result<Option<Model>> {
    Ok(Entity::find_by_id(PANEL).one(db).await?)
}

pub(super) async fn locked(tx: &Db) -> Result<Option<Model>> {
    Ok(Entity::find_by_id(PANEL).lock_exclusive().one(tx).await?)
}

pub(super) async fn begun(db: &Db, now: DateTime<Utc>, stopped: &str) -> Result<()> {
    Entity::update_many()
        .col_expr(Column::LastAt, Expr::value(now))
        .col_expr(Column::UpdatedAt, Expr::value(now))
        .filter(Column::Id.eq(PANEL))
        .exec(db)
        .await?;
    Entity::update_many()
        .col_expr(Column::Error, Expr::value(stopped))
        .filter(Column::Id.eq(PANEL))
        .filter(Column::Error.is_null())
        .exec(db)
        .await?;
    Ok(())
}

pub(super) async fn ended(db: &Db, now: DateTime<Utc>, failure: Option<&KeelError>) -> Result<()> {
    Entity::update_many()
        .set(ActiveModel {
            error: Set(failure.map(|failure| failure.key().to_owned())),
            error_params: Set(failure.map(|failure| Value::Object(failure.params().clone()))),
            updated_at: Set(now),
            ..Default::default()
        })
        .filter(Column::Id.eq(PANEL))
        .exec(db)
        .await?;
    Ok(())
}

pub(super) async fn undone(db: &Db, now: DateTime<Utc>, before: &Model) -> Result<()> {
    Entity::update_many()
        .set(ActiveModel {
            last_at: Set(before.last_at),
            error: Set(before.error.clone()),
            error_params: Set(before.error_params.clone()),
            updated_at: Set(now),
            ..Default::default()
        })
        .filter(Column::Id.eq(PANEL))
        .exec(db)
        .await?;
    Ok(())
}

pub(in crate::backup) async fn without(
    tx: &Db,
    now: DateTime<Utc>,
    storages: &[&str],
) -> Result<()> {
    Entity::update_many()
        .col_expr(Column::StorageId, Expr::value(Option::<String>::None))
        .col_expr(Column::KeepRemote, Expr::value(0))
        .col_expr(Column::KeepLocal, Expr::cust(AT_LEAST_ONE))
        .col_expr(Column::UpdatedAt, Expr::value(now))
        .filter(Column::StorageId.is_in(storages.iter().copied()))
        .exec(tx)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_keeps_at_least_one_copy_here_when_nothing_is_sent() {
        for (local, storage, remote, here, there) in [
            (3, None, 0, 3, None),
            (0, None, 0, 1, None),
            (0, None, 30, 1, None),
            (0, Some("main"), 0, 1, None),
            (0, Some("main"), 30, 0, Some(30)),
            (3, Some("main"), 30, 3, Some(30)),
        ] {
            let plan = Model {
                keep_local: local,
                storage_id: storage.map(str::to_owned),
                keep_remote: remote,
                ..Model::unset(DateTime::UNIX_EPOCH)
            }
            .plan();
            assert_eq!(plan.keep, Keep { here, there }, "{local} {storage:?}");
            assert_eq!(plan.storage.as_deref(), storage.filter(|_| there.is_some()));
        }
    }
}
