use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};
use keel_host::api::{HostExecutor, Origin, upstream_version};

use crate::{PRODUCT, replica, zone};

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("dns", "dns.component.title")
        .icon("network")
        .order(50)
        .covers(["dns_record", "dns_template"])
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let bind = host.pkg().get("bind9").await?;
    let zones = zone::Entity::find().count(call.db()).await?;
    let mut facts = ComponentFacts::new()
        .package("BIND", bind.as_deref().map(upstream_version))
        .holds("dns.component.zones", zones);
    let replicas = replica::row::Entity::find().count(call.db()).await?;
    if replicas > 0 {
        facts = facts.holds("dns.component.replicas", replicas);
    }
    Ok(facts)
}
