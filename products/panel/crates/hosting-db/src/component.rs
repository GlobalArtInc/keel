use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
use keel::sdk::{ComponentServices, ServiceNow, ServiceOutcome, ServiceTarget};
use keel_host::api::{
    HostExecutor, Origin, ServiceUnit, component_programs, component_services, package_fact,
};

use crate::host::{Effects, Errand};
use crate::{PRODUCT, database, login, server};

pub(crate) const ID: &str = "hosting.database";
pub(crate) const TITLE: &str = "hosting.database.component.title";
pub(crate) const MARIADB: &str = "mariadb";

pub(crate) fn definition() -> ComponentDef {
    let services = component_services(
        PRODUCT,
        [
            ServiceUnit::new(MARIADB),
            ServiceUnit::new("postgresql@*-clients").label("PostgreSQL *"),
        ],
    );
    ComponentDef::new(ID, TITLE)
        .icon("database")
        .order(40)
        .covers(["hosting_database"])
        .facts(facts)
        .switch("hosting.database.component.keeps", LocalServers(services))
        .programs(component_programs(PRODUCT, [MARIADB]))
}

struct LocalServers<S>(S);

#[async_trait]
impl<S: ComponentServices> ComponentServices for LocalServers<S> {
    fn names(&self) -> Vec<String> {
        self.0.names()
    }

    fn label(&self, name: &str) -> String {
        self.0.label(name)
    }

    fn covers(&self, name: &str) -> bool {
        self.0.covers(name)
    }

    async fn look(&self, call: Call<()>) -> Result<Vec<ServiceNow>> {
        self.0.look(call).await
    }

    async fn bring(&self, call: Call<()>, target: ServiceTarget) -> Result<Vec<ServiceOutcome>> {
        let errand = Errand::installation(call.db().clone(), call.request_id());
        let effects = Effects::of(&call);
        let brought = self.0.bring(call, target).await;
        let may_answer = match &brought {
            Ok(outcomes) => outcomes
                .iter()
                .any(|outcome| outcome.now.name == MARIADB && outcome.now.running),
            Err(_) => true,
        };
        if target == ServiceTarget::Running && may_answer {
            match effects {
                Ok(effects) => catch_up(&effects, &errand).await,
                Err(error) => tracing::error!(
                    error = %error,
                    "what waited for the database server was not done; the hourly job does it"
                ),
            }
        }
        brought
    }
}

async fn catch_up(effects: &Effects, errand: &Errand) {
    if let Err(error) = effects.send_again(errand, server::LOCAL).await {
        tracing::error!(
            error = %error,
            "the locks and unlocks that waited for the database server were not sent; the hourly job sends them"
        );
    }
    if let Err(error) = effects.check_undumped(errand).await {
        tracing::error!(
            error = %error,
            "the databases that a restored backup has no dump of were not looked up; the hourly job looks them up"
        );
    }
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let mariadb = host.pkg().get("mariadb-server").await;
    let local = server::Entity::find_by_id(server::LOCAL)
        .one(call.db())
        .await?;
    let outside =
        !matches!(mariadb, Ok(None)) && local.is_some_and(|row| row.unassigned_count != Some(0));
    let mut servers = server::Entity::find();
    if matches!(mariadb, Ok(None)) {
        servers = servers.filter(server::Column::Id.ne(server::LOCAL));
    }
    let servers = servers.count(call.db()).await?;
    let databases = database::Entity::find().count(call.db()).await?;
    let here = database::Entity::find()
        .filter(database::Column::ServerId.eq(server::LOCAL))
        .count(call.db())
        .await?;
    let mut facts = package_fact(ComponentFacts::new(), "MariaDB", mariadb)
        .holds("hosting.database.component.servers", servers)
        .holds("hosting.database.component.databases", databases)
        .affects("hosting.database.component.here", here)
        .affects("hosting.database.component.outside", u64::from(outside))
        .affects("hosting.database.component.copies", here)
        .affects("hosting.database.component.dumps", here);
    if databases == 0 {
        let logins = login::Entity::find().count(call.db()).await?;
        if logins > 0 {
            facts = facts.holds("hosting.database.component.logins", logins);
        }
    }
    Ok(facts)
}
