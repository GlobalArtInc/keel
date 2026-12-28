use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use keel::prelude::*;
use keel::sdk::system::Caller;
use keel::types::ErrorCode;
use keel_containers_core::api::{HostPort, Subject};
use keel_containers_servers::api::{Server, Unfit};

use crate::api::{Asking, Deed, Websites};

const TCP: &str = "tcp";
const TARGETS_AT_ONCE: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    Number(u16),
    Exact(SocketAddr),
}

impl Spot {
    pub(crate) fn of(port: &HostPort, server: &Server) -> Self {
        let address = port.tcp_address().map(|address| address.to_canonical());
        let is_apart =
            |address: &IpAddr| !address.is_unspecified() && !server.may_have_websites_at(*address);
        match address.filter(is_apart) {
            Some(address) => Self::Exact(SocketAddr::new(address, port.server_port)),
            None => Self::Number(port.server_port),
        }
    }

    pub(crate) fn number(self) -> u16 {
        match self {
            Self::Number(number) => number,
            Self::Exact(place) => place.port(),
        }
    }

    pub(crate) fn has(self, target: &str) -> Result<bool> {
        let led = socket(target)?;
        Ok(match self {
            Self::Number(number) => led.port() == number,
            Self::Exact(place) => SocketAddr::new(led.ip().to_canonical(), led.port()) == place,
        })
    }
}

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

pub(crate) fn tcp(ports: &[HostPort], server: &Server) -> BTreeMap<u16, Result<String, Unfit>> {
    let places = insides(ports)
        .into_iter()
        .filter_map(|inside| Some((inside, place(ports, inside, server)?)));
    places
        .map(|(inside, place)| {
            let address = place.website_on(server);
            (
                inside,
                address.map(|address| target(address, place.server_port)),
            )
        })
        .collect()
}

fn insides(ports: &[HostPort]) -> BTreeSet<u16> {
    let insides = ports.iter().map(|port| inside(&port.container_port));
    insides.flatten().collect()
}

pub(crate) fn leads(ports: &[HostPort], port: u16, target: &str) -> bool {
    led(ports, port, target).is_some()
}

pub(crate) fn led<'a>(ports: &'a [HostPort], port: u16, target: &str) -> Option<&'a HostPort> {
    ports
        .iter()
        .find(|one| inside(&one.container_port) == Some(port) && holds_at(one, target))
}

pub(crate) fn holds(ports: &[HostPort], target: &str) -> bool {
    ports.iter().any(|one| holds_at(one, target))
}

fn holds_at(port: &HostPort, held: &str) -> bool {
    port.tcp_address()
        .is_some_and(|address| target(address, port.server_port) == held)
}

fn covers(port: &HostPort, target: SocketAddr) -> bool {
    let address = port.address.parse::<IpAddr>().ok();
    port.is_tcp()
        && port.server_port == target.port()
        && address.is_none_or(|address| {
            let address = address.to_canonical();
            address.is_unspecified() || address == target.ip().to_canonical()
        })
}

pub(crate) fn place<'a>(ports: &'a [HostPort], port: u16, server: &Server) -> Option<&'a HostPort> {
    ranked(ports, port, server).into_iter().next()
}

pub(crate) fn targets(ports: &[HostPort], port: u16, server: &Server) -> Vec<String> {
    let places = ranked(ports, port, server).into_iter();
    let targets = places.map(|one| {
        let address = one.website_on(server).ok()?;
        Some(target(address, one.server_port))
    });
    targets.flatten().collect()
}

fn ranked<'a>(ports: &'a [HostPort], port: u16, server: &Server) -> Vec<&'a HostPort> {
    let places = ports.iter();
    let places = places.filter(|one| inside(&one.container_port) == Some(port));
    let mut places: Vec<&HostPort> = places.collect();
    places.sort_by_key(|one| match one.website_on(server) {
        Ok(address) => (false, !address.is_loopback(), one.server_port),
        Err(unfit) => (true, matches!(unfit, Unfit::Elsewhere(_)), 0),
    });
    places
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

pub(crate) fn socket(target: &str) -> Result<SocketAddr> {
    target
        .strip_prefix("http://")
        .unwrap_or_default()
        .parse::<SocketAddr>()
        .map_err(|error| KeelError::new(ErrorCode::Internal).source(error))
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
    server: &Server,
    subject: &Subject,
) -> Result<BTreeSet<u16>> {
    if websites.may(asking, Deed::Publish) {
        let fit = fit(websites, caller, server, subject).await?;
        Ok(fit.into_keys().collect())
    } else {
        Ok(BTreeSet::new())
    }
}

pub(crate) async fn fit(
    websites: &dyn Websites,
    caller: &dyn Caller,
    server: &Server,
    subject: &Subject,
) -> Result<BTreeMap<u16, String>> {
    if !subject.is_own {
        return Ok(BTreeMap::new());
    }
    let ports = insides(&subject.ports).into_iter();
    let ports: Vec<(u16, Vec<String>)> = ports
        .map(|port| (port, targets(&subject.ports, port, server)))
        .collect();
    let asked = ports.iter().flat_map(|(_, targets)| targets);
    let asked: Vec<String> = asked.cloned().collect();
    let admitted = admitted(websites, caller, &asked).await?;
    Ok(ports
        .into_iter()
        .filter_map(|(port, targets)| Some((port, first(targets, &admitted)?)))
        .collect())
}

pub(crate) async fn first_admitted(
    websites: &dyn Websites,
    caller: &dyn Caller,
    targets: Vec<String>,
) -> Result<Option<String>> {
    let mut admitted = all_admitted(websites, caller, targets).await?.into_iter();
    Ok(admitted.next())
}

pub(crate) async fn all_admitted(
    websites: &dyn Websites,
    caller: &dyn Caller,
    mut targets: Vec<String>,
) -> Result<Vec<String>> {
    let admitted = admitted(websites, caller, &targets).await?;
    targets.retain(|target| admitted.contains(target));
    Ok(targets)
}

pub(crate) fn first_free(targets: Vec<String>, beside: &[HostPort]) -> Result<Option<String>> {
    for target in targets {
        let place = socket(&target)?;
        if !beside.iter().any(|one| covers(one, place)) {
            return Ok(Some(target));
        }
    }
    Ok(None)
}

fn first(targets: Vec<String>, admitted: &BTreeSet<String>) -> Option<String> {
    targets.into_iter().find(|target| admitted.contains(target))
}

async fn admitted(
    websites: &dyn Websites,
    caller: &dyn Caller,
    targets: &[String],
) -> Result<BTreeSet<String>> {
    let mut admitted = BTreeSet::new();
    for some in targets.chunks(TARGETS_AT_ONCE) {
        admitted.extend(websites.admitted(caller, some.to_vec()).await?);
    }
    Ok(admitted)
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

    fn server(told: IpAddr, confirmed: Option<IpAddr>, panel_known: bool) -> Server {
        Server {
            id: "s".to_owned(),
            name: "s".to_owned(),
            node: confirmed.map(|_| "n".to_owned()),
            local: confirmed.is_none(),
            engine: None,
            state: "connected".to_owned(),
            site_told: Some(told),
            site_address: confirmed,
            panel_known,
        }
    }

    #[test]
    fn a_port_of_another_container_covers_its_own_address_or_every_one() {
        let target = socket("http://127.0.0.1:8081").expect("a target");
        for (address, server_port, container_port, expected) in [
            ("127.0.0.1", 8081, "80/tcp", true),
            ("::ffff:127.0.0.1", 8081, "80/tcp", true),
            ("0.0.0.0", 8081, "80/tcp", true),
            ("::", 8081, "80/tcp", true),
            ("", 8081, "80/tcp", true),
            ("192.0.2.1", 8081, "80/tcp", false),
            ("127.0.0.1", 8082, "80/tcp", false),
            ("127.0.0.1", 8081, "80/udp", false),
        ] {
            let port = at(address, server_port, container_port);
            assert_eq!(covers(&port, target), expected, "{port:?}");
        }
    }

    #[test]
    fn a_website_leads_to_the_address_of_the_port_itself_and_to_the_panel_server_first() {
        let ports = [
            at("", 8080, "80/tcp"),
            at("10.20.0.5", 8070, "80/tcp"),
            at("127.0.0.1", 8081, "80/tcp"),
            at("10.20.0.5", 8082, "82/tcp"),
            at("::1", 9001, "83/tcp"),
            at("127.0.0.1", 5353, "53/udp"),
        ];
        let away = |home: IpAddr| Err(Unfit::Elsewhere(home));
        for (server, targets, shown) in [
            (
                server(THERE, None, true),
                [Ok(target(HERE, 8081)), Ok(target(THERE, 8082)), away(HERE)],
                "127.0.0.1:8081",
            ),
            (
                server(THERE, None, false),
                [Ok(target(HERE, 8081)), Err(Unfit::PanelUnknown), away(HERE)],
                "127.0.0.1:8081",
            ),
            (
                server(THERE, Some(THERE), true),
                [
                    Ok(target(THERE, 8070)),
                    Ok(target(THERE, 8082)),
                    away(THERE),
                ],
                "10.20.0.5:8070",
            ),
        ] {
            let expected: BTreeMap<u16, Result<String, Unfit>> =
                [80, 82, 83].into_iter().zip(targets).collect();
            assert_eq!(tcp(&ports, &server), expected, "{server:?}");
            for (inside, on_server) in [(80, Some(shown)), (83, Some("[::1]:9001")), (53, None)] {
                let place = place(&ports, inside, &server).map(address);
                assert_eq!(place.as_deref(), on_server, "{inside} {server:?}");
            }
        }
    }

    #[test]
    fn the_lowest_port_takes_the_website_in_any_order_and_a_udp_one_holds_nothing() {
        let ports = [
            at("127.0.0.1", 8090, "80/tcp"),
            at("127.0.0.1", 8081, "80/tcp"),
            at("127.0.0.1", 5353, "53/udp"),
        ];
        let lowest = BTreeMap::from([(80, Ok(target(HERE, 8081)))]);
        assert_eq!(tcp(&ports, &server(HERE, None, false)), lowest);
        assert!(leads(&ports, 80, &target(HERE, 8090)));
        assert!(!leads(&ports, 81, &target(HERE, 8090)));
        assert!(!leads(&ports, 80, &target(THERE, 8090)));
        assert!(holds(&ports, &target(HERE, 8090)));
        assert!(!holds(&ports, &target(HERE, 5353)));
    }

    #[test]
    fn a_port_is_held_by_its_number_where_a_website_may_lead_and_elsewhere_by_its_exact_place() {
        let server = server(THERE, None, true);
        for (address, target, is_held) in [
            ("127.0.0.1", "http://10.20.0.9:8081", true),
            ("10.20.0.5", "http://127.0.0.1:8081", true),
            ("10.20.0.5", "http://127.0.0.1:8082", false),
            ("", "http://127.0.0.1:8081", true),
            ("0.0.0.0", "http://127.0.0.1:8081", true),
            ("::", "http://127.0.0.1:8081", true),
            ("203.0.113.10", "http://127.0.0.1:8081", false),
            ("10.20.0.9", "http://127.0.0.1:8081", false),
            ("10.20.0.9", "http://10.20.0.9:8081", true),
            ("10.20.0.9", "http://10.20.0.9:8082", false),
            ("fd00:0:0::9", "http://[fd00::9]:8081", true),
        ] {
            let spot = Spot::of(&at(address, 8081, "80/tcp"), &server);
            assert_eq!(spot.has(target).ok(), Some(is_held), "{address} {target}");
        }
    }

    #[test]
    fn the_port_of_the_server_is_read_back_from_the_target() {
        let sixth = "fd00::5".parse().expect("an address");
        assert_eq!(target(sixth, 8081), "http://[fd00::5]:8081");
        for address in [HERE, THERE, sixth] {
            assert_eq!(on_server(&target(address, 8081)).ok(), Some(8081));
            let read = socket(&target(address, 8081)).ok();
            assert_eq!(read, Some(SocketAddr::new(address, 8081)));
        }
        assert!(on_server("http://127.0.0.1").is_err());
        assert!(socket("http://127.0.0.1").is_err());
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
