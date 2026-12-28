use std::sync::Arc;

use keel_link::pki::Authority;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::sea_query::LockType;
use keel_sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QuerySelect, Statement,
};
use keel_sdk::system::SecretCipher;
use keel_sdk::{Db, Id, KeelError, Result, Secret};

use super::entity::authority;
use super::{restore, transaction};
use crate::notify::api::{ProblemSource, Raise, Severity};

pub const PROBLEM_LOST: &str = "cluster.authority.lost";
pub const ERROR_AUTHORITY: &str = "cluster.error.authority";

const CREATE: &str = "INSERT INTO cluster_authority \
    (id, state, certificate, key_enc, fingerprint, created_at) \
    VALUES ($1, 'current', $2, $3, $4, $5) \
    ON CONFLICT (state) WHERE state = 'current' DO NOTHING";
const LOSE: &str = "UPDATE cluster_authority SET state = 'lost', retired_at = $2 \
    WHERE id = $1 AND state = 'current'";
const RETIRE: &str = "UPDATE cluster_authority SET state = 'retired', retired_at = $2 \
    WHERE id = $1";
const LOST: &str = "SELECT id FROM cluster_authority WHERE state = 'lost' \
    AND NOT EXISTS (SELECT 1 FROM cluster_authority WHERE state = 'current') \
    ORDER BY retired_at DESC, id DESC LIMIT 1";

pub struct Current {
    pub id: String,
    pub authority: Authority,
}

pub struct Authorities {
    cipher: Arc<dyn SecretCipher>,
    instance: Id,
}

impl Authorities {
    pub fn new(cipher: Arc<dyn SecretCipher>, instance: Id) -> Self {
        Self { cipher, instance }
    }

    pub(super) async fn shared(&self, tx: &Db) -> Result<Option<Current>> {
        transaction(tx)?;
        let Some(row) = present(tx, LockType::Share).await? else {
            return Ok(None);
        };
        let authority = self.opened(&row)?;
        Ok(Some(Current {
            id: row.id,
            authority,
        }))
    }

    pub async fn current(&self, db: &Db, now: DateTime<Utc>) -> Result<Option<Current>> {
        let Some(row) = present(db, LockType::NoKeyUpdate).await? else {
            return Ok(None);
        };
        match self.opened(&row) {
            Ok(authority) => Ok(Some(Current {
                id: row.id,
                authority,
            })),
            Err(error) => {
                tracing::error!(
                    authority = row.id,
                    fingerprint = row.fingerprint,
                    error = %error,
                    "the authority of the cluster does not open with the key of this installation; it is lost"
                );
                db.execute(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    LOSE,
                    [row.id.into(), now.into()],
                ))
                .await?;
                Ok(None)
            }
        }
    }

    pub async fn ensure(&self, tx: &Db, now: DateTime<Utc>) -> Result<Current> {
        transaction(tx)?;
        restore::begin(tx, now).await?;
        if let Some(current) = self.current(tx, now).await? {
            return Ok(current);
        }
        let created = Authority::create(&self.instance.to_string(), now.into()).map_err(broken)?;
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            CREATE,
            [
                Id::generate().to_string().into(),
                created.certificate_pem().into(),
                self.cipher.seal(created.key_pem().as_bytes())?.into(),
                created.fingerprint().to_string().into(),
                now.into(),
            ],
        ))
        .await?;
        self.current(tx, now)
            .await?
            .ok_or_else(|| KeelError::internal(ERROR_AUTHORITY))
    }

    pub async fn replace(&self, tx: &Db, now: DateTime<Utc>) -> Result<Current> {
        transaction(tx)?;
        let retired = self
            .current(tx, now)
            .await?
            .ok_or_else(|| KeelError::conflict(ERROR_AUTHORITY))?;
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            RETIRE,
            [retired.id.into(), now.into()],
        ))
        .await?;
        self.ensure(tx, now).await
    }

    fn opened(&self, row: &authority::Model) -> Result<Authority> {
        let key = String::from_utf8(self.cipher.open(&row.key_enc.0)?)
            .map(Secret::new)
            .map_err(|_| KeelError::internal(ERROR_AUTHORITY))?;
        Authority::open(&self.instance.to_string(), &row.certificate, key.expose()).map_err(broken)
    }
}

async fn present(db: &Db, lock: LockType) -> Result<Option<authority::Model>> {
    match held(db, lock).await? {
        None => held(db, lock).await,
        found => Ok(found),
    }
}

async fn held(db: &Db, lock: LockType) -> Result<Option<authority::Model>> {
    Ok(authority::Entity::find()
        .filter(authority::Column::State.eq(authority::CURRENT))
        .lock(lock)
        .one(db)
        .await?)
}

pub(super) fn broken(error: keel_link::pki::PkiError) -> KeelError {
    KeelError::internal(ERROR_AUTHORITY).source(error)
}

pub(super) fn lost() -> ProblemSource {
    ProblemSource::new(PROBLEM_LOST, |db| async move {
        let row = db
            .query_one(Statement::from_string(DbBackend::Postgres, LOST))
            .await?;
        row.map(|row| {
            let id: String = row.try_get("", "id")?;
            Ok(Raise::new(PROBLEM_LOST, &id, Severity::Critical))
        })
        .into_iter()
        .collect()
    })
}
