use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};
use keel_host::api::{HostExecutor, Origin, package_fact};

use crate::{PRODUCT, site};

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("hosting.site", "hosting.site.component.title")
        .icon("globe")
        .order(10)
        .covers([
            "hosting.sites",
            "hosting_site",
            "hosting.certificate",
            "hosting_certificate",
            "dns_peer",
            "dns_local",
        ])
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let packages = host.pkg();
    let nginx = packages.get("nginx").await;
    let php = packages.get("php-fpm").await;
    let sites = site::Entity::find().count(call.db()).await?;
    let facts = package_fact(ComponentFacts::new(), "nginx", nginx);
    Ok(package_fact(facts, "PHP", php).holds("hosting.site.component.sites", sites))
}
