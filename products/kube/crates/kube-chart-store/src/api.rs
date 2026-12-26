use std::time::Duration;

use keel::prelude::*;
use keel_registry::{Client, FILE_CAP, FILE_LIMIT, LIMIT};

pub use keel_registry::{Fetched, FileFault, Login};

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
}
