use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::future::BoxFuture;
use keel::sdk::system::{PermissionCatalogue, Texts};

use crate::api::Asking;

const TOKEN_SCOPE: &str = "keel.error.token_scope";
const TOKEN_READ_ONLY: &str = "keel.error.token_read_only";
const NO_PERMISSION: &str = "keel.error.permission";

pub(crate) struct Asker<'a, P> {
    call: &'a Call<P>,
    components: Arc<dyn Components>,
    permissions: Arc<dyn PermissionCatalogue>,
    texts: Arc<dyn Texts>,
    now: DateTime<Utc>,
}

impl<'a, P> Asker<'a, P> {
    pub(crate) fn of(call: &'a Call<P>) -> Result<Self> {
        Ok(Self {
            components: call.require::<dyn Components>()?,
            permissions: call.require::<dyn PermissionCatalogue>()?,
            texts: call.require::<dyn Texts>()?,
            now: call.require::<dyn Clock>()?.now(),
            call,
        })
    }

    pub(crate) fn say(&self, key: &str, params: Value) -> String {
        self.texts
            .text(&self.call.principal().lang, key, &params)
            .unwrap_or_else(|| key.to_owned())
    }

    pub(crate) fn may_call(&self, func: &str, permission: &str) -> bool {
        self.admit(func, permission).is_ok()
    }

    pub(crate) fn admit(&self, func: &str, permission: &str) -> Result<()> {
        let principal = self.call.principal();
        if !principal.scope.admits(func) {
            return Err(KeelError::forbidden(TOKEN_SCOPE).param("function", func));
        }
        if !principal.scope.admits_write() {
            return Err(KeelError::forbidden(TOKEN_READ_ONLY).param("function", func));
        }
        if !self.permissions.holds(principal, permission) {
            return Err(KeelError::forbidden(NO_PERMISSION).param("permission", permission));
        }
        Ok(())
    }
}

impl<P: Send + Sync> Asking for Asker<'_, P> {
    fn principal(&self) -> &Principal {
        self.call.principal()
    }

    fn holds(&self, permission: &str) -> bool {
        self.permissions.holds(self.call.principal(), permission)
    }

    fn components(&self) -> &dyn Components {
        self.components.as_ref()
    }

    fn texts(&self) -> &dyn Texts {
        self.texts.as_ref()
    }

    fn now(&self) -> DateTime<Utc> {
        self.now
    }

    fn invoke(&self, func: &'static str, params: Value) -> BoxFuture<'static, Result<Value>> {
        self.call.invoke(func, params)
    }

    fn invoke_internal(
        &self,
        func: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value>> {
        self.call.invoke_internal(func, params)
    }
}
