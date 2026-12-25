use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::system::SecretCipher;
use keel_containers_registry::{Host, Login};

use crate::api::{Registries, RegistryLogin};
use crate::entity::registry;

pub(super) const ERROR_HOST: &str = "containers.registry.error.host";
pub(super) const ERROR_SEALED: &str = "containers.registry.error.sealed";

#[derive(Default)]
pub(crate) struct Kept(OnceLock<Arc<dyn SecretCipher>>);

impl Kept {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        self.0
            .set(ctx.require::<dyn SecretCipher>()?)
            .map_err(|_| KeelError::internal(ERROR_SEALED))
    }
}

#[async_trait]
impl Registries for Kept {
    async fn login_for(&self, db: &Db, host: &str) -> Result<Option<RegistryLogin>> {
        let cipher = self
            .0
            .get()
            .ok_or_else(|| KeelError::unavailable(ERROR_SEALED))?;
        let Ok(host) = Host::parse(host) else {
            return Ok(None);
        };
        let row = registry::Entity::find()
            .filter(registry::Column::Host.eq(host.as_str()))
            .one(db)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let login_host = login_host_of(&row)?;
        let login = opened(cipher.as_ref(), &row)?;
        Ok(login.map(|login| RegistryLogin { login, login_host }))
    }
}

pub(super) fn login_host_of(row: &registry::Model) -> Result<Option<Host>> {
    row.login_host
        .as_deref()
        .map(Host::parse)
        .transpose()
        .map_err(|_| KeelError::unavailable(ERROR_HOST))
}

pub(super) fn opened(cipher: &dyn SecretCipher, row: &registry::Model) -> Result<Option<Login>> {
    match (row.login.as_deref(), row.password_sealed.as_deref()) {
        (None, None) => Ok(None),
        (Some(user), Some(sealed)) => Login::new(user, unsealed(cipher, sealed)?.expose())
            .map(Some)
            .map_err(|_| KeelError::unavailable(ERROR_SEALED)),
        _ => Err(KeelError::unavailable(ERROR_SEALED)),
    }
}

pub(super) fn unsealed(cipher: &dyn SecretCipher, sealed: &str) -> Result<Secret> {
    cipher
        .open(sealed)
        .ok()
        .and_then(|plain| String::from_utf8(plain).ok())
        .map(Secret::new)
        .ok_or_else(|| KeelError::unavailable(ERROR_SEALED))
}
