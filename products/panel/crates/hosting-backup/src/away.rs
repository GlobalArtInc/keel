use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter, QuerySelect, Set,
    TransactionTrait,
};
use keel_host::api::Host;
use keel_system::backup::api::{Copies, CopyKind, CopyState, CopyView, Parcel, choices, held};

use crate::STATE_ACTIVE;
use crate::backup;
use crate::config::BackupConfig;
use crate::ops::{VOUCH, Vouch, Vouched};
use crate::run::{SITE_ROW, detail};

pub(crate) const SOURCE: &str = "hosting.backup";
const NO_DATABASE: &str = "keel.error.service_missing";
const REFUSED: &str = "host.error.policy";
const NOT_FOUND: &str = "host.error.not_found";
pub(crate) const ARCHIVE_GONE: &str = "backup.copy.error.missing";
const UNRECORDED: &str = "the agent recorded no digest of ";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Away {
    Nowhere,
    Failed,
    Queued,
    Sending,
    Stored,
}

impl Away {
    pub(crate) const fn of(state: CopyState) -> Option<Self> {
        match state {
            CopyState::Queued => Some(Self::Queued),
            CopyState::Sending => Some(Self::Sending),
            CopyState::Stored => Some(Self::Stored),
            CopyState::Error => Some(Self::Failed),
            CopyState::Deleting => None,
        }
    }
}

pub(crate) enum Sent {
    Nowhere,
    Queued,
    Refused,
}

#[derive(Default)]
pub(crate) struct Places {
    away: BTreeMap<String, Away>,
    parting: BTreeSet<String>,
}

impl Places {
    pub(crate) fn of(copies: &[CopyView]) -> Self {
        let mut places = Self::default();
        for copy in copies {
            let Some(away) = Away::of(copy.state) else {
                continue;
            };
            let place = places.away.entry(copy.source_id.clone()).or_insert(away);
            *place = away.max(*place);
            if copy.expires_at.is_some() {
                places.parting.insert(copy.source_id.clone());
            }
        }
        places
    }

    pub(crate) fn away_of(&self, id: &str, storage: Option<&str>) -> Away {
        match self.away.get(id) {
            Some(away) => *away,
            None if storage.is_some() => Away::Queued,
            None => Away::Nowhere,
        }
    }

    pub(crate) fn is_stored(&self, id: &str) -> bool {
        self.away.get(id) == Some(&Away::Stored)
    }

    pub(crate) fn is_parting(&self, id: &str) -> bool {
        self.parting.contains(id)
    }
}

pub(crate) async fn begin(db: &Db) -> Result<Db> {
    let transaction = db
        .connection()
        .ok_or_else(|| KeelError::internal(NO_DATABASE).param("service", "database"))?
        .begin()
        .await?;
    Ok(Db::from_transaction(transaction))
}

pub(crate) async fn commit(tx: Db) -> Result<()> {
    let transaction = tx
        .into_transaction()
        .ok()
        .flatten()
        .ok_or_else(|| KeelError::internal(NO_DATABASE).param("service", "transaction"))?;
    Ok(transaction.commit().await?)
}

pub(crate) async fn settled(
    tx: &Db,
    copies: &dyn Copies,
    source: &str,
    ids: &[String],
) -> Result<Places> {
    let storages: BTreeSet<String> = copies
        .of(tx, source, ids)
        .await?
        .into_iter()
        .map(|copy| copy.storage_id)
        .collect();
    if storages.is_empty() {
        return Ok(Places::default());
    }
    let storages: Vec<String> = storages.into_iter().collect();
    held(tx, &storages).await?;
    Ok(Places::of(&copies.of(tx, source, ids).await?))
}

pub(crate) async fn send<P>(call: &Call<P>, host: &Host<'_>, row: &backup::Model) -> Result<Sent> {
    let Some(storage) = row.storage_id.as_deref() else {
        return Ok(Sent::Nowhere);
    };
    let Err(refused) = queue(call, host, row, storage).await else {
        return Ok(Sent::Queued);
    };
    let db = call.db();
    let stands = choices(db).await?.iter().any(|known| known.id == storage);
    let is_over = !stands || is_unrecorded(&refused);
    tracing::warn!(
        backup = %row.id,
        error = %refused,
        again = !is_over,
        "a site backup could not be queued for its storage and stays on this server"
    );
    let mut told = backup::ActiveModel {
        unsent: Set(stands.then(|| told_of(&refused))),
        updated_at: Set(call.require::<dyn Clock>()?.now()),
        ..Default::default()
    };
    if is_over {
        told.storage_id = Set(None);
    }
    backup::Entity::update_many()
        .set(told)
        .filter(backup::Column::Id.eq(row.id.as_str()))
        .filter(backup::Column::StorageId.eq(storage))
        .exec(db)
        .await?;
    Ok(if stands { Sent::Refused } else { Sent::Nowhere })
}

pub(crate) async fn stay<P>(call: &Call<P>, row: &backup::Model) -> Result<()> {
    backup::Entity::update_many()
        .set(backup::ActiveModel {
            storage_id: Set(None),
            unsent: Set(None),
            updated_at: Set(call.require::<dyn Clock>()?.now()),
            ..Default::default()
        })
        .filter(backup::Column::Id.eq(row.id.as_str()))
        .filter(backup::Column::Digest.is_null())
        .exec(call.db())
        .await?;
    Ok(())
}

fn told_of(refused: &KeelError) -> String {
    if refused.key() == NOT_FOUND {
        ARCHIVE_GONE.to_owned()
    } else {
        detail(refused)
    }
}

fn is_unrecorded(refused: &KeelError) -> bool {
    refused.key() == REFUSED && detail(refused).contains(UNRECORDED)
}

async fn queue<P>(
    call: &Call<P>,
    host: &Host<'_>,
    row: &backup::Model,
    storage: &str,
) -> Result<()> {
    let vouched: Vouched = host
        .op(
            VOUCH,
            &Vouch {
                archive: row.file.clone(),
            },
        )
        .await?;
    let config = call.config::<BackupConfig>()?;
    let parcel = parcel(row, &vouched, PathBuf::from(config.archive_path(&row.file)))?;
    let copies = call.require::<dyn Copies>()?;
    let now = call.require::<dyn Clock>()?.now();
    let tx = begin(call.db()).await?;
    let Some(fresh) = backup::Entity::find_by_id(row.id.as_str())
        .lock_exclusive()
        .one(&tx)
        .await?
        .filter(|fresh| is_due(fresh, storage))
    else {
        return Ok(());
    };
    let known = copies
        .of(&tx, SOURCE, std::slice::from_ref(&row.id))
        .await?;
    if !known.is_empty() {
        return Ok(());
    }
    copies.queue(&tx, storage, parcel).await?;
    let mut fresh = fresh.into_active_model();
    fresh.digest = Set(Some(vouched.digest));
    fresh.tag = Set(Some(vouched.tag));
    fresh.unsent = Set(None);
    fresh.updated_at = Set(now);
    fresh.update(&tx).await?;
    commit(tx).await
}

fn is_due(row: &backup::Model, storage: &str) -> bool {
    row.local && row.state == STATE_ACTIVE && row.storage_id.as_deref() == Some(storage)
}

pub(crate) fn parcel(row: &backup::Model, vouched: &Vouched, path: PathBuf) -> Result<Parcel> {
    let account: Id = row
        .account_id
        .parse()
        .map_err(|_| KeelError::internal(SITE_ROW).param("site", row.site_id.as_str()))?;
    Ok(Parcel {
        kind: CopyKind::Site,
        source: SOURCE.to_owned(),
        source_id: row.id.clone(),
        account_id: Some(account),
        label: row.domain.clone(),
        path,
        size: vouched.bytes,
        digest: vouched.digest.clone(),
        details: json!({
            "domain": row.domain,
            "databases": row.databases,
            "postgres": row.postgres,
            "mailboxes": row.mailboxes,
            "takenAt": row.created_at,
            "scheduled": row.scheduled,
            "tag": vouched.tag,
        }),
    })
}
