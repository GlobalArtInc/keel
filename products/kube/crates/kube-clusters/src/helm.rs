use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::system::Texts;
use keel_kube_client::Scope;

use crate::object_place::{Gate, Refusal};
use crate::showing::Showing;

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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstalledReleases {
    pub known: Vec<InstalledRelease>,
    pub unread: usize,
    pub clusters: BTreeSet<String>,
}

#[async_trait]
pub trait Releases: Send + Sync {
    async fn installed(
        &self,
        db: &Db,
        cluster: Option<&str>,
        showing: &Showing,
    ) -> Result<InstalledReleases>;

    async fn unseen(
        &self,
        db: &Db,
        cluster: Option<&str>,
        showing: &Showing,
        found: &InstalledReleases,
        texts: &dyn Texts,
        lang: &str,
    ) -> Result<Vec<String>>;

    fn refusal(&self, gate: &Gate, wanted: &Scope) -> Option<Refusal>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelmSource {
    pub object: &'static str,
    pub name: String,
    pub namespace: String,
    pub address: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoundSources {
    pub sources: Vec<HelmSource>,
    pub is_cut: bool,
}

#[async_trait]
pub trait HelmSources: Send + Sync {
    async fn used_by_flux(&self, db: &Db, gate: &Gate) -> Result<Result<FoundSources, Refusal>>;
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
