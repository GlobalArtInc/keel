use keel::prelude::*;

use crate::object_place::{Gate, Refusal};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledRelease {
    pub id: String,
    pub cluster_id: String,
    pub namespace: String,
    pub name: String,
    pub chart: String,
    pub version: String,
    pub managed_by: Option<String>,
}

#[async_trait]
pub trait Releases: Send + Sync {
    async fn installed(&self, db: &Db, cluster: Option<&str>) -> Result<Vec<InstalledRelease>>;

    fn refusal(&self, gate: &Gate) -> Option<Refusal>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelmSource {
    pub name: String,
    pub namespace: String,
    pub address: String,
}

#[async_trait]
pub trait HelmSources: Send + Sync {
    async fn used_by_flux(&self, db: &Db, gate: &Gate) -> Result<Result<Vec<HelmSource>, Refusal>>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartUse {
    pub chart: String,
    pub version: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChartVerdict {
    pub chart_id: Option<String>,
    pub newest: Newest,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Newest {
    #[default]
    Unknown,
    Installed,
    Newer(String),
}

#[async_trait]
pub trait Charts: Send + Sync {
    async fn verdicts(&self, db: &Db, used: &[ChartUse]) -> Result<Vec<ChartVerdict>>;
}
