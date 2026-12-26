use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel_kube_clusters::api::{InstalledRelease, Releases};

use crate::release;

pub(crate) struct Installed;

#[async_trait]
impl Releases for Installed {
    async fn installed(&self, db: &Db, cluster: Option<&str>) -> Result<Vec<InstalledRelease>> {
        let mut select = release::Entity::find()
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
}
