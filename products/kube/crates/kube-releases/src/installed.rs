use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::system::Texts;
use keel_kube_client::Error;
use keel_kube_clusters::api::{
    Connected, Gate, InstalledRelease, InstalledReleases, Refusal, Releases, Scope, Showing, inside,
};

use crate::poll::Poller;
use crate::release;
use crate::releases::readable;

const UNREAD: &str = "kube.release.error.unread";

pub(crate) struct Installed {
    pub poller: Arc<Poller>,
}

#[async_trait]
impl Releases for Installed {
    async fn installed(
        &self,
        db: &Db,
        cluster: Option<&str>,
        showing: &Showing,
    ) -> Result<InstalledReleases> {
        let mut select = release::Entity::find()
            .filter(readable(db).await?)
            .filter(release::Column::Status.ne("uninstalled"));
        if let Some(cluster) = cluster {
            select = select.filter(release::Column::ClusterId.eq(cluster));
        }
        if let Some(named) = inside(&showing.scope(), release::Column::Namespace) {
            select = select.filter(named);
        }
        let rows = select
            .order_by_asc(release::Column::Name)
            .order_by_asc(release::Column::Id)
            .all(db)
            .await?;
        let clusters = rows.iter().map(|row| row.cluster_id.clone()).collect();
        let (unread, known): (Vec<_>, Vec<_>) =
            rows.into_iter().partition(|row| row.chart.is_empty());
        Ok(InstalledReleases {
            known: known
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
                .collect(),
            unread: unread.len(),
            clusters,
        })
    }

    async fn unseen(
        &self,
        db: &Db,
        cluster: Option<&str>,
        showing: &Showing,
        found: &InstalledReleases,
        texts: &dyn Texts,
        lang: &str,
    ) -> Result<Vec<String>> {
        let wanted = |cluster: &Connected| {
            let read = cluster.secrets.clone()?;
            (!found.clusters.contains(&cluster.id)).then(|| read.common(showing.scope()))
        };
        self.poller.notes(db, cluster, wanted, texts, lang).await
    }

    fn refusal(&self, gate: &Gate, wanted: &Scope) -> Option<Refusal> {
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
        let is_unread = trouble.stale || !trouble.has_read(wanted);
        gate.silence()
            .or_else(|| is_unread.then(|| Refusal::Silent(UNREAD.to_owned())))
    }
}
