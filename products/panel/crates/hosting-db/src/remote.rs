use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Select};
use keel::sdk::system::SecretCipher;
use keel_dbclient::api::{Database, DbClient, Server};

use crate::api::{HeldDatabase, RemoteDatabase, RemotePostgres, RemoteServer};
use crate::database;
use crate::place::Place;
use crate::server::{self, KIND_POSTGRESQL, VIA_NETWORK};
use crate::servers::{self, Own};
use crate::sizes::SIZES_WAIT;
use crate::survey::bounded;

const DETACHED: &str = "hosting.database.error.detached";
const ERROR_STORED: &str = "hosting.database.server.error.stored";

#[derive(Default)]
pub(crate) struct Reach {
    means: OnceLock<Means>,
}

struct Means {
    client: Arc<dyn DbClient>,
    cipher: Arc<dyn SecretCipher>,
}

impl Reach {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let means = Means {
            client: ctx.require::<dyn DbClient>()?,
            cipher: ctx.require::<dyn SecretCipher>()?,
        };
        if self.means.set(means).is_err() {
            tracing::warn!("the remote databases were attached twice; the first services stand");
        }
        Ok(())
    }

    fn means(&self) -> Result<&Means> {
        self.means
            .get()
            .ok_or_else(|| KeelError::internal(DETACHED))
    }

    async fn on_server(&self, row: &server::Model) -> Result<Vec<Database>> {
        let means = self.means()?;
        let target = servers::target(row, means.cipher.as_ref())?;
        bounded(SIZES_WAIT, means.client.databases(&target)).await
    }
}

fn elsewhere() -> Select<server::Entity> {
    server::Entity::find()
        .filter(server::Column::Kind.eq(KIND_POSTGRESQL))
        .filter(server::Column::Via.eq(VIA_NETWORK))
        .filter(server::Column::Cluster.is_null())
}

async fn found(db: &Db, server: &str) -> Result<server::Model> {
    elsewhere()
        .filter(server::Column::Id.eq(server))
        .one(db)
        .await?
        .ok_or_else(servers::missing)
}

fn shown(row: server::Model) -> Result<RemoteServer> {
    let login = row.login.ok_or_else(|| {
        KeelError::internal(ERROR_STORED)
            .param("server", row.id.as_str())
            .param("field", "login")
    })?;
    Ok(RemoteServer {
        id: row.id,
        name: row.name,
        login,
    })
}

fn listed(
    place: &Place,
    own: &Own,
    on_server: Vec<Database>,
    kept: Vec<database::Model>,
) -> Vec<RemoteDatabase> {
    let mut held: HashMap<String, HeldDatabase> = kept
        .into_iter()
        .map(|row| {
            let held = HeldDatabase {
                id: row.id,
                account: row.account_id,
                user: row.user_id,
            };
            (row.name, held)
        })
        .collect();
    on_server
        .into_iter()
        .filter(|database| {
            database.accepts_connections
                && !database.reserved
                && !place.reserved_database(own, &database.name)
        })
        .map(|database| RemoteDatabase {
            held: held.remove(&database.name),
            name: database.name,
            size_bytes: database.size_bytes,
            owner: database.owner,
        })
        .collect()
}

#[async_trait]
impl RemotePostgres for Reach {
    async fn servers(&self, db: &Db) -> Result<Vec<RemoteServer>> {
        elsewhere()
            .order_by_asc(server::Column::Name)
            .all(db)
            .await?
            .into_iter()
            .map(shown)
            .collect()
    }

    async fn databases(&self, db: &Db, server: &str) -> Result<Vec<RemoteDatabase>> {
        let row = found(db, server).await?;
        let on_server = self.on_server(&row).await?;
        let own = servers::own(db).await?;
        let kept = database::Entity::find()
            .filter(database::Column::ServerId.eq(server))
            .all(db)
            .await?;
        Ok(listed(&Place::of(row)?, &own, on_server, kept))
    }

    async fn names(&self, db: &Db, server: &str) -> Result<BTreeSet<String>> {
        let row = found(db, server).await?;
        let on_server = self.on_server(&row).await?;
        Ok(on_server
            .into_iter()
            .map(|database| database.name)
            .collect())
    }

    async fn known(&self, db: &Db, databases: &[String]) -> Result<BTreeSet<String>> {
        let known: Vec<String> = database::Entity::find()
            .select_only()
            .column(database::Column::Id)
            .filter(database::Column::Id.is_in(databases))
            .into_tuple()
            .all(db)
            .await?;
        Ok(known.into_iter().collect())
    }

    async fn target(&self, db: &Db, server: &str) -> Result<Server> {
        let row = found(db, server).await?;
        servers::target(&row, self.means()?.cipher.as_ref())
    }
}
