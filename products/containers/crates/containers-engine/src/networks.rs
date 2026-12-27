use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::containers::{CONTAINER, Created};
use crate::decode::{or_default, tidied};
use crate::engine::{Engine, Inspect, Kind};
use crate::error::Error;
use crate::http::{ANSWER_LIMIT, Request};
use crate::path::{Path, printable};
use crate::wire::Timeouts;

const NETWORK: &str = "the number or the name of the network";
const BRIDGE_NAME: &str = "com.docker.network.bridge.name";
const LONGEST_INTERFACE: usize = 15;

pub struct Networks<'a> {
    engine: &'a Engine,
    within: Timeouts,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Network {
    pub id: String,
    pub name: String,
    pub driver: String,
    #[serde(skip)]
    pub interface: Option<String>,
    #[serde(skip)]
    pub without_names: bool,
    #[serde(default, deserialize_with = "or_default")]
    pub created: String,
    #[serde(default, deserialize_with = "or_default")]
    pub scope: String,
    #[serde(default, deserialize_with = "or_default")]
    pub internal: bool,
    #[serde(default, deserialize_with = "or_default")]
    pub labels: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "or_default")]
    pub options: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "or_default")]
    pub containers: BTreeMap<String, NetworkMember>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct NetworkMember {
    #[serde(rename = "Name", default, deserialize_with = "or_default")]
    pub name: String,
    #[serde(rename = "IPv4Address", default, deserialize_with = "or_default")]
    pub ipv4_address: String,
}

#[derive(Deserialize)]
struct PodmanNetwork {
    id: String,
    name: String,
    driver: String,
    network_interface: Option<String>,
    dns_enabled: Option<bool>,
    #[serde(default, deserialize_with = "or_default")]
    created: String,
    #[serde(default, deserialize_with = "or_default")]
    internal: bool,
    #[serde(default, deserialize_with = "or_default")]
    labels: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "or_default")]
    options: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "or_default")]
    containers: BTreeMap<String, PodmanMember>,
}

#[derive(Deserialize)]
struct PodmanMember {
    #[serde(default, deserialize_with = "or_default")]
    name: String,
    #[serde(default, deserialize_with = "or_default")]
    interfaces: BTreeMap<String, PodmanInterface>,
}

#[derive(Deserialize)]
struct PodmanInterface {
    #[serde(default, deserialize_with = "or_default")]
    subnets: Vec<PodmanAddress>,
}

#[derive(Deserialize)]
struct PodmanAddress {
    ipnet: String,
}

impl From<PodmanNetwork> for Network {
    fn from(said: PodmanNetwork) -> Self {
        Self {
            id: said.id,
            name: said.name,
            driver: said.driver,
            interface: said.network_interface.filter(|name| is_interface(name)),
            without_names: said.dns_enabled == Some(false),
            created: said.created,
            scope: String::new(),
            internal: said.internal,
            labels: said.labels,
            options: said.options,
            containers: said
                .containers
                .into_iter()
                .map(|(id, member)| (id, member.into()))
                .collect(),
        }
    }
}

impl From<PodmanMember> for NetworkMember {
    fn from(said: PodmanMember) -> Self {
        Self {
            name: said.name,
            ipv4_address: said
                .interfaces
                .into_values()
                .flat_map(|interface| interface.subnets)
                .map(|address| address.ipnet)
                .find(|address| is_ipv4(address))
                .unwrap_or_default(),
        }
    }
}

impl<'a> Networks<'a> {
    pub(crate) fn new(engine: &'a Engine, within: Timeouts) -> Self {
        Self { engine, within }
    }

    pub fn list(&self) -> Result<Vec<Network>, Error> {
        match self.engine.kind() {
            Kind::Docker => {
                let mut listed: Vec<Network> = self.engine.read(self.path(), self.within)?;
                listed.iter_mut().for_each(name_the_bridge);
                Ok(listed)
            }
            Kind::Podman => {
                let path = Path::libpod().fixed("networks").fixed("json");
                let listed: Vec<PodmanNetwork> = self.engine.read(path, self.within)?;
                Ok(listed.into_iter().map(Network::from).collect())
            }
        }
    }

    pub fn inspect(&self, id: &str) -> Result<Inspect<Network>, Error> {
        match self.engine.kind() {
            Kind::Docker => {
                let mut inspect: Inspect<Network> =
                    self.engine.inspect(self.of(id)?, self.within)?;
                name_the_bridge(&mut inspect.typed);
                Ok(inspect)
            }
            Kind::Podman => {
                let path = Path::libpod().fixed("networks").name(NETWORK, id)?;
                let said: Inspect<PodmanNetwork> =
                    self.engine.inspect(path.fixed("json"), self.within)?;
                Ok(Inspect {
                    typed: said.typed.into(),
                    raw: said.raw,
                })
            }
        }
    }

    pub fn create(&self, body: &Value) -> Result<Created, Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Said {
            id: String,
            #[serde(default, deserialize_with = "tidied")]
            warning: String,
        }
        let request = Request::post(self.path().fixed("create")).with(body);
        let answer = self.engine.ask(&request, self.within)?;
        let said: Said = answer.body.json(ANSWER_LIMIT)?;
        Ok(Created {
            id: said.id,
            warnings: Some(said.warning)
                .filter(|warning| !warning.is_empty())
                .into_iter()
                .collect(),
        })
    }

    pub fn remove(&self, id: &str) -> Result<(), Error> {
        self.engine
            .ask(&Request::delete(self.of(id)?), self.within)
            .map(drop)
    }

    pub fn connect(&self, id: &str, container: &str, aliases: &[&str]) -> Result<(), Error> {
        printable(CONTAINER, container)?;
        self.post(
            self.of(id)?.fixed("connect"),
            &json!({ "Container": container, "EndpointConfig": { "Aliases": aliases } }),
        )
    }

    pub fn disconnect(&self, id: &str, container: &str) -> Result<(), Error> {
        printable(CONTAINER, container)?;
        self.post(
            self.of(id)?.fixed("disconnect"),
            &json!({ "Container": container, "Force": false }),
        )
    }

    fn post(&self, path: Path, body: &Value) -> Result<(), Error> {
        self.engine
            .ask(&Request::post(path).with(body), self.within)
            .map(drop)
    }

    fn path(&self) -> Path {
        self.engine.path().fixed("networks")
    }

    fn of(&self, id: &str) -> Result<Path, Error> {
        self.path().name(NETWORK, id)
    }
}

fn name_the_bridge(network: &mut Network) {
    network.interface = network
        .options
        .get(BRIDGE_NAME)
        .filter(|name| is_interface(name))
        .cloned();
}

fn is_interface(name: &str) -> bool {
    (1..=LONGEST_INTERFACE).contains(&name.len())
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'/' | b':'))
}

fn is_ipv4(address: &str) -> bool {
    address
        .split('/')
        .next()
        .is_some_and(|address| address.parse::<Ipv4Addr>().is_ok())
}
