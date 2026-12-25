use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
use keel_host::api::{HostExecutor, Origin, component_programs, package_fact};

use crate::{PRODUCT, database, login, server};

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("hosting.database", "hosting.database.component.title")
        .icon("database")
        .order(40)
        .covers(["hosting_database"])
        .facts(facts)
        .programs(component_programs(PRODUCT, ["mariadb", "postgresql"]).open(
            "postgresql",
            ProgramState::Absent,
            "hosting.database.component.install",
            "hosting.database.postgresql.install",
        ))
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let mariadb = host.pkg().get("mariadb-server").await;
    let mut servers = server::Entity::find();
    if matches!(mariadb, Ok(None)) {
        servers = servers.filter(server::Column::Id.ne(server::LOCAL));
    }
    let servers = servers.count(call.db()).await?;
    let databases = database::Entity::find().count(call.db()).await?;
    let mut facts = package_fact(ComponentFacts::new(), "MariaDB", mariadb)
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
