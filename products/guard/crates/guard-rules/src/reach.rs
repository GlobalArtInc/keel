use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};

use ipnet::IpNet;

use crate::rules::{Opening, PortRange, Protocol, Version, Who};

const WORK_LIMIT: usize = 50_000_000;

pub fn verdict(version: &Version, protocol: Protocol, port: u16, address: IpAddr) -> bool {
    let address = address.to_canonical();
    version.openings().iter().any(|opening| {
        opening.protocol == protocol
            && opening.ports.iter().any(|ports| ports.contains(port))
            && opening.who.admits(address)
    })
}

pub fn is_shut(version: &Version, protocol: Protocol, port: u16) -> bool {
    !version.openings().iter().any(|opening| {
        opening.protocol == protocol && opening.ports.iter().any(|ports| ports.contains(port))
    })
}

pub fn narrows(old: Option<&Version>, new: &Version) -> bool {
    let Some(old) = old else {
        return true;
    };
    let (before, after) = (old.openings(), new.openings());
    !new.uplinks().is_subset(old.uplinks())
        || !Reach::of(old.followed_ftp()).is_within(&Reach::of(new.followed_ftp()))
        || [Protocol::Tcp, Protocol::Udp]
            .into_iter()
            .any(|protocol| closes(&before, &after, protocol))
}

pub fn closes_datagrams(old: Option<&Version>, new: &Version, heard: &[PortRange]) -> bool {
    let before = old.map_or_else(
        || {
            vec![Opening {
                protocol: Protocol::Udp,
                ports: heard.to_vec(),
                who: Who::Everyone,
            }]
        },
        Version::openings,
    );
    old.is_some_and(|old| !new.uplinks().is_subset(old.uplinks()))
        || closes(&before, &new.openings(), Protocol::Udp)
}

fn closes(before: &[Opening<'_>], after: &[Opening<'_>], protocol: Protocol) -> bool {
    let edges: BTreeSet<u16> = before
        .iter()
        .chain(after)
        .filter(|opening| opening.protocol == protocol)
        .flat_map(|opening| &opening.ports)
        .flat_map(|ports| [Some(ports.from()), ports.to().checked_add(1)])
        .flatten()
        .collect();
    let work: usize = before.iter().chain(after).map(size_of_opening).sum();
    if edges.len().saturating_mul(work) > WORK_LIMIT {
        return true;
    }
    edges
        .into_iter()
        .any(|port| !Reach::at(before, protocol, port).is_within(&Reach::at(after, protocol, port)))
}

fn size_of_opening(opening: &Opening<'_>) -> usize {
    let addresses = match opening.who {
        Who::Everyone => 1,
        Who::Only(networks) => networks.len(),
    };
    opening.ports.len() + addresses
}

type Span = (u128, u128);

struct Reach {
    v4: Vec<Span>,
    v6: Vec<Span>,
}

impl Reach {
    fn of<'a>(sources: impl Iterator<Item = Who<'a>>) -> Self {
        let (mut v4, mut v6) = (Vec::new(), Vec::new());
        for who in sources {
            match who {
                Who::Everyone => {
                    v4.push((0, number(Ipv4Addr::BROADCAST.into())));
                    v6.push((0, u128::MAX));
                }
                Who::Only(networks) => {
                    for network in networks {
                        let family = match network {
                            IpNet::V4(_) => &mut v4,
                            IpNet::V6(_) => &mut v6,
                        };
                        family.push((number(network.network()), number(network.broadcast())));
                    }
                }
            }
        }
        Self {
            v4: joined(v4),
            v6: joined(v6),
        }
    }

    fn at(openings: &[Opening<'_>], protocol: Protocol, port: u16) -> Self {
        let here = openings.iter().filter(|opening| {
            opening.protocol == protocol && opening.ports.iter().any(|ports| ports.contains(port))
        });
        Self::of(here.map(|opening| opening.who))
    }

    fn is_within(&self, other: &Self) -> bool {
        let covered = |inner: &[Span], outer: &[Span]| {
            inner.iter().all(|(first, last)| {
                let place = outer.partition_point(|(_, end)| end < first);
                outer
                    .get(place)
                    .is_some_and(|(start, end)| start <= first && last <= end)
            })
        };
        covered(&self.v4, &other.v4) && covered(&self.v6, &other.v6)
    }
}

fn number(address: IpAddr) -> u128 {
    match address {
        IpAddr::V4(address) => u32::from(address).into(),
        IpAddr::V6(address) => address.into(),
    }
}

fn joined(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_unstable();
    let mut joined: Vec<Span> = Vec::with_capacity(spans.len());
    for (first, last) in spans {
        match joined.last_mut() {
            Some((_, end)) if first <= end.saturating_add(1) => *end = last.max(*end),
            _ => joined.push((first, last)),
        }
    }
    joined
}
