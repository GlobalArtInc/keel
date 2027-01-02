use std::collections::BTreeSet;
use std::net::IpAddr;
use std::num::NonZeroU16;

use keel_guard_rules::foreign::Conflict;
use keel_guard_rules::rules::{PortRange, Protocol, Rules, Service};
use keel_guard_rules::table::VersionId;
use serde::{Deserialize, Serialize};

use crate::entry::{Arrival, Way};
use crate::guard::{Guard, Running};
use crate::refused::Refused;
use crate::store::{Store, Why};
use crate::system::{Facts, Listener, Release, System};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "way", rename_all = "snake_case")]
pub enum WayIn {
    Direct { address: IpAddr, port: NonZeroU16 },
    Proxied { address: IpAddr, port: NonZeroU16 },
    Tunnel,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServicePorts {
    pub service: Service,
    pub protocol: Protocol,
    pub ports: Vec<PortRange>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrialLook {
    pub id: VersionId,
    pub left: u32,
    pub rules: Option<Rules>,
    pub entered: bool,
    pub ssh_seen: BTreeSet<IpAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolledBack {
    pub id: VersionId,
    pub why: Why,
    pub rules: Option<Rules>,
}

#[derive(Debug)]
pub struct Look {
    pub release: Option<Release>,
    pub is_proven: bool,
    pub is_on: bool,
    pub is_loaded: bool,
    pub current: Option<VersionId>,
    pub rules: Option<Rules>,
    pub trial: Option<TrialLook>,
    pub rolled_back: Option<RolledBack>,
    pub way: WayIn,
    pub conflicts: BTreeSet<Conflict>,
    pub listeners: Vec<Listener>,
    pub services: Vec<ServicePorts>,
    pub ssh: BTreeSet<NonZeroU16>,
    pub is_ssh_installed: bool,
    pub panel: BTreeSet<NonZeroU16>,
    pub nodes: BTreeSet<NonZeroU16>,
    pub is_ftp_silent: bool,
    pub problems: Vec<Refused>,
}

impl<S: System> Guard<S> {
    pub fn look(&self, arrival: Option<Arrival>) -> Result<Look, Refused> {
        let mut problems = Vec::new();
        let release = match self.system.release() {
            Ok(release) => Some(release),
            Err(reason) => {
                problems.push(Refused::System(reason));
                None
            }
        };
        let facts = self.facts()?;
        let way = arrival.and_then(|arrival| Way::of(arrival, &facts));
        let mut look = Look {
            is_proven: release.as_ref().is_some_and(Release::is_proven),
            release,
            is_on: false,
            is_loaded: true,
            current: None,
            rules: None,
            trial: None,
            rolled_back: None,
            way: way_in(way),
            conflicts: self.conflicts()?,
            listeners: Vec::new(),
            services: services(&facts),
            ssh: facts.ssh.ports.clone(),
            is_ssh_installed: facts.ssh.is_installed,
            panel: facts.panel.clone(),
            nodes: facts.nodes.clone(),
            is_ftp_silent: facts.is_ftp_encrypted && facts.ftp.helper,
            problems,
        };
        match self.find()? {
            Some(store) => self.look_at(&store, way, &facts, &mut look)?,
            None => match self.no_files() {
                Err(problem @ Refused::Broken(_)) => look.problems.push(problem),
                checked => checked?,
            },
        }
        look.listeners = facts.listeners;
        Ok(look)
    }

    fn look_at(
        &self,
        store: &Store,
        way: Option<Way>,
        facts: &Facts,
        look: &mut Look,
    ) -> Result<(), Refused> {
        let stand = self.stand(store)?;
        let mut rules_of = |id: &VersionId| match store.version(id) {
            Ok(version) => Some(version.rules().clone()),
            Err(error) => {
                look.problems.push(error.into());
                None
            }
        };
        look.is_on = stand.current.is_some();
        look.is_loaded = stand.is_loaded || stand.trial.is_some() || stand.dead.is_some();
        look.rules = stand.current.as_ref().and_then(&mut rules_of);
        look.current = stand.current;
        look.trial = stand.trial.map(
            |Running {
                 id, left, opened, ..
             }| TrialLook {
                rules: rules_of(&id),
                id,
                left,
                entered: way.is_some_and(|way| way.is_proven_by(&opened)),
                ssh_seen: opened
                    .iter()
                    .filter(|one| facts.ssh.ports.iter().any(|port| port.get() == one.to))
                    .map(|one| one.address.to_canonical())
                    .collect(),
            },
        );
        let told = stand.rolled_back.filter(|(why, _)| *why != Why::Reverted);
        look.rolled_back = told.map(|(why, id)| RolledBack {
            rules: rules_of(&id),
            id,
            why,
        });
        Ok(())
    }
}

fn services(facts: &Facts) -> Vec<ServicePorts> {
    let server = facts.server();
    let ports_of = |service| {
        let ports = server.ports(service).into_iter();
        ports.map(move |(protocol, ports)| ServicePorts {
            service,
            protocol,
            ports,
        })
    };
    Service::EVERY.into_iter().flat_map(ports_of).collect()
}

pub(crate) fn way_in(way: Option<Way>) -> WayIn {
    match way {
        Some(Way::Direct { entry, .. }) => WayIn::Direct {
            address: entry.address,
            port: entry.port,
        },
        Some(Way::Proxied(entry)) => WayIn::Proxied {
            address: entry.address,
            port: entry.port,
        },
        Some(Way::Tunnel) => WayIn::Tunnel,
        None => WayIn::Unknown,
    }
}
