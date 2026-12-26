use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};

use crate::entity::{chart, repository};

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("kube.chart", "kube.chart.component.title")
        .icon("book-open")
        .order(80)
        .needs(["kube.cluster"])
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let repositories = repository::Entity::find().count(call.db()).await?;
    let charts = chart::Entity::find().count(call.db()).await?;
    Ok(ComponentFacts::new()
        .holds("kube.chart.component.repositories", repositories)
        .holds("kube.chart.component.charts", charts))
}
