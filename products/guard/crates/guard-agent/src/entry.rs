use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU16;

use keel_guard_rules::loaded::Opened;
use keel_guard_rules::rules::Server;
use keel_guard_rules::table::Entry;
use serde::{Deserialize, Serialize};

use crate::system::Facts;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arrival {
    pub peer: SocketAddr,
    #[serde(default)]
    pub forwarded: Option<Forwarded>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Forwarded {
    pub address: IpAddr,
    pub port: NonZeroU16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    Direct { entry: Entry, from: u16 },
    Proxied(Entry),
    Tunnel,
}

impl Way {
    pub(crate) fn of(arrival: Arrival, facts: &Facts) -> Option<Self> {
        let address = arrival.peer.ip().to_canonical();
        let is_ssh = |port: NonZeroU16| facts.ssh.ports.contains(&port);
        if !facts.is_own(address) {
            let peer = SocketAddr::new(address, arrival.peer.port());
            let connection = facts.connections.iter().find(|connection| {
                connection.peer == peer
                    && facts.panel.iter().any(|port| port.get() == connection.port)
            })?;
            let port = NonZeroU16::new(connection.port).filter(|port| !is_ssh(*port))?;
            return Some(Self::Direct {
                entry: Entry { address, port },
                from: peer.port(),
            });
        }
        let Some(Forwarded { address, port }) = arrival.forwarded else {
            return Some(Self::Tunnel);
        };
        let address = address.to_canonical();
        if facts.is_own(address) {
            return Some(Self::Tunnel);
        }
        (facts.is_open_outside(port.get()) && !is_ssh(port))
            .then_some(Self::Proxied(Entry { address, port }))
    }

    pub(crate) fn entry(self) -> Option<Entry> {
        match self {
            Self::Direct { entry, .. } | Self::Proxied(entry) => Some(entry),
            Self::Tunnel => None,
        }
    }

    pub(crate) fn is_proven_by(self, opened: &[Opened]) -> bool {
        let is_through = |entry: Entry, one: &Opened| {
            one.address.to_canonical() == entry.address && one.to == entry.port.get()
        };
        match self {
            Self::Direct { entry, from } => opened
                .iter()
                .any(|one| is_through(entry, one) && one.from == from),
            Self::Proxied(entry) => opened.iter().any(|one| is_through(entry, one)),
            Self::Tunnel => false,
        }
    }
}

pub(crate) fn is_ssh_proven(
    peer: SocketAddr,
    port: u16,
    server: &Server,
    opened: &[Opened],
) -> bool {
    server.ssh.iter().any(|ssh| ssh.get() == port)
        && opened.contains(&Opened {
            address: peer.ip().to_canonical(),
            from: peer.port(),
            to: port,
        })
}
