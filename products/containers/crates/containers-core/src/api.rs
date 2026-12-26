use std::collections::HashMap;

use keel::prelude::*;

pub use keel_containers_registry::{Fault, Host, Login, Refused};

#[derive(Clone, Debug)]
pub struct RegistryLogin {
    pub login: Login,
    pub login_host: Option<Host>,
}

#[async_trait]
pub trait Projects: Send + Sync {
    async fn containers(
        &self,
        db: &Db,
        servers: &[String],
    ) -> Result<HashMap<(String, String), u64>>;
}

#[async_trait]
pub trait Registries: Send + Sync {
    async fn login_for(&self, db: &Db, host: &str) -> Result<Option<RegistryLogin>>;
}

#[async_trait]
pub trait RegistryProbe: Send + Sync {
    async fn check(
        &self,
        host: &Host,
        login_host: Option<&Host>,
        login: Option<&Login>,
    ) -> Result<(), Fault>;
}
