use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};

use crate::release;

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("kube.release", "kube.release.component.title")
        .icon("package")
        .order(70)
        .needs(["kube.cluster"])
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let releases = release::Entity::find().count(call.db()).await?;
    Ok(ComponentFacts::new().holds("kube.release.component.releases", releases))
}
