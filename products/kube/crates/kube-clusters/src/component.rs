use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};

use crate::kinds::{SECTIONS, Section};
use crate::workloads::{STORED, StoredSection};
use crate::{autoscaling, cluster, custom_list, secrets};

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("kube.cluster", "kube.cluster.component.title")
        .icon("ship-wheel")
        .order(60)
        .covers([
            "kube.workload",
            "kube.object",
            "kube.namespace",
            "kube.flux",
        ])
        .covers(SECTIONS.iter().map(Section::entity))
        .covers(STORED.iter().map(StoredSection::entity))
        .covers([
            autoscaling::ENTITY,
            custom_list::ENTITY,
            secrets::SECTION.entity(),
        ])
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let clusters = cluster::Entity::find().count(call.db()).await?;
    Ok(ComponentFacts::new().holds("kube.cluster.component.clusters", clusters))
}
