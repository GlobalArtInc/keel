use std::path::Path;
use std::sync::Arc;

use keel_sdk::Result;
use keel_sdk::async_trait::async_trait;

use super::Server;

#[derive(Clone)]
pub struct Watch {
    pub(crate) stopped: Arc<dyn Fn() -> bool + Send + Sync>,
    pub(crate) written: Arc<dyn Fn(u64) + Send + Sync>,
}

impl Watch {
    pub fn new(
        stopped: impl Fn() -> bool + Send + Sync + 'static,
        written: impl Fn(u64) + Send + Sync + 'static,
    ) -> Self {
        Self {
            stopped: Arc::new(stopped),
            written: Arc::new(written),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dumped {
    pub bytes: u64,
    pub sha256: String,
}

#[async_trait]
pub trait DbDumps: Send + Sync {
    async fn dump(
        &self,
        server: &Server,
        database: &str,
        into: &Path,
        watch: Watch,
    ) -> Result<Dumped>;
}
