use std::collections::BTreeSet;
use std::net::{Ipv4Addr, TcpListener};
use std::ops::RangeInclusive;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::serde_json;
use keel_containers_core::api::{Known, known};
use keel_containers_rules::names::Name;

use crate::access::STACK_LIST;
use crate::entity::{KEPT, Options, app, hold};
use crate::manifest::App;

const PORTS: RangeInclusive<u16> = 20_000..=29_999;
const NAMES: u32 = 1000;
const PAGE: usize = 200;
const NAME_WRONG: &str = "containers.app.error.name";
const NAME_TAKEN: &str = "containers.app.error.name_taken";
const NO_NAME: &str = "containers.app.error.no_name";
const NO_PORT: &str = "containers.app.error.no_port";
const DOMAIN_TAKEN: &str = "containers.app.error.domain_taken";
const ANSWER: &str = "containers.app.error.answer";

pub(crate) struct Taken {
    known: Known,
    stacks: BTreeSet<String>,
    volumes: BTreeSet<String>,
    apps: Vec<hold::Model>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Stack {
    name: String,
    server_id: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Stacks {
    data: Vec<Stack>,
}

impl Taken {
    pub(crate) async fn on<P>(
        call: &Call<P>,
        server: &str,
        volumes: &BTreeSet<String>,
    ) -> Result<Self> {
        Ok(Self {
            known: known(call, server).await?,
            stacks: stacks(call, server).await?,
            volumes: volumes.clone(),
            apps: apps(call.db(), server).await?,
        })
    }

    pub(crate) async fn ports_on<P>(call: &Call<P>, server: &str) -> Result<Self> {
        Ok(Self {
            known: known(call, server).await?,
            stacks: BTreeSet::new(),
            volumes: BTreeSet::new(),
            apps: apps(call.db(), server).await?,
        })
    }

    pub(crate) fn name(&self, app: &App, given: Option<&str>) -> Result<String> {
        let Some(given) = given.map(str::trim).filter(|name| !name.is_empty()) else {
            return self.free_name(app);
        };
        if given.parse::<Name>().is_err() {
            return Err(KeelError::validation(NAME_WRONG).field("name"));
        }
        if self.holds_name(app, given) {
            return Err(KeelError::conflict(NAME_TAKEN)
                .field("name")
                .param("name", given));
        }
        Ok(given.to_owned())
    }

    pub(crate) fn free_name(&self, app: &App) -> Result<String> {
        (1..=NAMES)
            .map(|number| match number {
                1 => app.id.clone(),
                _ => format!("{}-{number}", app.id),
            })
            .find(|name| !self.holds_name(app, name))
            .ok_or_else(|| KeelError::conflict(NO_NAME).field("name"))
    }

    fn holds_name(&self, app: &App, name: &str) -> bool {
        let containers = format!("{name}-");
        self.stacks.contains(name)
            || self.apps.iter().any(|one| one.name == name)
            || self.known.containers.iter().any(|one| {
                one.project.as_deref() == Some(name)
                    || (one.project.is_none() && one.name.starts_with(&containers))
            })
            || volumes_of(app, name)
                .iter()
                .any(|volume| self.volumes.contains(volume) || self.known.volumes.contains(volume))
    }

    pub(crate) fn domain(&self, domain: &str) -> Result<()> {
        let is_taken = |one: &hold::Model| one.state != KEPT && one.domain == domain;
        if self.apps.iter().any(is_taken) {
            Err(taken_domain(domain))
        } else {
            Ok(())
        }
    }

    pub(crate) fn port(&self) -> Result<u16> {
        self.port_beyond(None)
    }

    pub(crate) fn port_beyond(&self, former: Option<u16>) -> Result<u16> {
        let containers = self.known.containers.iter().flat_map(|one| &one.ports);
        let mut taken: BTreeSet<u16> = containers.map(|port| port.server_port).collect();
        taken.extend(
            self.apps
                .iter()
                .filter_map(|one| u16::try_from(one.port).ok()),
        );
        PORTS
            .filter(|port| former.is_none_or(|former| *port > former))
            .find(|port| !taken.contains(port) && is_free(*port))
            .ok_or_else(|| KeelError::conflict(NO_PORT))
    }
}

pub(crate) fn taken_domain(domain: &str) -> KeelError {
    KeelError::conflict(DOMAIN_TAKEN)
        .field("domain")
        .param("domain", domain)
}

pub(crate) fn volumes_of(app: &App, name: &str) -> Vec<String> {
    let copied = app.copy.volumes.iter();
    let skipped = app.copy.skip.iter().map(|volume| &volume.name);
    copied
        .chain(skipped)
        .map(|volume| format!("{name}_{volume}"))
        .collect()
}

pub(crate) fn unmade(app: &App, name: &str, options: &Options) -> Option<String> {
    let is_made = |name: &String| {
        let mut own = options.volumes.iter();
        own.any(|own| own.name == *name && own.created.is_some())
    };
    let mut wanted = volumes_of(app, name).into_iter();
    wanted.find(|name| !is_made(name))
}

pub(crate) fn is_free(port: u16) -> bool {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

pub(crate) async fn may_listen<P>(call: &Call<P>, row: &app::Model, port: u16) -> Result<bool> {
    if is_free(port) {
        return Ok(true);
    }
    let known = known(call, &row.server_id).await?;
    let mut own = known.containers.iter().filter(|one| {
        one.is_own && one.is_running && one.project.as_deref() == Some(row.name.as_str())
    });
    Ok(own.any(|one| one.ports.iter().any(|held| held.server_port == port)))
}

async fn stacks<P>(call: &Call<P>, server: &str) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for page in 1.. {
        let answer = call
            .invoke(STACK_LIST, json!({ "page": page, "pageSize": PAGE }))
            .await?;
        let found: Stacks = serde_json::from_value(answer)
            .map_err(|error| KeelError::internal(ANSWER).source(error))?;
        let is_last = found.data.len() < PAGE;
        let here = found.data.into_iter().filter(|one| one.server_id == server);
        names.extend(here.map(|one| one.name));
        if is_last {
            break;
        }
    }
    Ok(names)
}

async fn apps(db: &Db, server: &str) -> Result<Vec<hold::Model>> {
    Ok(hold::Entity::find()
        .filter(hold::Column::ServerId.eq(server))
        .all(db)
        .await?)
}

#[cfg(test)]
mod tests {
    use keel_containers_core::api::{HostPort, Present};

    use super::*;
    use crate::entity::RUNNING;
    use crate::shipped::catalog;

    fn wordpress() -> App {
        let mut apps = catalog().apps.into_iter();
        apps.find(|app| app.id == "wordpress")
            .expect("the application")
    }

    fn container(name: &str, project: Option<&str>, port: u16) -> Present {
        Present {
            id: name.to_owned(),
            name: name.to_owned(),
            project: project.map(str::to_owned),
            service: None,
            engine_id: None,
            number: None,
            is_own: true,
            is_running: true,
            want: None,
            status: "running".to_owned(),
            health: None,
            exit_code: None,
            cpu: None,
            memory_used: None,
            ports: vec![HostPort {
                address: "127.0.0.1".to_owned(),
                server_port: port,
                container_port: "80/tcp".to_owned(),
            }],
            is_busy: false,
        }
    }

    fn taken(containers: Vec<Present>, apps: Vec<hold::Model>) -> Taken {
        Taken {
            known: Known {
                containers,
                volumes: BTreeSet::new(),
                networks: Vec::new(),
                busy: Vec::new(),
            },
            stacks: BTreeSet::new(),
            volumes: BTreeSet::new(),
            apps,
        }
    }

    fn app(name: &str, port: i32, state: &str) -> hold::Model {
        hold::Model {
            id: name.to_owned(),
            server_id: "s".to_owned(),
            name: name.to_owned(),
            stack_id: None,
            domain: "shop.example".to_owned(),
            port,
            state: state.to_owned(),
            task: None,
        }
    }

    #[test]
    fn a_name_is_taken_by_an_app_a_stack_a_container_and_a_volume_left_from_before() {
        let of = wordpress();
        let mut held = taken(Vec::new(), Vec::new());
        assert_eq!(held.name(&of, None).expect("a name"), "wordpress");
        held.stacks.insert("wordpress".to_owned());
        held.apps.push(app("wordpress-2", 20_000, RUNNING));
        held.known.volumes.insert("wordpress-3_db".to_owned());
        held.volumes.insert("wordpress-4_site".to_owned());
        held.known
            .containers
            .push(container("a", Some("wordpress-5"), 1));
        held.known
            .containers
            .push(container("wordpress-6-web", None, 2));
        assert_eq!(held.name(&of, None).expect("a name"), "wordpress-7");
        let key = |given: &str| {
            held.name(&of, Some(given))
                .err()
                .map(|e| e.key().to_owned())
        };
        assert_eq!(key("wordpress-4").as_deref(), Some(NAME_TAKEN));
        assert_eq!(key("Bad Name").as_deref(), Some(NAME_WRONG));
        assert_eq!(key("blog"), None);
    }

    #[test]
    fn a_domain_is_free_again_when_only_the_data_of_its_application_are_left() {
        let domain = |state: &str| {
            taken(Vec::new(), vec![app("a", 20_000, state)])
                .domain("shop.example")
                .is_ok()
        };
        assert!(!domain(RUNNING));
        assert!(domain(KEPT));
    }

    #[test]
    fn a_port_goes_past_the_ones_of_containers_of_applications_and_of_other_programs() {
        let first = taken(Vec::new(), Vec::new()).port().expect("a port");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, first));
        let second = taken(Vec::new(), Vec::new()).port().expect("a port");
        assert_ne!(first, second);
        let held = taken(vec![container("a", None, second)], Vec::new());
        let third = held.port().expect("a port");
        assert!(third > second);
        let held = taken(
            vec![container("a", None, second)],
            vec![app("a", i32::from(third), RUNNING)],
        );
        assert!(held.port().expect("a port") > third);
        assert!(held.port_beyond(Some(29_999)).is_err());
        drop(listener);
    }
}
