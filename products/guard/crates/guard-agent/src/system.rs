use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU16;

use ipnet::IpNet;
use keel_guard_rules::foreign::Signs;
use keel_guard_rules::loaded::Table;
use keel_guard_rules::rules::{Ftp, Protocol, Published, Server};
use serde::Serialize;

const PROVEN: (&str, &str) = ("debian", "13");

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Release {
    pub id: String,
    pub version: String,
    pub name: String,
}

impl Release {
    pub fn is_proven(&self) -> bool {
        (self.id.as_str(), self.version.as_str()) == PROVEN
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Listener {
    pub protocol: Protocol,
    pub address: IpAddr,
    pub port: NonZeroU16,
    pub program: Option<String>,
    pub unit: Option<String>,
    pub is_container: bool,
    pub is_own_request: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection {
    pub port: u16,
    pub peer: SocketAddr,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ssh {
    pub is_installed: bool,
    pub is_running: bool,
    pub ports: BTreeSet<NonZeroU16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub network: IpNet,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bridges {
    pub inner: BTreeSet<String>,
    pub uplinks: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub listeners: Vec<Listener>,
    pub connections: Vec<Connection>,
    pub ssh: Ssh,
    pub panel: BTreeSet<NonZeroU16>,
    pub nodes: BTreeSet<NonZeroU16>,
    pub interfaces: Vec<Interface>,
    pub bridges: Bridges,
    pub ftp: Ftp,
    pub is_ftp_encrypted: bool,
}

impl Facts {
    pub(crate) fn server(&self) -> Server {
        let published = self
            .listeners
            .iter()
            .filter(|listener| listener.is_container && !listener.address.is_loopback())
            .map(|listener| Published {
                protocol: listener.protocol,
                port: listener.port,
            });
        Server {
            ssh: self.ssh.ports.clone(),
            panel: self.panel.clone(),
            nodes: self.nodes.clone(),
            ftp: self.ftp,
            published: published.collect(),
        }
    }

    pub(crate) fn is_own(&self, address: IpAddr) -> bool {
        address.is_loopback()
            || self
                .interfaces
                .iter()
                .any(|interface| interface.network.addr() == address)
    }

    pub(crate) fn is_open_outside(&self, port: u16) -> bool {
        self.listeners.iter().any(|listener| {
            listener.protocol == Protocol::Tcp
                && listener.port.get() == port
                && !listener.address.is_loopback()
        })
    }

    pub(crate) fn passes_unfiltered(&self, address: IpAddr, uplinks: &BTreeSet<String>) -> bool {
        let mut near = self
            .interfaces
            .iter()
            .filter(|interface| interface.network.contains(&address))
            .peekable();
        self.is_own(address)
            || near.peek().is_some()
                && near.all(|interface| {
                    self.bridges.inner.contains(&interface.name)
                        && !uplinks.contains(&interface.name)
                })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seat {
    Ssh { peer: SocketAddr, port: u16 },
    Console { terminal: String },
}

pub trait System {
    fn release(&self) -> Result<Release, String>;

    fn boot(&self) -> Result<String, String>;

    fn table(&self) -> Result<Table, String>;

    fn ruleset(&self) -> Result<String, String>;

    fn check(&self, text: &str) -> Result<(), String>;

    fn load(&self, text: &str) -> Result<(), String>;

    fn signs(&self) -> Result<Signs, String>;

    fn facts(&self) -> Result<Facts, String>;

    fn seat(&self, pid: u32) -> Result<Seat, String>;
}
