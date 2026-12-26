use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};

use crate::cluster;
use crate::kinds::{SECTIONS, Section};
use crate::secrets;

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("kube.cluster", "kube.cluster.component.title")
        .icon("cloud")
        .order(60)
        .covers([
            "kube.workload",
            "kube.object",
            "kube.deployment",
            "kube.namespace",
        ])
        .covers(SECTIONS.iter().map(Section::entity))
        .covers([secrets::SECTION.entity()])
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let clusters = cluster::Entity::find().count(call.db()).await?;
    Ok(ComponentFacts::new().holds("kube.cluster.component.clusters", clusters))
}
