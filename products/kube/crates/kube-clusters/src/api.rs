use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::serde_json::Map;
use keel::sdk::system::SecretCipher;

use crate::access::{self, Granted};
use crate::{address, cluster};

pub use crate::lanes::Lanes;
pub use crate::snapshot::{Snapshot, all as snapshots};
pub use keel_kube_client::{Client, Scope};

pub const CLUSTER_PARAM: &str = "cluster";
pub const RELEASES_PATH: &str = "kube/resources/releases";

const CONNECTED: &str = "connected";

pub fn scoped_cluster(scope: &Map<String, Value>) -> Option<String> {
    scope.get(CLUSTER_PARAM).map(|given| {
        given
            .as_str()
            .and_then(|text| text.parse::<Id>().ok())
            .map(|id| id.to_string())
            .unwrap_or_default()
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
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

struct Attached {
    cipher: Arc<dyn SecretCipher>,
    settings: Arc<dyn SettingsSource>,
}

#[derive(Default)]
pub(crate) struct Stored {
    attached: OnceLock<Attached>,
}

impl Stored {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.attached.set(Attached {
            cipher: ctx.require::<dyn SecretCipher>()?,
            settings: ctx.require::<dyn SettingsSource>()?,
        });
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
            .filter_map(|row| match Granted::stored(&row) {
                Ok(granted) => Some(Connected {
                    reachable: row.state == CONNECTED,
                    secrets: granted.secrets(),
                    id: row.id,
                    name: row.name,
                }),
                Err(refused) => {
                    tracing::error!(cluster = row.id, error = %refused, "a cluster is left out");
                    None
                }
            })
            .collect())
    }

    async fn open(&self, db: &Db, id: &str) -> Result<Client> {
        let attached = self
            .attached
            .get()
            .ok_or_else(|| KeelError::unavailable("kube.cluster.error.credential"))?;
        let row = cluster::Entity::find_by_id(id)
            .one(db)
            .await?
            .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
        let panel = address::panel(attached.settings.as_ref(), db).await?;
        Ok(access::client(&row, attached.cipher.as_ref(), panel.as_ref()).await?)
    }
}
