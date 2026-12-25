use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
use keel_host::api::{HostExecutor, Origin, upstream_version};

use crate::{PRODUCT, database, login, server};

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("hosting.database", "hosting.database.component.title")
        .icon("database")
        .order(40)
        .covers(["hosting_database"])
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let mariadb = host.pkg().get("mariadb-server").await?;
    let mut servers = server::Entity::find();
    if mariadb.is_none() {
        servers = servers.filter(server::Column::Id.ne(server::LOCAL));
    }
    let servers = servers.count(call.db()).await?;
    let databases = database::Entity::find().count(call.db()).await?;
    let mut facts = ComponentFacts::new()
        .package("MariaDB", mariadb.as_deref().map(upstream_version))
        .holds("hosting.database.component.servers", servers)
        .holds("hosting.database.component.databases", databases);
    if databases == 0 {
        let logins = login::Entity::find().count(call.db()).await?;
        if logins > 0 {
            facts = facts.holds("hosting.database.component.logins", logins);
        }
    }
    Ok(facts)
}
