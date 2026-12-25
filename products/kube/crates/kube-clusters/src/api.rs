use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::system::SecretCipher;
use keel_kube_client::{Client, Scope};

use crate::{access, cluster, poll};

const CREDENTIAL: &str = "kube.cluster.error.credential";

pub struct Connected {
    pub id: String,
    pub name: String,
    pub reachable: bool,
    pub secrets: Option<Scope>,
}

#[async_trait]
pub trait Clusters: Send + Sync {
    async fn connected(&self, db: &Db) -> Result<Vec<Connected>>;
    async fn open(&self, db: &Db, id: &str) -> Result<Client>;
}

#[derive(Default)]
pub(crate) struct Stored {
    cipher: OnceLock<Arc<dyn SecretCipher>>,
}

impl Stored {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.cipher.set(ctx.require::<dyn SecretCipher>()?);
        Ok(())
    }
}

#[async_trait]
impl Clusters for Stored {
    async fn connected(&self, db: &Db) -> Result<Vec<Connected>> {
        let rows = cluster::Entity::find()
            .filter(cluster::Column::CredentialSealed.is_not_null())
            .order_by_asc(cluster::Column::Name)
            .all(db)
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| Connected {
                reachable: row.state == "connected",
                secrets: row
                    .secrets
                    .then(|| poll::narrowed(&row).map_or(Scope::All, Scope::Named)),
                id: row.id,
                name: row.name,
            })
            .collect())
    }

    async fn open(&self, db: &Db, id: &str) -> Result<Client> {
        let row = cluster::Entity::find_by_id(id)
            .one(db)
            .await?
            .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
        let cipher = self
            .cipher
            .get()
            .ok_or_else(|| KeelError::unavailable(CREDENTIAL))?;
        access::client(&row, cipher.as_ref()).map_err(|_| KeelError::unavailable(CREDENTIAL))
    }
}
