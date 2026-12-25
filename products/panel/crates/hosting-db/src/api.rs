use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect};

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

#[async_trait]
pub trait Databases: Send + Sync {
    async fn of_user(&self, db: &Db, account: &Id, user: &Id) -> Result<Vec<String>>;
    async fn elsewhere(&self, db: &Db, account: &Id, user: &Id) -> Result<Vec<String>>;
}
