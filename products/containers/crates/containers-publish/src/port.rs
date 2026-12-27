use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

use keel::prelude::*;
use keel::sdk::system::Caller;
use keel::types::ErrorCode;
use keel_containers_core::api::{HostPort, Subject};

use crate::api::{Asking, Deed, Websites};

const TCP: &str = "tcp";
const TARGETS_AT_ONCE: usize = 100;

pub(crate) fn inside(text: &str) -> Option<u16> {
    let (number, protocol) = text.split_once('/')?;
    let port: u16 = number.parse().ok()?;
    (protocol == TCP && port > 0 && number == port.to_string()).then_some(port)
}

pub(crate) fn shown(port: u16) -> String {
    format!("{port}/{TCP}")
}

pub(crate) fn number(stored: i32) -> u16 {
    u16::try_from(stored).unwrap_or_default()
}

pub(crate) fn tcp(ports: &[HostPort]) -> BTreeMap<u16, Option<String>> {
    let mut found: BTreeMap<u16, Option<u16>> = BTreeMap::new();
    for port in ports {
        if let Some(inside) = inside(&port.container_port) {
            let lowest = found.entry(inside).or_default();
            let own = port.is_for_websites().then_some(port.server_port);
            *lowest = lowest.iter().copied().chain(own).min();
        }
    }
    let found = found.into_iter();
    found
        .map(|(inside, lowest)| (inside, lowest.map(target)))
        .collect()
}

pub(crate) fn leads(ports: &[HostPort], port: u16, target: &str) -> bool {
    ports
        .iter()
        .any(|one| inside(&one.container_port) == Some(port) && holds_at(one, target))
}

pub(crate) fn holds(ports: &[HostPort], target: &str) -> bool {
    ports.iter().any(|one| holds_at(one, target))
}

fn holds_at(port: &HostPort, held: &str) -> bool {
    port.is_for_websites() && target(port.server_port) == held
}

pub(crate) fn address(subject: &Subject, port: u16) -> Option<String> {
    let found = subject
        .ports
        .iter()
        .filter(|one| inside(&one.container_port) == Some(port))
        .min_by_key(|one| one.address != Ipv4Addr::LOCALHOST.to_string())?;
    let address = if found.address.is_empty() {
        Ipv4Addr::UNSPECIFIED.to_string()
    } else {
        found.address.clone()
    };
    Some(if address.contains(':') {
        format!("[{address}]:{}", found.server_port)
    } else {
        format!("{address}:{}", found.server_port)
    })
}

pub(crate) fn target(server_port: u16) -> String {
    format!("http://{}:{server_port}", Ipv4Addr::LOCALHOST)
}

pub(crate) fn on_server(target: &str) -> Result<u16> {
    let port = target.rsplit(':').next().unwrap_or_default();
    port.parse::<u16>()
        .map_err(|error| KeelError::new(ErrorCode::Internal).source(error))
}

pub(crate) async fn open(
    websites: &dyn Websites,
    asking: &dyn Asking,
    caller: &dyn Caller,
    is_local: bool,
    subject: &Subject,
) -> Result<BTreeSet<u16>> {
    if websites.may(asking, Deed::Publish) {
        fit(websites, caller, is_local, subject).await
    } else {
        Ok(BTreeSet::new())
    }
}

pub(crate) async fn fit(
    websites: &dyn Websites,
    caller: &dyn Caller,
    is_local: bool,
    subject: &Subject,
) -> Result<BTreeSet<u16>> {
    if !is_local || !subject.is_own {
        return Ok(BTreeSet::new());
    }
    let targets: Vec<(u16, String)> = tcp(&subject.ports)
        .into_iter()
        .filter_map(|(port, target)| Some((port, target?)))
        .collect();
    let mut fit = BTreeSet::new();
    for some in targets.chunks(TARGETS_AT_ONCE) {
        let asked = some.iter().map(|(_, target)| target.clone()).collect();
        let admitted = websites.admitted(caller, asked).await?;
        fit.extend(
            some.iter()
                .filter(|(_, target)| admitted.contains(target))
                .map(|(port, _)| *port),
        );
    }
    Ok(fit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(address: &str, server_port: u16, container_port: &str) -> HostPort {
        HostPort {
            address: address.to_owned(),
            server_port,
            container_port: container_port.to_owned(),
        }
    }

    #[test]
    fn only_a_tcp_port_is_shown_and_only_the_loopback_address_takes_a_website() {
        let subject = Subject {
            id: "c".to_owned(),
            server: "s".to_owned(),
            name: "web".to_owned(),
            is_own: true,
            is_changed: false,
            is_leaving: false,
            is_busy: false,
            is_running: true,
            ports: vec![
                at("", 8080, "80/tcp"),
                at("127.0.0.1", 8081, "80/tcp"),
                at("192.0.2.1", 9000, "9000/tcp"),
                at("::1", 9001, "9001/tcp"),
                at("127.0.0.1", 5353, "53/udp"),
            ],
        };
        assert_eq!(
            tcp(&subject.ports),
            BTreeMap::from([
                (80, Some("http://127.0.0.1:8081".to_owned())),
                (9000, None),
                (9001, None),
            ])
        );
        for (inside, on_server) in [
            (80, Some("127.0.0.1:8081")),
            (9000, Some("192.0.2.1:9000")),
            (9001, Some("[::1]:9001")),
            (53, None),
        ] {
            assert_eq!(address(&subject, inside).as_deref(), on_server, "{inside}");
        }
    }

    #[test]
    fn the_lowest_port_takes_the_website_in_any_order_and_a_udp_one_holds_nothing() {
        let ports = [
            at("127.0.0.1", 8090, "80/tcp"),
            at("127.0.0.1", 8081, "80/tcp"),
            at("127.0.0.1", 5353, "53/udp"),
        ];
        assert_eq!(tcp(&ports), BTreeMap::from([(80, Some(target(8081)))]));
        assert!(leads(&ports, 80, &target(8090)));
        assert!(!leads(&ports, 81, &target(8090)));
        assert!(holds(&ports, &target(8090)));
        assert!(!holds(&ports, &target(5353)));
    }

    #[test]
    fn the_port_of_the_server_is_read_back_from_the_target() {
        assert_eq!(on_server(&target(8081)).ok(), Some(8081));
        assert!(on_server("http://127.0.0.1").is_err());
    }

    #[test]
    fn a_port_inside_is_a_plain_number_and_tcp() {
        assert_eq!(inside("8080/tcp"), Some(8080));
        for text in [
            "",
            "8080",
            "8080/udp",
            "08080/tcp",
            "+80/tcp",
            "0/tcp",
            "70000/tcp",
        ] {
            assert_eq!(inside(text), None, "{text}");
        }
    }
}
