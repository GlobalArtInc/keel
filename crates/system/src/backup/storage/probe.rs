use std::time::Duration;

use keel_sdk::bytes::Bytes;
use keel_sdk::prelude::*;
use keel_storage::{Checked, Client, Fault, Keys, Place, Style};
use tokio::time::timeout;

use super::given::Reached;

const PATIENCE: Duration = Duration::from_secs(30);

#[async_trait]
pub trait StorageProbe: Send + Sync {
    async fn check(&self, place: &Place, keys: &Keys, class: Option<&str>) -> Checked;

    async fn head(&self, place: &Place, keys: &Keys, name: &str) -> Result<Option<u64>, Fault>;

    async fn put(
        &self,
        place: &Place,
        keys: &Keys,
        class: Option<&str>,
        name: &str,
        bytes: &[u8],
    ) -> Result<(), Fault>;
}

pub(super) struct Reach {
    reached: Reached,
    other: Option<Arc<dyn StorageProbe>>,
}

impl Reach {
    pub(super) fn of<P>(call: &Call<P>, reached: Reached) -> Self {
        Self {
            reached,
            other: call.require::<dyn StorageProbe>().ok(),
        }
    }

    pub(super) fn found(self, region: &str, style: Style) -> Result<Self> {
        Ok(Self {
            reached: self.reached.found(region, style)?,
            other: self.other,
        })
    }

    pub(super) fn place(&self) -> &Place {
        &self.reached.place
    }

    pub(super) fn client(&self) -> &Client {
        &self.reached.client
    }

    pub(super) async fn check(&self) -> Checked {
        let reached = &self.reached;
        match &self.other {
            Some(other) => {
                other
                    .check(&reached.place, &reached.keys, reached.class.as_deref())
                    .await
            }
            None => reached.client.check().await,
        }
    }

    pub(super) async fn head(&self, name: &str) -> Result<Option<u64>, Fault> {
        let reached = &self.reached;
        let head = async {
            match &self.other {
                Some(other) => other.head(&reached.place, &reached.keys, name).await,
                None => reached.client.head(name).await,
            }
        };
        timeout(PATIENCE, head).await.unwrap_or(Err(Fault::Slow))
    }

    pub(super) async fn put(&self, name: &str, bytes: &[u8]) -> Result<(), Fault> {
        let reached = &self.reached;
        let put = async {
            match &self.other {
                Some(other) => {
                    let class = reached.class.as_deref();
                    other
                        .put(&reached.place, &reached.keys, class, name, bytes)
                        .await
                }
                None => {
                    reached
                        .client
                        .put(name, Bytes::copy_from_slice(bytes))
                        .await
                }
            }
        };
        timeout(PATIENCE, put).await.unwrap_or(Err(Fault::Slow))
    }
}
