use std::collections::BTreeMap;

use serde::Deserialize;

use crate::auth::RegistryAuth;
use crate::decode::or_default;
use crate::engine::{Engine, Inspect};
use crate::error::Error;
use crate::http::{ANSWER_LIMIT, Request};
use crate::path::Path;
use crate::pull::{self, Progress};
use crate::wire::Timeouts;

pub struct Images<'a> {
    engine: &'a Engine,
    within: Timeouts,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ImageSummary {
    pub id: String,
    #[serde(default, deserialize_with = "or_default")]
    pub repo_tags: Vec<String>,
    #[serde(default, deserialize_with = "or_default")]
    pub repo_digests: Vec<String>,
    pub created: i64,
    pub size: i64,
    #[serde(default, deserialize_with = "or_default")]
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Image {
    pub id: String,
    #[serde(default, deserialize_with = "or_default")]
    pub repo_tags: Vec<String>,
    #[serde(default, deserialize_with = "or_default")]
    pub repo_digests: Vec<String>,
    #[serde(default, deserialize_with = "or_default")]
    pub created: String,
    pub size: i64,
    #[serde(default, deserialize_with = "or_default")]
    pub architecture: String,
    #[serde(default, deserialize_with = "or_default")]
    pub os: String,
    #[serde(default, deserialize_with = "or_default")]
    pub config: ImageConfig,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ImageConfig {
    #[serde(default, deserialize_with = "or_default")]
    pub user: String,
    #[serde(default, deserialize_with = "or_default")]
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub enum RemovedImage {
    Untagged(String),
    Deleted(String),
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Usage {
    #[serde(default, deserialize_with = "or_default")]
    pub layers_size: i64,
    #[serde(default, deserialize_with = "or_default")]
    pub images: Vec<ImageUsage>,
    #[serde(default, deserialize_with = "or_default")]
    pub containers: Vec<ContainerUsage>,
    #[serde(default, deserialize_with = "or_default")]
    pub volumes: Vec<VolumeUsage>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ImageUsage {
    pub id: String,
    pub size: i64,
    #[serde(default, deserialize_with = "or_default")]
    pub shared_size: i64,
    #[serde(default, deserialize_with = "or_default")]
    pub containers: i64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ContainerUsage {
    pub id: String,
    #[serde(default, deserialize_with = "or_default")]
    pub size_rw: i64,
    #[serde(default, deserialize_with = "or_default")]
    pub size_root_fs: i64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct VolumeUsage {
    pub name: String,
    #[serde(rename = "UsageData")]
    pub used: Option<VolumeUsed>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct VolumeUsed {
    pub size: i64,
    pub ref_count: i64,
}

impl<'a> Images<'a> {
    pub(crate) fn new(engine: &'a Engine, within: Timeouts) -> Self {
        Self { engine, within }
    }

    pub fn list(&self) -> Result<Vec<ImageSummary>, Error> {
        self.engine.read(self.path().fixed("json"), self.within)
    }

    pub fn inspect(&self, reference: &str) -> Result<Inspect<Image>, Error> {
        let path = self.path().image(reference)?.fixed("json");
        self.engine.inspect(path, self.within)
    }

    pub fn pull(
        &self,
        reference: &str,
        auth: Option<&RegistryAuth>,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<(), Error> {
        pull::pull(self.engine, self.within, reference, auth, on_progress)
    }

    pub fn remove(&self, reference: &str) -> Result<Vec<RemovedImage>, Error> {
        let path = self.path().image(reference)?.flag("force", false)?;
        self.engine
            .ask(&Request::delete(path), self.within)?
            .body
            .json(ANSWER_LIMIT)
    }

    pub fn usage(&self) -> Result<Usage, Error> {
        let path = self.engine.path().fixed("system").fixed("df");
        self.engine.read(path, self.within)
    }

    fn path(&self) -> Path {
        self.engine.path().fixed("images")
    }
}
