use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
use keel::sdk::{ComponentServices, ServiceNow, ServiceOutcome, ServiceTarget};
use keel_host::api::{
    HostExecutor, Origin, ServiceUnit, component_programs, component_services, package_fact,
};

use crate::api::local_postgres;
use crate::host::{Effects, Errand};
use crate::{PRODUCT, database, login, server};

pub(crate) const ID: &str = "hosting.database";
pub(crate) const TITLE: &str = "hosting.database.component.title";
pub(crate) const MARIADB: &str = "mariadb";
const CLIENTS: &str = "postgresql@*-clients";

pub(crate) fn definition() -> ComponentDef {
    let services = component_services(
        PRODUCT,
        [
            ServiceUnit::new(MARIADB),
            ServiceUnit::new(CLIENTS).label("PostgreSQL *"),
        ],
    );
    ComponentDef::new(ID, TITLE)
        .icon("database")
        .order(40)
        .covers(["hosting_database"])
        .facts(facts)
        .switch("hosting.database.component.keeps", LocalServers(services))
        .programs(component_programs(PRODUCT, ["mariadb", "postgresql"]).open(
            "postgresql",
            ProgramState::Absent,
            "hosting.database.component.install",
            "hosting.database.postgresql.install",
        ))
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
        let outcomes = self.0.bring(call, target).await?;
        let running = |mariadb: bool| {
            target == ServiceTarget::Running
                && outcomes
                    .iter()
                    .any(|outcome| outcome.now.running && (outcome.now.name == MARIADB) == mariadb)
        };
        let (mariadb, postgresql) = (running(true), running(false));
        if mariadb || postgresql {
            match effects {
                Ok(effects) => {
                    if mariadb {
                        catch_up(&effects, &errand).await;
                    }
                    if postgresql {
                        catch_up_postgresql(&effects, &errand).await;
                    }
                }
                Err(error) => tracing::error!(
                    error = %error,
                    "what waited for the database server was not done; the hourly job does it"
                ),
            }
        }
        Ok(outcomes)
    }
}

async fn send_waiting(effects: &Effects, errand: &Errand, server: &str) {
    if let Err(error) = effects.send_again(errand, server).await {
        tracing::error!(
            server,
            error = %error,
            "the locks and unlocks that waited for the database server were not sent; the hourly job sends them"
        );
    }
}

async fn catch_up_postgresql(effects: &Effects, errand: &Errand) {
    match local_postgres(&errand.db).await {
        Ok(Some(server)) => send_waiting(effects, errand, &server.to_string()).await,
        Ok(None) => {}
        Err(error) => tracing::error!(
            error = %error,
            "the PostgreSQL server of this host could not be read, so its waiting locks and unlocks were not sent; the hourly job sends them"
        ),
    }
}

async fn catch_up(effects: &Effects, errand: &Errand) {
    send_waiting(effects, errand, server::LOCAL).await;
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
    let mut servers = server::Entity::find();
    if matches!(mariadb, Ok(None)) {
        servers = servers.filter(server::Column::Id.ne(server::LOCAL));
    }
    let servers = servers.count(call.db()).await?;
    let databases = database::Entity::find().count(call.db()).await?;
    let here = database::Entity::find()
        .filter(database::Column::ServerId.is_in(server::ids_on_this_host(call.db()).await?))
        .count(call.db())
        .await?;
    let mut facts = package_fact(ComponentFacts::new(), "MariaDB", mariadb)
        .holds("hosting.database.component.servers", servers)
        .holds("hosting.database.component.databases", databases)
        .affects("hosting.database.component.here", here)
        .affects("hosting.database.component.copies", here);
    if databases == 0 {
        let logins = login::Entity::find().count(call.db()).await?;
        if logins > 0 {
            facts = facts.holds("hosting.database.component.logins", logins);
        }
    }
    Ok(facts)
}
