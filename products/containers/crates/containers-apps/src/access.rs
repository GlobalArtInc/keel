use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::future::BoxFuture;
use keel::sdk::system::{PermissionCatalogue, Texts};
use keel::types::Scope;
use keel_containers_publish::api::{Asking, Deed, HOSTING_OFF, Websites};

use crate::advance::ADVANCE;
use crate::run::RUN;

pub(crate) const STACK_SAVE: &str = "containers.stack.save";
pub(crate) const STACK_PLAN: &str = "containers.stack.plan";
pub(crate) const STACK_APPLY: &str = "containers.stack.apply";
pub(crate) const STACK_GET: &str = "containers.stack.get";
pub(crate) const STACK_LIST: &str = "containers.stack.list";
pub(crate) const PUBLICATION_CREATE: &str = "containers.publication.create";
const RECORD_CREATE: &str = "dns.record.create";
const STACK_READ: &str = "containers.stack.read";
const STACK_MANAGE: &str = "containers.stack.manage";
const PUBLICATION_MANAGE: &str = "containers.publication.manage";
const SITE_READ: &str = "hosting.site.read";
const SITE_MANAGE: &str = "hosting.site.manage";
const USER_READ: &str = "hosting.user.read";
const CERTIFICATE_MANAGE: &str = "hosting.certificate.manage";
const ZONE_READ: &str = "dns.zone.read";
const ZONE_MANAGE: &str = "dns.zone.manage";
const TOKEN_SCOPE: &str = "keel.error.token_scope";
const TOKEN_READ_ONLY: &str = "keel.error.token_read_only";
const NO_PERMISSION: &str = "keel.error.permission";
const COMPONENT_OFF: &str = "keel.error.component_off";
const SITES: (&str, &str) = ("hosting.site", "hosting.site.component.title");
const DNS: (&str, &str) = ("dns", "dns.component.title");
const COMPONENTS: [(&str, &str); 2] = [
    (
        "containers.container",
        "containers.container.component.title",
    ),
    ("containers.stack", "containers.stack.component.title"),
];
const OF_THE_TASK: [(&str, &str); 9] = [
    (STACK_SAVE, STACK_MANAGE),
    (STACK_PLAN, STACK_READ),
    (STACK_APPLY, STACK_MANAGE),
    (STACK_GET, STACK_READ),
    (PUBLICATION_CREATE, PUBLICATION_MANAGE),
    ("hosting.site.publish", SITE_MANAGE),
    ("hosting.site.admitted", SITE_READ),
    ("hosting.site.list", SITE_READ),
    ("hosting.user.get", USER_READ),
];
const OF_THE_INSTALLER: [(&str, &str); 2] = [
    (STACK_LIST, STACK_READ),
    ("hosting.user.options", USER_READ),
];
const OF_THE_CERTIFICATE: [(&str, &str); 2] = [
    ("hosting.certificate.request", CERTIFICATE_MANAGE),
    ("hosting.certificate.issue", CERTIFICATE_MANAGE),
];
const OF_THE_RECORD: [(&str, &str); 1] = [(RECORD_CREATE, ZONE_MANAGE)];

pub(crate) struct Asker<'a, P> {
    call: &'a Call<P>,
    components: Arc<dyn Components>,
    permissions: Arc<dyn PermissionCatalogue>,
    texts: Arc<dyn Texts>,
    now: DateTime<Utc>,
}

impl<'a, P: Send + Sync> Asker<'a, P> {
    pub(crate) fn of(call: &'a Call<P>) -> Result<Self> {
        Ok(Self {
            components: call.require::<dyn Components>()?,
            permissions: call.require::<dyn PermissionCatalogue>()?,
            texts: call.require::<dyn Texts>()?,
            now: call.require::<dyn Clock>()?.now(),
            call,
        })
    }

    pub(crate) fn may_install(&self, websites: &dyn Websites) -> Result<()> {
        for component in COMPONENTS {
            self.turned_on(component)?;
        }
        if !websites.is_here() {
            return Err(KeelError::conflict(HOSTING_OFF));
        }
        if !websites.is_on(self.components.as_ref()) {
            return Err(self.is_off(SITES));
        }
        self.admit(&OF_THE_TASK)?;
        self.admit(&OF_THE_INSTALLER)
    }

    pub(crate) fn may_certify(&self) -> Result<()> {
        self.admit(&OF_THE_CERTIFICATE)
    }

    pub(crate) fn may_record(&self, websites: &dyn Websites) -> Result<()> {
        self.turned_on(DNS)?;
        self.admit(&OF_THE_RECORD)?;
        if !self.holds(ZONE_READ) {
            return Err(KeelError::forbidden(NO_PERMISSION).param("permission", ZONE_READ));
        }
        if websites.may(self, Deed::Record) {
            Ok(())
        } else {
            Err(self.is_off(DNS))
        }
    }

    pub(crate) fn still_works(&self) -> Result<()> {
        COMPONENTS
            .into_iter()
            .try_for_each(|component| self.turned_on(component))
    }

    fn turned_on(&self, component: (&str, &str)) -> Result<()> {
        if self.components.shown(component.0) {
            Ok(())
        } else {
            Err(self.is_off(component))
        }
    }

    fn is_off(&self, (component, title): (&str, &str)) -> KeelError {
        let name = self.texts.text(&self.principal().lang, title, &json!({}));
        KeelError::forbidden(COMPONENT_OFF)
            .param("component", component)
            .param("name", name.unwrap_or_else(|| component.to_owned()))
    }

    fn admit(&self, functions: &[(&str, &str)]) -> Result<()> {
        let principal = self.principal();
        for (function, permission) in functions {
            if !principal.scope.admits(function) {
                return Err(KeelError::forbidden(TOKEN_SCOPE).param("function", *function));
            }
            if !principal.scope.admits_write() {
                return Err(KeelError::forbidden(TOKEN_READ_ONLY).param("function", *function));
            }
            if !self.holds(permission) {
                return Err(KeelError::forbidden(NO_PERMISSION).param("permission", *permission));
            }
        }
        Ok(())
    }
}

pub(crate) fn narrowed(principal: &Principal, lets_encrypt: bool, dns_record: bool) -> Principal {
    let mut names = vec![RUN, ADVANCE];
    names.extend(OF_THE_TASK.map(|(function, _)| function));
    if lets_encrypt {
        names.extend(OF_THE_CERTIFICATE.map(|(function, _)| function));
    }
    if dns_record {
        names.extend(OF_THE_RECORD.map(|(function, _)| function));
    }
    let mut principal = principal.clone();
    principal.scope = Scope::Functions(names.into_iter().map(str::to_owned).collect());
    principal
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
