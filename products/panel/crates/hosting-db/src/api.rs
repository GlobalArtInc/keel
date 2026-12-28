use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};
use keel_dbclient::api::Server;
use keel_host::api::Origin;

use crate::server;

const ERROR_STORED: &str = "hosting.database.server.error.stored";

pub async fn local_postgres<C: ConnectionTrait>(db: &C) -> Result<Option<Id>> {
    let id: Option<String> = server::Entity::find()
        .select_only()
        .column(server::Column::Id)
        .filter(server::Column::Cluster.is_not_null())
        .into_tuple()
        .one(db)
        .await?;
    id.map(|id| {
        id.parse::<Id>().map_err(|_| {
            KeelError::internal(ERROR_STORED)
                .param("server", id.as_str())
                .param("field", "id")
        })
    })
    .transpose()
}

pub async fn names_of_servers<C: ConnectionTrait>(
    db: &C,
    servers: &[String],
) -> Result<Vec<String>> {
    if servers.is_empty() {
        return Ok(Vec::new());
    }
    Ok(server::Entity::find()
        .select_only()
        .column(server::Column::Name)
        .filter(server::Column::Id.is_in(servers))
        .order_by_asc(server::Column::Name)
        .into_tuple()
        .all(db)
        .await?)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostgresDatabase {
    pub name: String,
    pub barred: Option<PostgresBar>,
    pub access: Vec<PostgresAccess>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostgresBar {
    Name,
    Owner,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub struct PostgresAccess {
    pub login: String,
    pub write: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailedKind {
    Database,
    Login,
    LoginWithoutPassword,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failed {
    pub id: String,
    pub name: String,
    pub kind: FailedKind,
    pub changed_at: DateTime<Utc>,
}

#[async_trait]
pub trait Databases: Send + Sync {
    async fn of_user(&self, db: &Db, account: &Id, user: &Id) -> Result<Vec<String>>;
    async fn postgres_of_user(
        &self,
        db: &Db,
        account: &Id,
        user: &Id,
    ) -> Result<Vec<PostgresDatabase>>;
    async fn elsewhere(&self, db: &Db, account: &Id, user: &Id) -> Result<Vec<String>>;
    async fn catch_up_postgres(
        &self,
        db: &Db,
        origin: &Origin,
        account: &Id,
        user: &Id,
        restored: &PostgresDatabase,
    ) -> Result<()>;
    async fn compare(&self, db: &Db, origin: &Origin) -> Result<()>;
    async fn failed(&self, db: &Db, user: &Id) -> Result<Vec<Failed>>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteServer {
    pub id: String,
    pub name: String,
    pub login: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteDatabase {
    pub name: String,
    pub size_bytes: Option<u64>,
    pub owner: Option<String>,
    pub held: Option<HeldDatabase>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldDatabase {
    pub id: String,
    pub account: String,
    pub user: String,
}

#[async_trait]
pub trait RemotePostgres: Send + Sync {
    async fn servers(&self, db: &Db) -> Result<Vec<RemoteServer>>;
    async fn databases(&self, db: &Db, server: &str) -> Result<Vec<RemoteDatabase>>;
    async fn names(&self, db: &Db, server: &str) -> Result<BTreeSet<String>>;
    async fn known(&self, db: &Db, databases: &[String]) -> Result<BTreeSet<String>>;
    async fn target(&self, db: &Db, server: &str) -> Result<Server>;
}
