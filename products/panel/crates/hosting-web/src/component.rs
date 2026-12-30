use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};
use keel::sdk::{ComponentServices, ServiceNow, ServiceOutcome, ServiceTarget};
use keel_host::api::{
    HostExecutor, Origin, ServiceUnit, component_programs, component_services, package_fact,
};
use rustix::fs::{Access, access};
use rustix::io::Errno;

use crate::api::SiteCertificates;
use crate::host::NGINX;
use crate::{PRODUCT, modules, site};

const PHP: &str = "PHP";
const TRANSFER: &str = "/var/lib/keel-panel-transfer";

struct WebServer<S>(S);

pub(crate) fn definition() -> ComponentDef {
    let services = component_services(
        PRODUCT,
        [
            ServiceUnit::new(NGINX),
            ServiceUnit::new("php*-fpm").label("PHP *"),
        ],
    );
    ComponentDef::new("hosting.site", "hosting.site.component.title")
        .icon("globe")
        .order(10)
        .covers([
            "hosting.sites",
            "hosting_site",
            "hosting.app",
            "hosting_app",
            "hosting.certificate",
            "hosting_certificate",
            "dns_peer",
            "dns_local",
        ])
        .facts(facts)
        .switch("hosting.site.component.keeps", WebServer(services))
        .may_carry_panel()
        .programs(
            [
                ProgramState::Running,
                ProgramState::Stopped,
                ProgramState::Installed,
                ProgramState::Partial,
            ]
            .into_iter()
            .fold(
                component_programs(PRODUCT, ["nginx", "php"]).count_modules("php"),
                |programs, state| {
                    programs.open(
                        "php",
                        state,
                        "hosting.site.component.modules",
                        modules::SAVE,
                    )
                },
            ),
        )
        .installs(&["web"])
        .restarts_if(|| waits_for_a_restart(TRANSFER))
}

fn waits_for_a_restart(folder: &str) -> bool {
    matches!(
        access(folder, Access::WRITE_OK),
        Err(Errno::ROFS | Errno::NOENT)
    )
}

#[async_trait]
impl<S: ComponentServices> ComponentServices for WebServer<S> {
    fn names(&self) -> Vec<String> {
        self.0.names()
    }

    fn label(&self, name: &str) -> String {
        self.0.label(name)
    }

    fn declared(&self, name: &str) -> Option<String> {
        self.0.declared(name)
    }

    async fn look(&self, call: Call<()>) -> Result<Vec<ServiceNow>> {
        self.0.look(call).await
    }

    async fn bring(
        &self,
        call: Call<()>,
        target: ServiceTarget,
        only: &[String],
    ) -> Result<Vec<ServiceOutcome>> {
        let certificates = call.require::<dyn SiteCertificates>().ok();
        let outcomes = self.0.bring(call, target, only).await?;
        let serving = target == ServiceTarget::Running
            && outcomes
                .iter()
                .any(|outcome| outcome.now.name == NGINX && outcome.now.running);
        if serving
            && let Some(certificates) = certificates
            && let Err(error) = certificates.resume().await
        {
            tracing::warn!(
                error = error.key(),
                "the certificates that came due while the web server was off wait for the nightly renewal"
            );
        }
        Ok(outcomes)
    }
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let packages = host.pkg();
    let nginx = packages.get(NGINX).await;
    let php = packages.get("php-fpm").await;
    let sites = site::Entity::find().count(call.db()).await?;
    let renewed = match call.require::<dyn SiteCertificates>() {
        Ok(certificates) => certificates.renewed(call.db()).await?,
        Err(_) => 0,
    };
    let facts = package_fact(ComponentFacts::new(), NGINX, nginx);
    Ok(package_fact(facts, PHP, php)
        .holds("hosting.site.component.sites", sites)
        .affects("hosting.site.component.certificates", renewed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_the_panel_may_write_asks_for_no_restart_and_a_missing_one_does() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().to_str().unwrap();
        assert!(!waits_for_a_restart(path));
        assert!(waits_for_a_restart(&format!("{path}/transfer")));
    }
}
