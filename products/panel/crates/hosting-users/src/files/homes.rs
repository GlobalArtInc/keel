use std::path::PathBuf;
use std::sync::OnceLock;

use keel::prelude::*;
use keel_host::api::{HostExecutor, Origin};

use super::agent::Home;
use crate::api::{HostingHomes, HostingTransfer, Prepared, StarterPage};
use crate::config::HostingConfig;

const DETACHED: &str = "hosting.file.error.detached";

struct Attached {
    host: Arc<dyn HostExecutor>,
    config: Arc<HostingConfig>,
}

#[derive(Default)]
pub(crate) struct Homes {
    attached: OnceLock<Attached>,
}

impl Homes {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let attached = Attached {
            host: ctx.require::<dyn HostExecutor>()?,
            config: ctx.config::<HostingConfig>()?,
        };
        if self.attached.set(attached).is_err() {
            tracing::warn!("the homes of hosting users were attached twice; the first host stands");
        }
        Ok(())
    }

    fn attached(&self) -> Result<&Attached> {
        self.attached
            .get()
            .ok_or_else(|| KeelError::internal(DETACHED))
    }
}

impl HostingTransfer for Homes {
    fn path(&self, name: &str) -> Result<PathBuf> {
        Ok(self.attached()?.config.transfer_path(name))
    }
}

#[async_trait]
impl HostingHomes for Homes {
    async fn prepare(
        &self,
        origin: Origin,
        user: &str,
        path: &str,
        page: &StarterPage,
    ) -> Result<Prepared> {
        let Attached { host, config } = self.attached()?;
        Home::new(Arc::clone(host), origin, user)
            .prepare(config, path, page)
            .await
    }
}
