use std::collections::BTreeMap;

use keel_guard_agent::Listener;
use keel_guard_rules::rules::{PortRange, Protocol, What};

use crate::ops::Seen;

pub(super) type Ports = Vec<(Protocol, PortRange)>;

pub(super) fn ports_of(seen: &Seen, what: &What) -> Ports {
    let mut ports: Ports = match what {
        What::Ports { protocol, ports } => with(*protocol, ports).collect(),
        What::Service(service) => {
            let own = seen.services.iter().filter(|one| one.service == *service);
            own.flat_map(|one| with(one.protocol, &one.ports)).collect()
        }
    };
    ports.sort_unstable();
    ports
}

fn with(protocol: Protocol, ports: &[PortRange]) -> impl Iterator<Item = (Protocol, PortRange)> {
    ports.iter().map(move |range| (protocol, *range))
}

pub(super) fn port_of(listener: &Listener) -> Option<(Protocol, PortRange)> {
    let port = listener.port.get();
    let range = PortRange::new(port, port).ok()?;
    Some((listener.protocol, range))
}

pub(super) fn published(seen: &Seen) -> Ports {
    let outside = seen.listeners.iter().filter(|one| is_published(one));
    let mut ports: Ports = outside.filter_map(port_of).collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

pub(super) fn is_published(listener: &Listener) -> bool {
    listener.is_container && !listener.address.is_loopback()
}

pub(super) fn holds(ports: &[(Protocol, PortRange)], listener: &Listener) -> bool {
    ports.iter().any(|(protocol, range)| {
        *protocol == listener.protocol && range.contains(listener.port.get())
    })
}

pub(super) fn meets(one: &[(Protocol, PortRange)], other: &[(Protocol, PortRange)]) -> bool {
    let (mut one, mut other) = (one.iter().peekable(), other.iter().peekable());
    while let (Some((left, a)), Some((right, b))) = (one.peek(), other.peek()) {
        if (left, a.to()) < (right, b.from()) {
            one.next();
        } else if (right, b.to()) < (left, a.from()) {
            other.next();
        } else {
            return true;
        }
    }
    false
}

pub(super) fn is_within(
    ports: &[(Protocol, PortRange)],
    singles: &[(Protocol, PortRange)],
) -> bool {
    let has = |protocol, port| {
        PortRange::new(port, port)
            .is_ok_and(|range| singles.binary_search(&(protocol, range)).is_ok())
    };
    let mut every = ports.iter();
    !ports.is_empty()
        && every
            .all(|(protocol, range)| (range.from()..=range.to()).all(|port| has(*protocol, port)))
}

pub(super) fn text_of(ports: &[(Protocol, PortRange)], names_protocol: bool) -> String {
    let texts: BTreeMap<(u16, u16, Option<Protocol>), String> = ports
        .iter()
        .map(|(protocol, range)| {
            let (from, to) = (range.from(), range.to());
            let mut text = from.to_string();
            if from != to {
                text.push_str(&format!("-{to}"));
            }
            let told = Some(*protocol).filter(|one| names_protocol && *one == Protocol::Udp);
            if told.is_some() {
                text.push_str("/udp");
            }
            ((from, to, told), text)
        })
        .collect();
    Vec::from_iter(texts.into_values()).join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ports(ranges: &[(Protocol, u16, u16)]) -> Ports {
        let ranges = ranges.iter();
        let mut ports: Ports = ranges
            .map(|(protocol, from, to)| (*protocol, PortRange::new(*from, *to).unwrap()))
            .collect();
        ports.sort_unstable();
        ports
    }

    #[test]
    fn ports_meet_only_inside_one_protocol_and_at_the_very_edge() {
        use Protocol::{Tcp, Udp};

        let wide = ports(&[(Tcp, 1, 9000), (Tcp, 20, 30), (Udp, 53, 53)]);
        for (other, expected) in [
            (vec![(Tcp, 9000, 9000)], true),
            (vec![(Tcp, 9001, 9002)], false),
            (vec![(Udp, 20, 30)], false),
            (vec![(Tcp, 9001, u16::MAX), (Udp, 50, 60)], true),
            (vec![], false),
        ] {
            let other = ports(&other);
            assert_eq!(meets(&wide, &other), expected, "{other:?}");
            assert_eq!(meets(&other, &wide), expected, "{other:?}");
        }
        let singles = ports(&[(Tcp, 80, 80), (Tcp, 81, 81)]);
        assert!(is_within(&ports(&[(Tcp, 80, 81)]), &singles));
        assert!(!is_within(&ports(&[(Tcp, 80, 82)]), &singles));
        assert!(!is_within(&ports(&[(Udp, 80, 80)]), &singles));
        assert!(!is_within(&[], &singles));
    }
}
