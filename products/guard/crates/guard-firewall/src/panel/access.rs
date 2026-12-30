use std::collections::BTreeSet;
use std::net::IpAddr;

use ipnet::IpNet;
use keel::prelude::*;
use keel_guard_rules::rules::{From as Sources, PortRange, Protocol, Service, What};
use sha2::{Digest, Sha256};

const BAD_ADDRESS: &str = "guard.error.address";
const BAD_ADDRESSES: &str = "guard.error.addresses";
const BAD_PORTS: &str = "guard.error.ports";
const BAD_ID: &str = "guard.error.id";
const V4_ALONE: u8 = 32;
const V6_ALONE: u8 = 128;
const V6_HOME: u8 = 64;
const DIGEST: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardOpenTo")]
pub(super) enum OpenTo {
    Everyone,
    Addresses,
    Server,
}

pub(super) fn sources(open_to: OpenTo, addresses: &[String], at: &str) -> Result<Option<Sources>> {
    if (open_to == OpenTo::Addresses) == addresses.is_empty() {
        return Err(KeelError::validation(BAD_ADDRESSES).field(at));
    }
    Ok(match open_to {
        OpenTo::Everyone => Some(Sources::Everyone),
        OpenTo::Server => None,
        OpenTo::Addresses => {
            let networks = addresses.iter().enumerate().map(|(place, text)| {
                network(text).ok_or_else(|| {
                    KeelError::validation(BAD_ADDRESS)
                        .field(format!("{at}[{place}]"))
                        .param("address", text.as_str())
                })
            });
            Some(Sources::Only(networks.collect::<Result<_>>()?))
        }
    })
}

fn network(text: &str) -> Option<IpNet> {
    let text = text.trim();
    match text.parse::<IpNet>() {
        Ok(network) => Some(network.trunc()),
        Err(_) => alone(text.parse().ok()?, V6_ALONE),
    }
}

pub(super) fn home(address: IpAddr) -> Option<IpNet> {
    alone(address, V6_HOME)
}

fn alone(address: IpAddr, v6: u8) -> Option<IpNet> {
    let prefix = if address.is_ipv4() { V4_ALONE } else { v6 };
    IpNet::new(address, prefix)
        .ok()
        .map(|network| network.trunc())
}

pub(super) fn shown(network: &IpNet) -> String {
    if network.prefix_len() == network.max_prefix_len() {
        network.addr().to_string()
    } else {
        network.to_string()
    }
}

pub(super) fn ranges(text: &str) -> Result<Vec<PortRange>> {
    let ranges: Option<BTreeSet<PortRange>> = text
        .split(',')
        .map(|one| {
            let one = one.trim();
            let (from, to) = one.split_once('-').unwrap_or((one, one));
            range(from.trim(), to.trim())
        })
        .collect();
    let ranges = ranges.ok_or_else(|| KeelError::validation(BAD_PORTS).field("ports"))?;
    Ok(ranges.into_iter().collect())
}

fn range(from: &str, to: &str) -> Option<PortRange> {
    PortRange::new(from.parse().ok()?, to.parse().ok()?).ok()
}

pub(super) fn id_of(what: &What) -> String {
    match what {
        What::Service(service) => service.as_str().to_owned(),
        What::Ports { protocol, ports } => {
            let protocol = protocol.as_str();
            match ports[..] {
                [one] if one.from() == one.to() => format!("{protocol}-{}", one.from()),
                [one] => format!("{protocol}-{}-{}", one.from(), one.to()),
                _ => format!("{protocol}-x{}", &digest(&json!(ports))[..DIGEST]),
            }
        }
    }
}

pub(super) fn what_of(id: &str, at: &str) -> Result<What> {
    let found = service(id).map(What::Service).or_else(|| port(id));
    found
        .filter(|what| id_of(what) == id)
        .ok_or_else(|| KeelError::validation(BAD_ID).field(at).param("id", id))
}

pub(super) fn service(name: &str) -> Option<Service> {
    Service::EVERY
        .into_iter()
        .find(|service| service.as_str() == name)
}

fn port(id: &str) -> Option<What> {
    let (protocol, ports) = id.split_once('-')?;
    let protocol = [Protocol::Tcp, Protocol::Udp]
        .into_iter()
        .find(|one| one.as_str() == protocol)?;
    let (from, to) = ports.split_once('-').unwrap_or((ports, ports));
    Some(What::Ports {
        protocol,
        ports: vec![range(from, to)?],
    })
}

pub(super) fn digest(value: &Value) -> String {
    Sha256::digest(value.to_string().as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
