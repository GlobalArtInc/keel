use std::fmt;
use std::future::Future;
use std::iter;
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;

use crate::call::Call;
use crate::db::Db;
use crate::error::{KeelError, Result};

type Gather = Arc<dyn Fn(Call<()>) -> BoxFuture<'static, Result<ComponentFacts>> + Send + Sync>;
type Check = Arc<dyn Fn(Db) -> BoxFuture<'static, Result<ComponentFacts>> + Send + Sync>;

#[derive(Clone)]
pub struct ComponentDef {
    id: String,
    title: String,
    icon: Option<String>,
    order: i32,
    needs: Vec<String>,
    covers: Vec<String>,
    facts: Option<Gather>,
    switch: Option<Switch>,
    carries_panel: bool,
    programs: Option<Arc<dyn ComponentPrograms>>,
    program_switches: Vec<ProgramSwitch>,
    installs: &'static [&'static str],
    warns: Option<String>,
    restarts_if: Option<fn() -> bool>,
}

#[derive(Clone)]
struct Switch {
    keeps: String,
    services: Option<Arc<dyn ComponentServices>>,
}

#[derive(Clone)]
pub struct ProgramSwitch {
    program: String,
    title: String,
    services: Vec<String>,
    keeps: String,
    check: Check,
}

impl ProgramSwitch {
    pub fn new<I, S, F, Fut>(program: &str, title: &str, services: I, keeps: &str, check: F) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
        F: Fn(Db) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<ComponentFacts>> + Send + 'static,
    {
        Self {
            program: program.to_owned(),
            title: title.to_owned(),
            services: services.into_iter().map(Into::into).collect(),
            keeps: keeps.to_owned(),
            check: Arc::new(move |db| Box::pin(check(db))),
        }
    }

    pub fn program(&self) -> &str {
        &self.program
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn services(&self) -> &[String] {
        &self.services
    }

    pub fn keeps_key(&self) -> &str {
        &self.keeps
    }

    pub async fn check(&self, db: Db) -> Result<ComponentFacts> {
        (self.check)(db).await
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceTarget {
    Stopped,
    Running,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceNow {
    pub name: String,
    pub running: bool,
    pub enabled: Option<bool>,
}

impl ServiceNow {
    pub fn is(&self, target: ServiceTarget) -> bool {
        match target {
            ServiceTarget::Stopped => !self.running && self.enabled != Some(true),
            ServiceTarget::Running => self.running && self.enabled != Some(false),
        }
    }
}

#[derive(Debug)]
pub struct ServiceOutcome {
    pub now: ServiceNow,
    pub error: Option<KeelError>,
}

impl ServiceOutcome {
    pub fn unchanged(now: ServiceNow) -> Self {
        Self { now, error: None }
    }

    pub fn is(&self, target: ServiceTarget) -> bool {
        self.now.is(target) && (self.error.is_none() || self.now.enabled.is_some())
    }
}

#[async_trait]
pub trait ComponentServices: Send + Sync {
    fn names(&self) -> Vec<String>;
    fn label(&self, name: &str) -> String {
        name.to_owned()
    }
    fn declared(&self, name: &str) -> Option<String> {
        self.names().into_iter().find(|declared| declared == name)
    }
    fn covers(&self, name: &str) -> bool {
        self.declared(name).is_some()
    }
    async fn look(&self, call: Call<()>) -> Result<Vec<ServiceNow>>;
    async fn bring(
        &self,
        call: Call<()>,
        target: ServiceTarget,
        only: &[String],
    ) -> Result<Vec<ServiceOutcome>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramState {
    Running,
    Stopped,
    Installed,
    Partial,
    Absent,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramOpen {
    pub when: ProgramState,
    pub label_key: String,
    pub screen: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramRemoval {
    pub function: String,
    pub confirm_key: String,
    pub preview: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramTarget {
    pub function: String,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramNow {
    pub id: String,
    pub title: String,
    pub state: ProgramState,
    pub version: Option<String>,
    pub note: Option<String>,
    pub open: Option<ProgramOpen>,
    pub count: Option<u64>,
    pub removal: Option<ProgramTarget>,
}

#[async_trait]
pub trait ComponentPrograms: Send + Sync {
    fn ids(&self) -> Vec<String> {
        Vec::new()
    }

    fn opens(&self) -> Vec<ProgramOpen> {
        Vec::new()
    }

    fn removals(&self) -> Vec<ProgramRemoval> {
        Vec::new()
    }

    async fn list(&self, call: &Call<()>) -> Result<Vec<ProgramNow>>;
}

impl ComponentDef {
    pub fn new(id: &str, title: &str) -> Self {
        Self {
            id: id.to_owned(),
            title: title.to_owned(),
            icon: None,
            order: 0,
            needs: Vec::new(),
            covers: Vec::new(),
            facts: None,
            switch: None,
            carries_panel: false,
            programs: None,
            program_switches: Vec::new(),
            installs: &[],
            warns: None,
            restarts_if: None,
        }
    }

    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = Some(icon.to_owned());
        self
    }

    pub fn order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }

    pub fn needs<I, S>(mut self, ids: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.needs.extend(ids.into_iter().map(Into::into));
        self
    }

    pub fn covers<I, S>(mut self, prefixes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.covers.extend(prefixes.into_iter().map(Into::into));
        self
    }

    pub fn facts<F, Fut>(mut self, gather: F) -> Self
    where
        F: Fn(Call<()>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<ComponentFacts>> + Send + 'static,
    {
        self.facts = Some(Arc::new(move |call| Box::pin(gather(call))));
        self
    }

    pub fn switch(mut self, keeps: &str, services: impl ComponentServices + 'static) -> Self {
        self.switch = Some(Switch {
            keeps: keeps.to_owned(),
            services: Some(Arc::new(services)),
        });
        self
    }

    pub fn pause(mut self, keeps: &str) -> Self {
        self.switch = Some(Switch {
            keeps: keeps.to_owned(),
            services: None,
        });
        self
    }

    pub fn may_carry_panel(mut self) -> Self {
        self.carries_panel = true;
        self
    }

    pub fn programs(mut self, programs: impl ComponentPrograms + 'static) -> Self {
        self.programs = Some(Arc::new(programs));
        self
    }

    pub fn installs(mut self, programs: &'static [&'static str]) -> Self {
        self.installs = programs;
        self
    }

    pub fn warns(mut self, key: &str) -> Self {
        self.warns = Some(key.to_owned());
        self
    }

    pub fn restarts_if(mut self, check: fn() -> bool) -> Self {
        self.restarts_if = Some(check);
        self
    }

    pub fn program_switch(mut self, switch: ProgramSwitch) -> Self {
        self.program_switches.push(switch);
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn title_key(&self) -> &str {
        &self.title
    }

    pub fn icon_name(&self) -> Option<&str> {
        self.icon.as_deref()
    }

    pub fn order_value(&self) -> i32 {
        self.order
    }

    pub fn needed(&self) -> &[String] {
        &self.needs
    }

    pub fn prefixes(&self) -> impl Iterator<Item = &str> {
        iter::once(self.id.as_str()).chain(self.covers.iter().map(String::as_str))
    }

    pub fn stops(&self) -> bool {
        self.switch.is_some()
    }

    pub fn carries_panel(&self) -> bool {
        self.carries_panel
    }

    pub fn services(&self) -> Option<&Arc<dyn ComponentServices>> {
        self.switch.as_ref()?.services.as_ref()
    }

    pub fn program_source(&self) -> Option<&Arc<dyn ComponentPrograms>> {
        self.programs.as_ref()
    }

    pub fn to_install(&self) -> &'static [&'static str] {
        self.installs
    }

    pub fn warns_key(&self) -> Option<&str> {
        self.warns.as_deref()
    }

    pub fn needs_restart(&self) -> bool {
        self.restarts_if.is_some_and(|check| check())
    }

    pub fn program_switches(&self) -> &[ProgramSwitch] {
        &self.program_switches
    }

    pub fn keeps_key(&self) -> Option<&str> {
        self.switch.as_ref().map(|switch| switch.keeps.as_str())
    }

    pub async fn gather(&self, call: Call<()>) -> Result<Option<ComponentFacts>> {
        match &self.facts {
            Some(gather) => gather(call).await.map(Some),
            None => Ok(None),
        }
    }
}

impl fmt::Debug for ComponentDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ComponentDef")
            .field("id", &self.id)
            .field("needs", &self.needs)
            .field("covers", &self.covers)
            .field("facts", &self.facts.is_some())
            .field("stops", &self.stops())
            .field(
                "services",
                &self.services().map(|services| services.names()),
            )
            .field("programs", &self.programs.is_some())
            .field("installs", &self.installs)
            .field("warns", &self.warns)
            .field("restarts_if", &self.restarts_if.is_some())
            .field(
                "program_switches",
                &self
                    .program_switches
                    .iter()
                    .map(ProgramSwitch::program)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComponentFacts {
    packages: Vec<(String, Option<String>)>,
    held: Vec<(String, u64)>,
    affected: Vec<(String, u64)>,
}

impl ComponentFacts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn package(mut self, name: &str, version: impl Into<Option<String>>) -> Self {
        self.packages.push((name.to_owned(), version.into()));
        self
    }

    pub fn holds(mut self, key: &str, count: u64) -> Self {
        self.held.push((key.to_owned(), count));
        self
    }

    pub fn affects(mut self, key: &str, count: u64) -> Self {
        self.affected.push((key.to_owned(), count));
        self
    }

    pub fn packages(&self) -> &[(String, Option<String>)] {
        &self.packages
    }

    pub fn held(&self) -> &[(String, u64)] {
        &self.held
    }

    pub fn affected(&self) -> impl Iterator<Item = &(String, u64)> {
        self.held.iter().chain(&self.affected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_has_reached_its_target_when_it_runs_or_rests_now_and_after_a_restart() {
        let now = |running, enabled| ServiceNow {
            name: "vsftpd".to_owned(),
            running,
            enabled,
        };
        for (service, stopped, running) in [
            (now(false, Some(false)), true, false),
            (now(false, Some(true)), false, false),
            (now(true, Some(false)), false, false),
            (now(true, Some(true)), false, true),
            (now(false, None), true, false),
            (now(true, None), false, true),
        ] {
            assert_eq!(service.is(ServiceTarget::Stopped), stopped, "{service:?}");
            assert_eq!(service.is(ServiceTarget::Running), running, "{service:?}");
        }
        for (enabled, known) in [(Some(false), true), (None, false)] {
            let refused = ServiceOutcome {
                now: now(false, enabled),
                error: Some(KeelError::unavailable("host.error.args")),
            };
            assert_eq!(refused.is(ServiceTarget::Stopped), known);
            assert!(ServiceOutcome::unchanged(refused.now).is(ServiceTarget::Stopped));
        }
    }

    #[tokio::test]
    async fn a_component_covers_its_own_id_and_gathers_what_it_was_told_to() {
        let bare = ComponentDef::new("dns", "dns.component.title");
        assert_eq!(bare.prefixes().collect::<Vec<_>>(), ["dns"]);
        assert_eq!((bare.icon_name(), bare.order_value()), (None, 0));
        let call = || crate::tests::read_handle().call(());
        assert_eq!(bare.gather(call()).await.unwrap(), None);
        assert!(!bare.stops() && bare.services().is_none() && bare.keeps_key().is_none());
        let paused = bare.clone().pause("dns.component.keeps");
        assert!(paused.stops() && paused.services().is_none());
        assert_eq!(paused.keeps_key(), Some("dns.component.keeps"));
        assert_eq!(paused.warns_key(), None);
        let warning = paused.warns("dns.component.warns");
        assert_eq!(warning.warns_key(), Some("dns.component.warns"));

        let site = ComponentDef::new("hosting.site", "hosting.site.component.title")
            .icon("globe")
            .order(10)
            .needs(["dns"])
            .covers(["hosting.certificate"])
            .facts(|call| async move {
                Ok(ComponentFacts::new()
                    .package("nginx", "1.26.3".to_owned())
                    .package("php", None::<String>)
                    .affects("hosting.site.component.certificates", 2)
                    .holds(
                        "hosting.site.component.sites",
                        call.principal().login.len() as u64,
                    ))
            });
        assert_eq!(site.id(), "hosting.site");
        assert_eq!(site.title_key(), "hosting.site.component.title");
        assert_eq!((site.icon_name(), site.order_value()), (Some("globe"), 10));
        assert_eq!(site.needed(), ["dns"]);
        assert_eq!(
            site.prefixes().collect::<Vec<_>>(),
            ["hosting.site", "hosting.certificate"]
        );
        let facts = site.gather(call()).await.unwrap().unwrap();
        assert_eq!(
            facts.packages(),
            [
                ("nginx".to_owned(), Some("1.26.3".to_owned())),
                ("php".to_owned(), None)
            ]
        );
        assert_eq!(
            facts.held(),
            [("hosting.site.component.sites".to_owned(), 5)]
        );
        assert_eq!(
            facts
                .affected()
                .map(|(_, count)| *count)
                .collect::<Vec<_>>(),
            [5, 2]
        );

        let broken = ComponentDef::new("dns", "dns.component.title")
            .facts(|_| async { Err(KeelError::unavailable("dns.error.silent")) });
        assert_eq!(
            broken.gather(call()).await.unwrap_err().key(),
            "dns.error.silent"
        );
    }
}
