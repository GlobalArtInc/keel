use std::time::Duration;

use keel_sdk::migrator::{self, Marking, Migrations};
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbErr, TransactionTrait,
};

use crate::config::{Config, SCHEMA};
use crate::migrations;

pub mod lock;

pub use lock::{MigrationLock, SessionLocks};

pub const STAGE: &str = "keel_restore";

const POOL_SIZE: u32 = 20;
const STAGE_POOL: Pool = Pool {
    max_connections: 4,
    idle_timeout: None,
};
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pool {
    pub max_connections: u32,
    pub idle_timeout: Option<Duration>,
}

impl Default for Pool {
    fn default() -> Self {
        Self {
            max_connections: POOL_SIZE,
            idle_timeout: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Storage {
    db: DatabaseConnection,
    schema: String,
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("could not connect to {database}: {source}")]
    Connect {
        database: String,
        #[source]
        source: DbErr,
    },
    #[error("could not prepare the schema \"{schema}\": {source}")]
    Schema {
        schema: String,
        #[source]
        source: DbErr,
    },
    #[error("could not take the migration lock: {source}")]
    Lock {
        #[source]
        source: DbErr,
    },
    #[error("could not remove the schema \"{STAGE}\", which a restore left: {source}")]
    Discard {
        #[source]
        source: DbErr,
    },
    #[error("could not put the restored schema in the place of \"{SCHEMA}\": {source}")]
    Promote {
        #[source]
        source: DbErr,
    },
    #[error("migrations failed: {0}")]
    Migration(#[from] migrator::Error),
    #[error("the migration task ended early: {0}")]
    Interrupted(#[from] tokio::task::JoinError),
    #[error("the database refused a query: {0}")]
    Query(#[from] DbErr),
}

impl Storage {
    pub async fn connect(config: &Config) -> Result<Self, StorageError> {
        Self::connect_with(config, Pool::default()).await
    }

    pub async fn connect_with(config: &Config, pool: Pool) -> Result<Self, StorageError> {
        Self::open(config, pool, SCHEMA).await
    }

    pub async fn stage(config: &Config, lock: &mut MigrationLock) -> Result<Self, StorageError> {
        Self::discard_stage(lock).await?;
        Self::open(config, STAGE_POOL, STAGE).await
    }

    pub async fn discard_stage(lock: &mut MigrationLock) -> Result<bool, StorageError> {
        lock.drop_schema(STAGE)
            .await
            .map_err(|source| StorageError::Discard { source })
    }

    pub async fn promote(lock: &mut MigrationLock) -> Result<(), StorageError> {
        lock.replace_schema(SCHEMA, STAGE)
            .await
            .map_err(|source| StorageError::Promote { source })
    }

    async fn open(config: &Config, pool: Pool, schema: &str) -> Result<Self, StorageError> {
        let schema = schema.to_owned();
        let mut options = ConnectOptions::new(config.database.expose());
        options
            .max_connections(pool.max_connections)
            .connect_timeout(TIMEOUT)
            .acquire_timeout(TIMEOUT)
            .set_schema_search_path(schema.clone())
            .sqlx_logging(false);
        if let Some(idle) = pool.idle_timeout {
            options.idle_timeout(idle);
        }
        let db = Database::connect(options)
            .await
            .map_err(|source| StorageError::Connect {
                database: config.database.to_string(),
                source,
            })?;
        create_schema(&db, &schema).await?;
        tracing::info!(database = %config.database, schema, "storage connected");
        Ok(Self { db, schema })
    }

    pub fn db(&self) -> &DatabaseConnection {
        &self.db
    }

    pub fn schema(&self) -> &str {
        &self.schema
    }

    pub async fn lock_migrations(&self) -> Result<MigrationLock, StorageError> {
        MigrationLock::take(&self.db).await
    }

    pub async fn migrate(&self) -> Result<Vec<String>, StorageError> {
        let mut lock = self.lock_migrations().await?;
        match Self::discard_stage(&mut lock).await {
            Ok(false) => {}
            Ok(true) => tracing::warn!(
                schema = STAGE,
                "removed what a restore that did not finish had loaded"
            ),
            Err(error) => tracing::warn!(error = %error, "the next start tries again"),
        }
        let applied = self.apply(&migrations::KERNEL).await?;
        lock.release().await;
        tracing::info!(
            applied = ?applied,
            ledger = migrations::LEDGER,
            "kernel migrations are up to date"
        );
        Ok(applied)
    }

    pub async fn apply(&self, catalogue: &'static Migrations) -> Result<Vec<String>, StorageError> {
        self.blocking(move |db| async move { catalogue.apply(&db).await })
            .await
    }

    pub(crate) async fn mark(
        &self,
        catalogue: &'static Migrations,
        name: &str,
    ) -> Result<(), StorageError> {
        let name = name.to_owned();
        self.blocking(
            move |db| async move { catalogue.mark(&db, Marking::One(&name)).await.map(drop) },
        )
        .await
    }

    pub(crate) async fn unmark(
        &self,
        catalogue: &'static Migrations,
        name: &str,
    ) -> Result<(), StorageError> {
        let name = name.to_owned();
        self.blocking(move |db| async move { catalogue.unmark(&db, &name).await })
            .await
    }

    async fn blocking<T, F, Fut>(&self, work: F) -> Result<T, StorageError>
    where
        T: Send + 'static,
        F: FnOnce(DatabaseConnection) -> Fut + Send + 'static,
        Fut: Future<Output = migrator::Result<T>>,
    {
        let db = self.db.clone();
        let handle = tokio::runtime::Handle::current();
        Ok(tokio::task::spawn_blocking(move || handle.block_on(work(db))).await??)
    }

    pub async fn close(self) -> Result<(), StorageError> {
        self.db.close().await.map_err(StorageError::Query)
    }
}

async fn create_schema(db: &DatabaseConnection, schema: &str) -> Result<(), StorageError> {
    let failed = |source| StorageError::Schema {
        schema: schema.to_owned(),
        source,
    };
    let txn = db.begin().await.map_err(failed)?;
    txn.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({})", lock::SCHEMA))
        .await
        .map_err(failed)?;
    txn.execute_unprepared(&format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\""))
        .await
        .map_err(failed)?;
    txn.commit().await.map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DatabaseUrl;

    #[test]
    fn a_connect_error_names_the_database_without_its_password() {
        let url =
            DatabaseUrl::parse("postgres://keel_demo:s3cret@db.example.net/keel_demo").unwrap();
        let error = StorageError::Connect {
            database: url.to_string(),
            source: DbErr::Custom("refused".to_owned()),
        };
        let message = error.to_string();
        assert!(
            message.contains("keel_demo:***@db.example.net"),
            "{message}"
        );
        assert!(!message.contains("s3cret"), "{message}");
        assert!(message.contains("refused"), "{message}");
    }
}
