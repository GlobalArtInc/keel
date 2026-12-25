use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;

pub async fn local_postgres<C: ConnectionTrait>(_db: &C) -> Result<Option<Id>> {
    Ok(None)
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
}
