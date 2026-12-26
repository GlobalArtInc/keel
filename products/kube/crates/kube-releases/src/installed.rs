use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel_kube_client::Error;
use keel_kube_clusters::api::{Gate, InstalledRelease, Refusal, Releases};

use crate::poll::Poller;
use crate::release;
use crate::releases::readable;

const UNREAD: &str = "kube.release.error.unread";

pub(crate) struct Installed {
    pub poller: Arc<Poller>,
}

#[async_trait]
impl Releases for Installed {
    async fn installed(&self, db: &Db, cluster: Option<&str>) -> Result<Vec<InstalledRelease>> {
        let mut select = release::Entity::find()
            .filter(readable(db).await?)
            .filter(release::Column::Chart.ne(""))
            .filter(release::Column::Status.ne("uninstalled"));
        if let Some(cluster) = cluster {
            select = select.filter(release::Column::ClusterId.eq(cluster));
        }
        let rows = select
            .order_by_asc(release::Column::Name)
            .order_by_asc(release::Column::Id)
            .all(db)
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| InstalledRelease {
                id: row.id,
                cluster_id: row.cluster_id,
                namespace: row.namespace,
                name: row.name,
                chart: row.chart,
                version: row.chart_version,
                managed_by: row.managed_by,
            })
            .collect())
    }

    fn refusal(&self, gate: &Gate) -> Option<Refusal> {
        if let Err(refusal) = gate.secrets() {
            return Some(refusal);
        }
        let trouble = self.poller.trouble(gate.id());
        if trouble.denied {
            return Some(gate.refusal(&Error::Forbidden {
                verb: "list",
                resource: "secrets".to_owned(),
                namespace: None,
                text: String::new(),
            }));
        }
        gate.silence()
            .or_else(|| trouble.stale.then(|| Refusal::Silent(UNREAD.to_owned())))
    }
}
