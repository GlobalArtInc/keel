use std::collections::BTreeSet;
use std::net::IpAddr;
use std::num::NonZeroU16;

use keel_guard_rules::reach::{closes_datagrams, is_shut, verdict};
use keel_guard_rules::rules::{Protocol, Version};
use keel_guard_rules::table::Entry;
use serde::{Deserialize, Serialize};

use crate::system::Facts;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Party {
    Panel,
    Ssh,
    Nodes,
}

impl Party {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Panel => "panel",
            Self::Ssh => "ssh",
            Self::Nodes => "nodes",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Loss {
    pub who: Party,
    pub address: Option<IpAddr>,
}

pub(crate) fn losses(
    old: Option<&Version>,
    version: &Version,
    facts: &Facts,
    entry: Option<Entry>,
) -> BTreeSet<Loss> {
    let is_tunnel_closed = closes_datagrams(old, version, &facts.heard_datagrams());
    let is_cut_off = |who: Party, address: IpAddr| {
        is_tunnel_closed
            && who != Party::Nodes
            && !facts.passes_unfiltered(address, version.uplinks())
            && facts.may_come_by_a_tunnel(address)
    };
    let is_lost = |address: IpAddr, port: u16| {
        !facts.passes_unfiltered(address, version.uplinks())
            && !verdict(version, Protocol::Tcp, port, address)
    };
    let inside = [(Party::Ssh, &facts.ssh.ports), (Party::Nodes, &facts.nodes)]
        .into_iter()
        .flat_map(|(who, ports)| {
            facts
                .connections
                .iter()
                .filter(move |one| ports.iter().any(|port| port.get() == one.port))
                .map(move |one| (who, one.peer.ip().to_canonical(), one.port))
        });
    let mut lost: BTreeSet<Loss> = entry
        .map(|entry| (Party::Panel, entry.address, entry.port.get()))
        .into_iter()
        .chain(inside)
        .filter(|(who, address, port)| is_lost(*address, *port) || is_cut_off(*who, *address))
        .map(|(who, address, _)| Loss {
            who,
            address: Some(address),
        })
        .collect();
    let panel = match entry {
        Some(_) => &BTreeSet::new(),
        None => &facts.panel,
    };
    for (who, ports) in [(Party::Panel, panel), (Party::Ssh, &facts.ssh.ports)] {
        if is_closed_to_all(version, facts, ports) {
            lost.insert(Loss { who, address: None });
        }
    }
    lost
}

fn is_closed_to_all(version: &Version, facts: &Facts, ports: &BTreeSet<NonZeroU16>) -> bool {
    let heard: Vec<_> = facts
        .listeners
        .iter()
        .filter(|one| one.protocol == Protocol::Tcp && ports.contains(&one.port))
        .collect();
    let open: BTreeSet<NonZeroU16> = if heard.is_empty() {
        ports.clone()
    } else {
        let outside = heard.iter().filter(|one| !one.address.is_loopback());
        outside.map(|one| one.port).collect()
    };
    !open.is_empty()
        && open
            .iter()
            .all(|port| is_shut(version, Protocol::Tcp, port.get()))
}
