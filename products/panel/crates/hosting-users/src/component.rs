use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};

use crate::user;

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("hosting.file", "hosting.file.component.title")
        .icon("folder")
        .order(20)
        .covers(["hosting.file-manager"])
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let homes = user::Entity::find()
        .filter(user::Column::Home.is_not_null())
        .count(call.db())
        .await?;
    Ok(ComponentFacts::new().holds("hosting.file.component.homes", homes))
}
