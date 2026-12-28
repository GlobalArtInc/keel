use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::net::IpAddr;

use keel::prelude::*;
use keel_containers_rules::names::{AdoptedName, ContainerId, ImageRef, Name, NetworkId};
use keel_containers_rules::ports::{Port, Protocol};
use keel_containers_rules::spec::{Spec, Variable};
use keel_containers_servers::api::{Server, Unfit};

use crate::page::holds_ports;

pub use keel_registry::{Fault, Host, Login, Refused};

pub use crate::beside::ports_beside;
pub use crate::known::{known, stacks_underway};
pub use crate::offers::takes_actions;
pub use crate::operation::Accepted;
pub use crate::operation::stack::start_stack;
pub use crate::ports::{may_listen, server_addresses};
pub use crate::subject::{subject, subject_named, subjects_in, subjects_named};
pub use crate::text::notes;
pub use crate::words::Reason;

#[derive(Clone, Debug)]
pub struct RegistryLogin {
    pub login: Login,
    pub login_host: Option<Host>,
}

#[async_trait]
pub trait Projects: Send + Sync {
    async fn containers(
        &self,
        db: &Db,
        servers: &[String],
    ) -> Result<HashMap<(String, String), u64>>;
}

#[async_trait]
pub trait Registries: Send + Sync {
    async fn login_for(&self, db: &Db, host: &str) -> Result<Option<RegistryLogin>>;
}

#[async_trait]
pub trait Publications: Send + Sync {
    async fn free(&self, db: &Db, server: &str, container: &str) -> Result<()>;

    async fn domains(
        &self,
        db: &Db,
        principal: &Principal,
        server: &str,
        container: &str,
    ) -> Result<Vec<String>>;

    async fn may_take(
        &self,
        tx: &Db,
        server: &Server,
        container: &str,
        port: &HostPort,
        field: &str,
    ) -> Result<()>;

    async fn may_change(
        &self,
        db: &Db,
        server: &str,
        container: &str,
        ports: &[HostPort],
    ) -> Result<Vec<Moved>>;

    fn may_list(&self, principal: &Principal) -> Result<bool>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    pub container: String,
    pub domain: String,
    pub from: u16,
    pub to: u16,
    pub from_address: Option<String>,
    pub to_address: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPort {
    pub address: String,
    pub server_port: u16,
    pub container_port: String,
}

impl HostPort {
    pub fn at(site: IpAddr, port: &Port) -> Self {
        let address = port.address.unwrap_or(site);
        Self {
            address: address.to_string(),
            server_port: port.server_port.get(),
            container_port: format!("{}/{}", port.container_port, port.protocol.as_str()),
        }
    }

    pub fn website_on(&self, server: &Server) -> Result<IpAddr, Unfit> {
        server.website_at(self.tcp_address())
    }

    pub fn is_tcp(&self) -> bool {
        self.container_port
            .split_once('/')
            .is_some_and(|(_, protocol)| protocol == Protocol::Tcp.as_str())
    }

    pub fn tcp_address(&self) -> Option<IpAddr> {
        let address = self.address.parse::<IpAddr>().ok()?;
        self.is_tcp().then_some(address)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subject {
    pub id: String,
    pub server: String,
    pub name: String,
    pub is_own: bool,
    pub is_changed: bool,
    pub is_leaving: bool,
    pub is_busy: bool,
    pub is_running: bool,
    pub ports: Vec<HostPort>,
}

#[async_trait]
pub trait RegistryProbe: Send + Sync {
    async fn check(
        &self,
        host: &Host,
        login_host: Option<&Host>,
        login: Option<&Login>,
    ) -> Result<(), Fault>;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
pub enum StackStep {
    Pull {
        reference: ImageRef,
    },
    Volume {
        name: Name,
    },
    Network {
        name: Name,
    },
    Folder {
        folder: Name,
        uid: u16,
        gid: u16,
    },
    Create {
        service: AdoptedName,
        spec: Spec,
    },
    Recreate {
        service: AdoptedName,
        id: ContainerId,
        spec: Spec,
    },
    Start {
        service: String,
        name: String,
        id: ContainerId,
    },
    Stop {
        service: String,
        name: String,
        id: ContainerId,
        grace: Option<u32>,
    },
    Restart {
        service: String,
        name: String,
        id: ContainerId,
        grace: Option<u32>,
    },
    Remove {
        service: String,
        name: String,
        container: Gone,
    },
    RemoveNetwork {
        name: String,
        id: NetworkId,
    },
    Wait {
        service: String,
        name: String,
        id: Option<ContainerId>,
        until: Until,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
pub enum Gone {
    Id(ContainerId),
    Number(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
pub enum Until {
    Up,
    Healthy,
    Completed,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub struct StackFile {
    pub content: String,
    pub secret: bool,
}

impl fmt::Debug for StackFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StackFile")
            .field("secret", &self.secret)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub struct StackValues {
    pub variables: BTreeMap<String, Vec<Variable>>,
    pub files: BTreeMap<String, StackFile>,
}

impl fmt::Debug for StackValues {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let variables: BTreeMap<&str, Vec<&str>> = self
            .variables
            .iter()
            .map(|(service, variables)| {
                let names = variables.iter().map(|one| one.name.as_str());
                (service.as_str(), names.collect())
            })
            .collect();
        formatter
            .debug_struct("StackValues")
            .field("variables", &variables)
            .field("files", &self.files.keys())
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct StackOrder {
    pub server: Server,
    pub stack: String,
    pub name: String,
    pub function: &'static str,
    pub steps: Vec<StackStep>,
    pub values: StackValues,
    pub containers: Vec<String>,
    pub new_containers: Vec<String>,
    pub volumes: Vec<String>,
    pub networks: Vec<String>,
    pub awaits: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackOutcome {
    Done,
    Failed,
    Cancelled,
    Lost,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StackEnd {
    pub stack: String,
    pub function: String,
    pub outcome: StackOutcome,
    pub reason: Option<Reason>,
    pub made: BTreeMap<String, String>,
    pub removed: Vec<String>,
    pub touched: bool,
}

#[async_trait]
pub trait StackLedger: Send + Sync {
    async fn closed(&self, tx: &Db, end: &StackEnd) -> Result<()>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct Present {
    pub id: String,
    pub name: String,
    pub project: Option<String>,
    pub service: Option<String>,
    pub engine_id: Option<String>,
    pub number: Option<i64>,
    pub is_own: bool,
    pub is_running: bool,
    pub want: Option<String>,
    pub status: String,
    pub health: Option<String>,
    pub exit_code: Option<i32>,
    pub cpu: Option<f32>,
    pub memory_used: Option<i64>,
    pub ports: Vec<HostPort>,
    pub is_busy: bool,
}

impl Present {
    pub fn holds_its_ports(&self) -> bool {
        holds_ports(self.is_running, &self.status)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    pub containers: Vec<Present>,
    pub volumes: BTreeSet<String>,
    pub networks: Vec<(String, String, bool)>,
    pub busy: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Underway {
    pub task: String,
    pub function: String,
}
