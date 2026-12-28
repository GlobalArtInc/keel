use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, Select};
use keel::sdk::{ComponentServices, ServiceNow, ServiceOutcome, ServiceTarget};
use keel_host::api::{
    HostExecutor, Origin, ServiceUnit, component_programs, component_services, package_fact,
    software_change_note,
};

use crate::api::local_postgres;
use crate::engine::Underway;
use crate::host::{Effects, Errand};
use crate::place::ENGINE_ABSENT;
use crate::postgresql::{self, POSTGRESQL};
use crate::servers::{ERROR_ABSENT, local, mariadb_row, unused};
use crate::{PRODUCT, database, login, mariadb, server};

pub(crate) const ID: &str = "hosting.database";
pub(crate) const TITLE: &str = "hosting.database.component.title";
pub(crate) const MARIADB: &str = "mariadb";
const MARIADB_TITLE: &str = "MariaDB";
const POSTGRESQL_TITLE: &str = "PostgreSQL";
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
        .programs(LocalPrograms(
            component_programs(PRODUCT, [MARIADB, POSTGRESQL])
                .open(
                    MARIADB,
                    ProgramState::Absent,
                    "hosting.database.component.install",
                    mariadb::INSTALL,
                )
                .open(
                    MARIADB,
                    ProgramState::Partial,
                    "hosting.database.component.install",
                    mariadb::INSTALL,
                )
                .remove_previewed(
                    MARIADB,
                    mariadb::REMOVE,
                    mariadb::REMOVAL_TEXT,
                    mariadb::REMOVAL,
                    |_| async { Ok(None) },
                )
                .open(
                    POSTGRESQL,
                    ProgramState::Absent,
                    "hosting.database.component.install",
                    postgresql::INSTALL,
                )
                .open(
                    POSTGRESQL,
                    ProgramState::Partial,
                    "hosting.database.component.install",
                    postgresql::INSTALL,
                )
                .remove(
                    POSTGRESQL,
                    postgresql::REMOVE,
                    "hosting.database.server.confirm.remove",
                    |db| async move { local_postgres(&db).await },
                ),
        ))
        .program_switch(ProgramSwitch::new(
            MARIADB,
            MARIADB_TITLE,
            [MARIADB],
            "hosting.database.engine.mariadb.keeps",
            |db| async move {
                let local = server::Entity::find_by_id(server::LOCAL);
                spared(&db, MARIADB, local, ENGINE_ABSENT).await
            },
        ))
        .program_switch(ProgramSwitch::new(
            POSTGRESQL,
            POSTGRESQL_TITLE,
            [CLIENTS],
            "hosting.database.engine.postgresql.keeps",
            |db| async move {
                let clients = server::Entity::find().filter(server::Column::Cluster.is_not_null());
                spared(&db, POSTGRESQL, clients, ERROR_ABSENT).await
            },
        ))
}

async fn spared(
    db: &Db,
    program: &str,
    server: Select<server::Entity>,
    absent: &str,
) -> Result<ComponentFacts> {
    let engine = format!("hosting.database.engine.{program}");
    let row = unused(db, server, &format!("{engine}.in_use"))
        .await?
        .ok_or_else(|| KeelError::conflict(absent))?;
    server::refuse_leaving(&row)?;
    let outside = row.unassigned_count.is_some_and(|count| count > 0);
    Ok(ComponentFacts::new()
        .affects(&format!("{engine}.create"), 1)
        .affects(&format!("{engine}.choice"), 1)
        .affects("hosting.database.component.outside", u64::from(outside)))
}

fn engine_of(row: &server::Model) -> Option<(&'static str, &'static str)> {
    if row.id == server::LOCAL {
        Some((MARIADB, MARIADB_TITLE))
    } else if row.cluster.is_some() {
        Some((POSTGRESQL, POSTGRESQL_TITLE))
    } else {
        None
    }
}

pub(crate) async fn engine_off(
    parts: &dyn Components,
    db: &Db,
    row: &server::Model,
) -> Result<Option<&'static str>> {
    let Some((program, title)) = engine_of(row) else {
        return Ok(None);
    };
    let off = turned_off(parts, db, program).await?;
    Ok(off.then_some(title))
}

pub(crate) async fn turned_off(parts: &dyn Components, db: &Db, program: &str) -> Result<bool> {
    parts.recorded_off(db, &format!("{ID}:{program}")).await
}

pub(crate) async fn servers_off(parts: &dyn Components, db: &Db) -> Result<Vec<String>> {
    let mut off = Vec::new();
    for row in server::Entity::find().all(db).await? {
        if engine_off(parts, db, &row).await?.is_some() {
            off.push(row.id);
        }
    }
    Ok(off)
}

struct LocalPrograms<P>(P);

struct Ways {
    install: &'static str,
    remove: &'static str,
}

fn ways_of(program: &str) -> Option<Ways> {
    match program {
        MARIADB => Some(Ways {
            install: mariadb::INSTALL,
            remove: mariadb::REMOVE,
        }),
        POSTGRESQL => Some(Ways {
            install: postgresql::INSTALL,
            remove: postgresql::REMOVE,
        }),
        _ => None,
    }
}

impl<P: ComponentPrograms> LocalPrograms<P> {
    fn settle(&self, program: &mut ProgramNow, ways: &Ways, row: Option<server::Model>) {
        if [ProgramState::Absent, ProgramState::Unknown].contains(&program.state) {
            return;
        }
        if row.as_ref().is_none_or(server::leaving) {
            program.state = ProgramState::Partial;
        }
        if program.state == ProgramState::Partial {
            program.open = self
                .0
                .opens()
                .into_iter()
                .find(|open| open.when == ProgramState::Partial && open.screen == ways.install);
        }
        program.removal = Some(ProgramTarget {
            function: ways.remove.to_owned(),
            id: row.map_or_else(|| program.id.clone(), |row| row.id),
        });
    }
}

#[async_trait]
impl<P: ComponentPrograms> ComponentPrograms for LocalPrograms<P> {
    fn ids(&self) -> Vec<String> {
        self.0.ids()
    }

    fn opens(&self) -> Vec<ProgramOpen> {
        self.0.opens()
    }

    fn removals(&self) -> Vec<ProgramRemoval> {
        self.0.removals()
    }

    async fn list(&self, call: &Call<()>) -> Result<Vec<ProgramNow>> {
        let underway = call.require::<Underway>()?;
        let before = [MARIADB, POSTGRESQL].map(|id| (id, underway.now(id)));
        let mut listed = self.0.list(call).await?;
        for program in &mut listed {
            let Some(ways) = ways_of(&program.id) else {
                continue;
            };
            let begun = before.iter().find(|(id, _)| *id == program.id);
            let change = underway
                .now(&program.id)
                .or(begun.and_then(|(_, action)| *action));
            if let Some(action) = change {
                program.state = ProgramState::Unknown;
                program.note = Some(software_change_note(call, action)?);
                program.open = None;
                program.removal = None;
                continue;
            }
            let row = match program.id.as_str() {
                MARIADB => mariadb_row(call.db()).await,
                _ => local(call.db()).await,
            };
            match row {
                Ok(row) => self.settle(program, &ways, row),
                Err(error) => tracing::error!(
                    program = program.id.as_str(),
                    error = %error,
                    "the row of a database server of this host could not be read, so an unfinished installation or removal of it is not shown"
                ),
            }
        }
        Ok(listed)
    }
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

    fn declared(&self, name: &str) -> Option<String> {
        self.0.declared(name)
    }

    async fn look(&self, call: Call<()>) -> Result<Vec<ServiceNow>> {
        self.0.look(call).await
    }

    async fn bring(
        &self,
        call: Call<()>,
        target: ServiceTarget,
        only: &[String],
    ) -> Result<Vec<ServiceOutcome>> {
        let errand = Errand::installation(call.db().clone(), call.request_id());
        let effects = Effects::of(&call);
        let brought = self.0.bring(call, target, only).await;
        let may_answer = |mariadb: bool| match &brought {
            Ok(outcomes) => outcomes
                .iter()
                .any(|outcome| (outcome.now.name == MARIADB) == mariadb && outcome.now.running),
            Err(_) => only.iter().any(|name| (name == MARIADB) == mariadb),
        };
        let running = target == ServiceTarget::Running;
        let (mariadb, postgresql) = (running && may_answer(true), running && may_answer(false));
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
        brought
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
    if let Err(error) = effects.check_uncompared(errand).await {
        tracing::error!(
            error = %error,
            "the database users of a restored panel were not looked up; the hourly job looks them up"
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
    let parts = call.require::<dyn Components>()?;
    let mut resting = servers_off(parts.as_ref(), call.db()).await?;
    if matches!(mariadb, Ok(None)) {
        resting.push(server::LOCAL.to_owned());
    }
    let outside = !resting.iter().any(|id| id == server::LOCAL)
        && local.is_some_and(|row| row.unassigned_count != Some(0));
    let servers = server::Entity::find()
        .filter(server::Column::Id.is_not_in(resting))
        .count(call.db())
        .await?;
    let databases = database::Entity::find().count(call.db()).await?;
    let here = database::Entity::find()
        .filter(database::Column::ServerId.is_in(server::ids_on_this_host(call.db()).await?))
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
