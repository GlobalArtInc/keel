use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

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

pub(crate) fn tcp(ports: &[HostPort], site: Option<IpAddr>) -> BTreeMap<u16, Option<String>> {
    let mut found: BTreeMap<u16, Option<u16>> = BTreeMap::new();
    for port in ports {
        if let Some(inside) = inside(&port.container_port) {
            let lowest = found.entry(inside).or_default();
            let is_there = site.is_some_and(|site| port.is_for_websites(site));
            let own = is_there.then_some(port.server_port);
            *lowest = lowest.iter().copied().chain(own).min();
        }
    }
    let leading = |port: u16| site.map(|site| target(site, port));
    let found = found.into_iter();
    found
        .map(|(inside, lowest)| (inside, lowest.and_then(leading)))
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
    port.tcp_address()
        .is_some_and(|address| target(address, port.server_port) == held)
}

pub(crate) fn place(subject: &Subject, port: u16, site: IpAddr) -> Option<&HostPort> {
    subject
        .ports
        .iter()
        .filter(|one| inside(&one.container_port) == Some(port))
        .min_by_key(|one| !one.is_for_websites(site))
}

pub(crate) fn address(place: &HostPort) -> String {
    let address = if place.address.is_empty() {
        Ipv4Addr::UNSPECIFIED.to_string()
    } else {
        place.address.clone()
    };
    if address.contains(':') {
        format!("[{address}]:{}", place.server_port)
    } else {
        format!("{address}:{}", place.server_port)
    }
}

pub(crate) fn target(address: IpAddr, server_port: u16) -> String {
    format!("http://{}", SocketAddr::new(address, server_port))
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
    site: Option<IpAddr>,
    subject: &Subject,
) -> Result<BTreeSet<u16>> {
    if websites.may(asking, Deed::Publish) {
        fit(websites, caller, site, subject).await
    } else {
        Ok(BTreeSet::new())
    }
}

pub(crate) async fn fit(
    websites: &dyn Websites,
    caller: &dyn Caller,
    site: Option<IpAddr>,
    subject: &Subject,
) -> Result<BTreeSet<u16>> {
    if !subject.is_own {
        return Ok(BTreeSet::new());
    }
    let targets: Vec<(u16, String)> = tcp(&subject.ports, site)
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

    const HERE: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
    const THERE: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 20, 0, 5));

    fn at(address: &str, server_port: u16, container_port: &str) -> HostPort {
        HostPort {
            address: address.to_owned(),
            server_port,
            container_port: container_port.to_owned(),
        }
    }

    #[test]
    fn only_a_tcp_port_is_shown_and_only_the_address_of_the_server_takes_a_website() {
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
                at("10.20.0.5", 8082, "80/tcp"),
            ],
        };
        for (site, target) in [
            (None, None),
            (Some(HERE), Some("http://127.0.0.1:8081")),
            (Some(THERE), Some("http://10.20.0.5:8082")),
        ] {
            assert_eq!(
                tcp(&subject.ports, site),
                BTreeMap::from([(80, target.map(str::to_owned)), (9000, None), (9001, None),]),
                "{site:?}"
            );
        }
        for (inside, site, on_server) in [
            (80, HERE, Some("127.0.0.1:8081")),
            (80, THERE, Some("10.20.0.5:8082")),
            (9000, HERE, Some("192.0.2.1:9000")),
            (9001, HERE, Some("[::1]:9001")),
            (53, HERE, None),
        ] {
            let shown = place(&subject, inside, site).map(address);
            assert_eq!(shown.as_deref(), on_server, "{inside} {site}");
        }
    }

    #[test]
    fn the_lowest_port_takes_the_website_in_any_order_and_a_udp_one_holds_nothing() {
        let ports = [
            at("127.0.0.1", 8090, "80/tcp"),
            at("127.0.0.1", 8081, "80/tcp"),
            at("127.0.0.1", 5353, "53/udp"),
        ];
        let lowest = BTreeMap::from([(80, Some(target(HERE, 8081)))]);
        assert_eq!(tcp(&ports, Some(HERE)), lowest);
        assert!(leads(&ports, 80, &target(HERE, 8090)));
        assert!(!leads(&ports, 81, &target(HERE, 8090)));
        assert!(!leads(&ports, 80, &target(THERE, 8090)));
        assert!(holds(&ports, &target(HERE, 8090)));
        assert!(!holds(&ports, &target(HERE, 5353)));
    }

    #[test]
    fn the_port_of_the_server_is_read_back_from_the_target() {
        let sixth = "fd00::5".parse().expect("an address");
        assert_eq!(target(sixth, 8081), "http://[fd00::5]:8081");
        for address in [HERE, THERE, sixth] {
            assert_eq!(on_server(&target(address, 8081)).ok(), Some(8081));
        }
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
