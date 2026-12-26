use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};

use crate::kinds::{SECTIONS, Section};
use crate::workloads::{STORED, StoredSection};
use crate::{autoscaling, cluster};

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("kube.cluster", "kube.cluster.component.title")
        .icon("cloud")
        .order(60)
        .covers([
            "kube.workload",
            "kube.object",
            "kube.namespace",
            "kube.flux",
        ])
        .covers(SECTIONS.iter().map(Section::entity))
        .covers(STORED.iter().map(StoredSection::entity))
        .covers([autoscaling::ENTITY])
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let clusters = cluster::Entity::find().count(call.db()).await?;
    Ok(ComponentFacts::new().holds("kube.cluster.component.clusters", clusters))
}
