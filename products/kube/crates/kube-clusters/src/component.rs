use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};

use crate::cluster;

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("kube.cluster", "kube.cluster.component.title")
        .icon("cloud")
        .order(60)
        .covers(["kube.workload"])
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let clusters = cluster::Entity::find().count(call.db()).await?;
    Ok(ComponentFacts::new().holds("kube.cluster.component.clusters", clusters))
}
