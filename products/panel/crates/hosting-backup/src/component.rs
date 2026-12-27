use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};

use crate::{backup, databases, rule, schedule};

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
    let copies = databases::total(call.db()).await?;
    let own = schedule::Entity::find()
        .filter(schedule::Column::Mode.eq(schedule::OWN))
        .count(call.db())
        .await?;
    let common = rule::Entity::find()
        .filter(rule::Column::Enabled.eq(true))
        .count(call.db())
        .await?;
    Ok(ComponentFacts::new()
        .holds("hosting.backup.component.backups", backups + copies)
        .holds("hosting.backup.component.schedules", own + common))
}
