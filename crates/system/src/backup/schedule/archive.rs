use std::io;
use std::path::Path;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::{Db, Deserialize, KeelError, Result, Serialize};
use keel_sdk::sea_orm;
use keel_sdk::sea_orm::QueryOrder;
use keel_sdk::sea_orm::entity::prelude::*;
use keel_sdk::system::{BackupManifest, BackupProduct};

use super::SOURCE;
use crate::backup::keep::Away;
use crate::backup::list::{ERROR_DIRECTORY, archive_path};
use crate::backup::storage::copy::{CopyKind, CopyView, Parcel};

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
        let Some(path) = archive_path(directory, &self.file) else {
            return Ok(false);
        };
        match std::fs::symlink_metadata(&path) {
            Ok(found) => Ok(found.is_file() && self.is_of(found.len())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(KeelError::internal(ERROR_DIRECTORY)
                .param("path", directory.display().to_string())
                .source(error)),
        }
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
