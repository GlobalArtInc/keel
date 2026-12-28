use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::sea_query::LockType;
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, EntityTrait, QuerySelect, Statement};
use keel_sdk::serde_json::json;
use keel_sdk::{BackupDir, BackupSource, Db, KeelError, Result};

use super::api::ERROR_REPLACED;
use super::config::SECTION;
use super::entity::state;
use super::nodes::execute;
use super::transaction;
use crate::notify::api::{ProblemSource, Raise, Severity};

pub const BACKUP: &str = "cluster";
pub const BACKUP_FILE: &str = "state.json";
pub const ERROR_BACKUP: &str = "cluster.error.backup";
pub const PROBLEM_REPLACED: &str = "cluster.replaced";

const TABLE: &str = "cluster_state";
const MARK: &str = "settled";
const BEGIN: &str = "INSERT INTO cluster_state (id, term, settled) VALUES (1, $1, true) \
    ON CONFLICT (id) DO NOTHING";
const ROLLED_BACK: &str = "WITH state AS ( \
        INSERT INTO cluster_state (id, term, restored_at, settled) VALUES (1, $1, $2, true) \
        ON CONFLICT (id) DO UPDATE SET \
            term = GREATEST(cluster_state.term + 1, EXCLUDED.term), \
            restored_at = EXCLUDED.restored_at, \
            replaced_by = NULL, \
            settled = true \
        RETURNING term \
    ), doubted AS ( \
        UPDATE cluster_node SET doubt = 'restored', doubt_at = $2, \
            state = CASE WHEN state <> 'pending' THEN state \
                WHEN approved_at IS NULL THEN 'invited' ELSE 'active' END \
        WHERE kind = 'remote' AND removed_at IS NULL AND doubt IS DISTINCT FROM 'copied' \
        RETURNING id \
    ), closed AS ( \
        UPDATE cluster_admission SET decided_at = $2, expires_at = LEAST(expires_at, $2) \
        WHERE decided_at IS NULL \
    ) SELECT term, (SELECT count(*) FROM doubted) AS doubted FROM state";
const NEWER: &str = "UPDATE cluster_state SET replaced_by = GREATEST(replaced_by, $1)";
const MIGRATED: &str = "SELECT to_regclass('cluster_state') IS NOT NULL AS migrated";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RolledBack {
    pub term: i64,
    pub doubted: i64,
}

pub(super) async fn begin(tx: &Db, now: DateTime<Utc>) -> Result<()> {
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        BEGIN,
        [now.timestamp_millis().max(1).into()],
    ))
    .await?;
    Ok(())
}

pub async fn rolled_back(db: &Db, seen: Option<i64>, now: DateTime<Utc>) -> Result<RolledBack> {
    let above = seen.map_or(1, |term| term.saturating_add(1));
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            ROLLED_BACK,
            [now.timestamp_millis().max(above).into(), now.into()],
        ))
        .await?
        .ok_or_else(|| KeelError::internal(ERROR_BACKUP))?;
    Ok(RolledBack {
        term: row.try_get("", "term")?,
        doubted: row.try_get("", "doubted")?,
    })
}

async fn restored(db: &Db, now: DateTime<Utc>) -> Result<()> {
    let RolledBack { term, doubted } = rolled_back(db, None, now).await?;
    if doubted > 0 {
        tracing::warn!(
            term,
            nodes = doubted,
            "the database is a restored one; its nodes answer reads alone until an administrator confirms each"
        );
    } else {
        tracing::info!(term, "the database is a restored one");
    }
    Ok(())
}

pub(super) async fn settle(db: &Db, now: DateTime<Utc>) -> Result<()> {
    if stored(db).await?.is_some_and(|state| !state.settled) {
        tracing::warn!("the last restore ended before the cluster learned of it");
        restored(db, now).await?;
    }
    Ok(())
}

pub(super) async fn restored_at(db: &Db) -> Result<Option<DateTime<Utc>>> {
    Ok(stored(db).await?.and_then(|state| state.restored_at))
}

pub(super) async fn held(tx: &Db, lock: LockType) -> Result<Option<state::Model>> {
    Ok(state::Entity::find_by_id(state::ID)
        .lock(lock)
        .one(tx)
        .await?)
}

pub(super) async fn replaced_by(tx: &Db, lock: LockType) -> Result<Option<i64>> {
    Ok(held(tx, lock).await?.and_then(|state| state.replaced_by))
}

pub(super) async fn replace(tx: &Db, newer: i64) -> Result<()> {
    transaction(tx)?;
    execute(tx, NEWER, [newer.into()]).await
}

pub(super) async fn managing(tx: &Db, lock: LockType) -> Result<()> {
    match replaced_by(tx, lock).await? {
        Some(_) => Err(KeelError::conflict(ERROR_REPLACED)),
        None => Ok(()),
    }
}

pub(super) async fn is_replaced(db: &Db) -> Result<bool> {
    Ok(stored(db)
        .await?
        .is_some_and(|state| state.replaced_by.is_some()))
}

pub(super) fn replaced() -> ProblemSource {
    ProblemSource::new(PROBLEM_REPLACED, |db| async move {
        Ok(is_replaced(&db)
            .await?
            .then(|| Raise::new(PROBLEM_REPLACED, SECTION, Severity::Critical))
            .into_iter()
            .collect())
    })
}

async fn stored(db: &Db) -> Result<Option<state::Model>> {
    Ok(state::Entity::find_by_id(state::ID).one(db).await?)
}

async fn recorded(db: &Db) -> Result<Option<i64>> {
    let row = db
        .query_one(Statement::from_string(DbBackend::Postgres, MIGRATED))
        .await?
        .ok_or_else(|| KeelError::internal(ERROR_BACKUP))?;
    if !row.try_get::<bool>("", "migrated")? {
        return Ok(None);
    }
    Ok(state::Entity::find_by_id(state::ID)
        .select_only()
        .column(state::Column::Term)
        .into_tuple()
        .one(db)
        .await?)
}

pub(super) fn source() -> BackupSource {
    BackupSource::new(BACKUP, |dir: BackupDir| async move {
        let term = recorded(dir.db()).await?;
        tokio::fs::write(
            dir.path().join(BACKUP_FILE),
            json!({ "term": term }).to_string(),
        )
        .await
        .map_err(|error| KeelError::internal(ERROR_BACKUP).source(error))
    })
    .restore(|dir: BackupDir| async move { restored(dir.db(), Utc::now()).await })
    .forget(TABLE, MARK)
}
