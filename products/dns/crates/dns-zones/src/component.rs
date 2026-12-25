use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};
use keel_host::api::{HostExecutor, Origin, component_programs, package_fact};

use crate::{PRODUCT, replica, zone};

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("dns", "dns.component.title")
        .icon("network")
        .order(50)
        .covers(["dns_record", "dns_template"])
        .facts(facts)
        .programs(component_programs(PRODUCT, ["bind"]))
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let bind = host.pkg().get("bind9").await;
    let zones = zone::Entity::find().count(call.db()).await?;
    let mut facts =
        package_fact(ComponentFacts::new(), "BIND", bind).holds("dns.component.zones", zones);
    let replicas = replica::row::Entity::find().count(call.db()).await?;
    if replicas > 0 {
        facts = facts.holds("dns.component.replicas", replicas);
    }
    Ok(facts)
}
