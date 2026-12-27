use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::future::BoxFuture;
use keel::sdk::system::{PermissionCatalogue, Texts};

use crate::api::Asking;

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
        let principal = self.call.principal();
        principal.scope.admits(func)
            && principal.scope.admits_write()
            && self.permissions.holds(principal, permission)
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
