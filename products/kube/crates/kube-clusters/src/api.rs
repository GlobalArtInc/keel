use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::serde_json::Map;
use keel::sdk::system::SecretCipher;

use crate::access::{self, Granted, Refused};
use crate::address::{self, Address};
use crate::object_place::is_wide;
use crate::{absent, cluster};

pub use crate::helm::{
    ChartUse, ChartVerdict, Charts, FoundSources, HelmSource, HelmSources, InstalledRelease,
    InstalledReleases, Newest, Releases,
};
pub use crate::kinds::{OwnColumn, SECTIONS, Section};
pub use crate::lanes::Lanes;
pub use crate::object_place::{AddressKind, Gate, ObjectAddress, ObjectRow, Refusal};
pub use crate::search::searched;
pub use crate::showing::{
    LONGEST as NAMESPACES_LONGEST, NAMESPACES_PARAM, NamespacesView, Showing,
};
pub use crate::snapshot::{Snapshot, all as snapshots, inside, one as snapshot, outside};
pub use crate::snapshots::Sheets;
pub use keel_kube_client::{Client, Scope};

pub const CLUSTER_PARAM: &str = "cluster";
pub const RELEASES_PATH: &str = "kube/resources/helm/releases";
pub const CHARTS_PATH: &str = "kube/resources/helm/charts";
pub const REPOSITORIES_PATH: &str = "kube/resources/helm/repositories";

pub(crate) const CONNECTED: &str = "connected";
const HELM_RELEASE: &str = "helm_release";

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
    pub at_once: bool,
    pub flux: Option<Scope>,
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

    pub(crate) async fn opening(&self, db: &Db, row: cluster::Model) -> Result<Opening> {
        let attached = self
            .attached
            .get()
            .ok_or_else(|| KeelError::unavailable("kube.cluster.error.credential"))?;
        Ok(Opening {
            panel: address::panel(attached.settings.as_ref(), db).await?,
            cipher: Arc::clone(&attached.cipher),
            row,
        })
    }
}

pub(crate) struct Opening {
    row: cluster::Model,
    cipher: Arc<dyn SecretCipher>,
    panel: Option<Address>,
}

impl Opening {
    pub(crate) async fn client(&self) -> Result<Client, Refused> {
        access::client(&self.row, self.cipher.as_ref(), self.panel.as_ref()).await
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
                Ok(granted) => {
                    let secrets = granted.secrets();
                    Some(Connected {
                        reachable: row.state == CONNECTED,
                        at_once: secrets
                            .as_ref()
                            .is_some_and(|wanted| is_wide(&granted.scope, wanted)),
                        flux: absent::may_have(row.kinds.as_ref(), HELM_RELEASE)
                            .then(|| granted.permitted()),
                        secrets,
                        id: row.id,
                        name: row.name,
                    })
                }
                Err(refused) => {
                    tracing::error!(cluster = row.id, error = %refused, "a cluster is left out");
                    None
                }
            })
            .collect())
    }

    async fn open(&self, db: &Db, id: &str) -> Result<Client> {
        let row = cluster::Entity::find_by_id(id)
            .one(db)
            .await?
            .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
        Ok(self.opening(db, row).await?.client().await?)
    }
}
