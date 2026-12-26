use std::time::Duration;

use keel::prelude::*;
use keel_kube_charts::index::CONFIG_KIND;
use keel_registry::{Client, FILE_CAP, FILE_LIMIT, LIMIT, OCI_LIMIT};

pub use keel_registry::{Fetched, FileFault, Login, Repository};

const JUDGE: Duration = Duration::from_secs(4);

#[async_trait]
pub trait ChartFiles: Send + Sync {
    async fn admits(&self, url: &str) -> Result<(), FileFault>;

    async fn file(
        &self,
        url: &str,
        etag: Option<&str>,
        login: Option<&Login>,
    ) -> Result<Fetched, FileFault>;

    async fn tags(
        &self,
        repository: &Repository,
        login: Option<&Login>,
    ) -> Result<Vec<String>, FileFault>;

    async fn config(
        &self,
        repository: &Repository,
        tag: &str,
        login: Option<&Login>,
    ) -> Result<Option<Vec<u8>>, FileFault>;
}

pub(crate) struct Network;

#[async_trait]
impl ChartFiles for Network {
    async fn admits(&self, url: &str) -> Result<(), FileFault> {
        Client::new(JUDGE)?.admits(url).await
    }

    async fn file(
        &self,
        url: &str,
        etag: Option<&str>,
        login: Option<&Login>,
    ) -> Result<Fetched, FileFault> {
        Client::new(LIMIT)?
            .file(url, etag, login, FILE_CAP, FILE_LIMIT)
            .await
    }

    async fn tags(
        &self,
        repository: &Repository,
        login: Option<&Login>,
    ) -> Result<Vec<String>, FileFault> {
        Client::new(LIMIT)?.tags(repository, login, OCI_LIMIT).await
    }

    async fn config(
        &self,
        repository: &Repository,
        tag: &str,
        login: Option<&Login>,
    ) -> Result<Option<Vec<u8>>, FileFault> {
        Client::new(LIMIT)?
            .config(repository, tag, CONFIG_KIND, login, OCI_LIMIT)
            .await
    }
}
