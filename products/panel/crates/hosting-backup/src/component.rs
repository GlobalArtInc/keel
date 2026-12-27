use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};

use crate::{backup, schedule};

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("hosting.backup", "hosting.backup.component.title")
        .icon("archive")
        .order(70)
        .covers(["hosting_backup"])
        .needs(["hosting.site"])
        .facts(facts)
        .pause("hosting.backup.component.keeps")
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let backups = backup::Entity::find().count(call.db()).await?;
    let schedules = schedule::Entity::find().count(call.db()).await?;
    Ok(ComponentFacts::new()
        .holds("hosting.backup.component.backups", backups)
        .holds("hosting.backup.component.schedules", schedules))
}
