use std::collections::BTreeSet;
use std::path::Path;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::{Db, Deserialize, KeelError, Result, Serialize};
use keel_sdk::sea_orm;
use keel_sdk::sea_orm::entity::prelude::*;
use keel_sdk::sea_orm::{QueryOrder, QuerySelect};
use keel_sdk::system::{BackupManifest, BackupProduct};

use super::{SOURCE, entity};
use crate::backup::keep::Away;
use crate::backup::list::{ERROR_DIRECTORY, archive_path, length_of};
use crate::backup::storage::copy::{Copies, CopyKind, CopyView, Parcel};
use crate::backup::storage::uses::held;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "backup_archive")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub file: String,
    pub bytes: i64,
    pub digest: String,
    pub secret_key: bool,
    pub customer_data: bool,
    pub storage_id: Option<String>,
    pub keep_remote: Option<i32>,
    pub unsent: Option<String>,
    #[sea_orm(column_type = "JsonBinary")]
    pub details: Json,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Model {
    pub(super) fn is_here(&self, directory: &Path) -> Result<bool> {
        Ok(length_of(directory, &self.file)?.is_some_and(|bytes| self.is_of(bytes)))
    }

    pub(in crate::backup) fn is_of(&self, bytes: u64) -> bool {
        u64::try_from(self.bytes).is_ok_and(|own| own == bytes)
    }

    pub(in crate::backup) fn away(&self, copies: &[CopyView]) -> Away {
        Away::of(self.own(copies)).unwrap_or(if self.storage_id.is_some() {
            Away::Queued
        } else {
            Away::Nowhere
        })
    }

    pub(in crate::backup) fn own<'a>(
        &'a self,
        copies: &'a [CopyView],
    ) -> impl Iterator<Item = &'a CopyView> {
        copies.iter().filter(move |copy| copy.source_id == self.id)
    }

    pub(super) fn parcel(&self, directory: &Path) -> Result<Parcel> {
        let refused = || KeelError::internal(ERROR_DIRECTORY).param("path", self.file.as_str());
        Ok(Parcel {
            kind: CopyKind::Panel,
            source: SOURCE.to_owned(),
            source_id: self.id.clone(),
            account_id: None,
            label: self.file.clone(),
            path: archive_path(directory, &self.file).ok_or_else(refused)?,
            size: u64::try_from(self.bytes).map_err(|_| refused())?,
            digest: self.digest.clone(),
            details: self.details.clone(),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
pub(in crate::backup) struct Details {
    pub keel: String,
    pub products: Vec<BackupProduct>,
    pub taken_at: DateTime<Utc>,
    pub secret_key: bool,
    pub customer_data: bool,
    pub tables: u32,
    pub sources: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
}

impl Details {
    pub(super) fn of(
        manifest: &BackupManifest,
        customer_data: bool,
        key_id: Option<String>,
    ) -> Self {
        Self {
            keel: manifest.keel.clone(),
            products: manifest.products.clone(),
            taken_at: manifest.at,
            secret_key: manifest.secret_key,
            customer_data,
            tables: u32::try_from(manifest.tables.len()).unwrap_or(u32::MAX),
            sources: u32::try_from(manifest.sources.len()).unwrap_or(u32::MAX),
            key_id,
        }
    }
}

pub(in crate::backup) fn newest_first() -> Select<Entity> {
    Entity::find()
        .order_by_desc(Column::CreatedAt)
        .order_by_desc(Column::Id)
}

pub(in crate::backup) fn ids_of(rows: &[Model]) -> Vec<String> {
    rows.iter().map(|row| row.id.clone()).collect()
}

pub(in crate::backup) async fn all(db: &Db) -> Result<Vec<Model>> {
    Ok(newest_first().all(db).await?)
}

pub(in crate::backup) async fn named(db: &Db, file: &str) -> Result<Option<Model>> {
    let row = Entity::find().filter(Column::File.eq(file));
    Ok(row.one(db).await?)
}

pub(in crate::backup) async fn leaving(
    tx: &Db,
    copies: &dyn Copies,
    files: &[String],
) -> Result<Vec<Model>> {
    let chosen = || newest_first().filter(Column::File.is_in(files.iter().map(String::as_str)));
    let rows = chosen().all(tx).await?;
    let copied = copies.of(tx, SOURCE, &ids_of(&rows)).await?;
    let storages: BTreeSet<String> = rows
        .into_iter()
        .filter_map(|row| row.storage_id)
        .chain(copied.into_iter().map(|copy| copy.storage_id))
        .collect();
    let storages: Vec<String> = storages.into_iter().collect();
    held(tx, &storages).await?;
    entity::locked(tx).await?;
    Ok(chosen().lock_exclusive().all(tx).await?)
}

pub(in crate::backup) async fn deleted(tx: &Db, ids: &[String]) -> Result<()> {
    Entity::delete_many()
        .filter(Column::Id.is_in(ids.iter().map(String::as_str)))
        .exec(tx)
        .await?;
    Ok(())
}
