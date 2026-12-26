use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use ipnet::IpNet;

use crate::names::{ImageRef, Registry};
use crate::policy::{CLOSED_LABELS, Policy, Registries};
use crate::refusal::Refusal;

const FIELD: &str = "image.reference";
const REGISTRY_LOCAL: &str = "containers.refusal.registry_local";
const LOCAL_NAMES: [&str; 5] = [
    "localhost",
    "localhost.localdomain",
    "localhost4.localdomain4",
    "ip6-localhost",
    "ip6-loopback",
];
const OPEN_LABELS: [&str; 2] = ["com.docker.compose.project", "com.docker.compose.service"];
const OPEN_LABEL_PREFIX: &str = "org.opencontainers.image.";

pub fn refusal(reference: &ImageRef, policy: &Policy, resolved: &[IpAddr]) -> Option<Refusal> {
    if resolved.iter().any(|address| is_closed(*address)) {
        return Some(refused(REGISTRY_LOCAL, &reference.registry()));
    }
    refusal_by_name(reference, policy)
}

pub(crate) fn refusal_by_name(reference: &ImageRef, policy: &Policy) -> Option<Refusal> {
    let registry = reference.registry();
    if is_local(&registry) {
        return Some(refused(REGISTRY_LOCAL, &registry));
    }
    match policy.registries() {
        Registries::Listed(names) if !names.contains(&registry) => {
            Some(refused("containers.refusal.registry_not_listed", &registry))
        }
        Registries::Listed(_) | Registries::Any => None,
    }
}

pub fn without_tls(
    reference: &ImageRef,
    insecure: &[String],
    resolved: &[IpAddr],
) -> Option<Refusal> {
    let registry = reference.registry();
    let addresses: Vec<IpAddr> = registry
        .host()
        .parse()
        .into_iter()
        .chain(resolved.iter().copied())
        .flat_map(|address| [Some(address), inner(address).map(IpAddr::V4)])
        .flatten()
        .collect();
    insecure
        .iter()
        .any(|entry| match entry.parse::<IpNet>() {
            Ok(network) => addresses.iter().any(|address| network.contains(address)),
            Err(_) => covers(entry, reference),
        })
        .then(|| refused("containers.refusal.registry_without_tls", &registry))
}

fn covers(entry: &str, reference: &ImageRef) -> bool {
    let entry = entry.trim_end_matches('/').to_ascii_lowercase();
    let reference = reference.as_str().to_ascii_lowercase();
    let ends = |rest: &str| rest.is_empty() || rest.starts_with([':', '/', '@']);
    match entry.strip_prefix('*') {
        Some(domain) if domain.starts_with('.') => {
            reference.match_indices(domain).any(|(place, _)| {
                !reference[..place].contains('/') && ends(&reference[place + domain.len()..])
            })
        }
        _ => reference.strip_prefix(&entry).is_some_and(ends),
    }
}

pub fn label_is_open(label: &str, policy: &Policy) -> bool {
    if CLOSED_LABELS.iter().any(|closed| label.starts_with(closed)) {
        return false;
    }
    OPEN_LABELS.contains(&label)
        || label.starts_with(OPEN_LABEL_PREFIX)
        || policy
            .labels()
            .iter()
            .any(|prefix| label.starts_with(prefix.as_str()))
}

pub(crate) fn emptied<'a>(
    image_labels: &'a [String],
    policy: &Policy,
) -> BTreeMap<&'a str, &'static str> {
    image_labels
        .iter()
        .map(String::as_str)
        .filter(|label| !label_is_open(label, policy))
        .map(|label| (label, ""))
        .collect()
}

pub(crate) fn is_local(registry: &Registry) -> bool {
    let host = registry.host();
    LOCAL_NAMES.contains(&host) || host.ends_with(".localhost") || host.parse().is_ok_and(is_closed)
}

fn is_closed(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_closed_v4(address),
        IpAddr::V6(address) => {
            address.is_unicast_link_local()
                || address.to_ipv4().is_some()
                || inner(address.into()).is_some_and(is_closed_v4)
        }
    }
}

fn is_closed_v4(address: Ipv4Addr) -> bool {
    address.is_loopback() || address.is_link_local() || address.octets()[0] == 0
}

fn inner(address: IpAddr) -> Option<Ipv4Addr> {
    let IpAddr::V6(address) = address else {
        return None;
    };
    let low = Ipv6Addr::from_bits(address.to_bits() & u128::from(u32::MAX));
    match address.segments() {
        [0x64, 0xff9b, 0, 0, 0, 0, _, _] => low.to_ipv4(),
        _ => address.to_ipv4(),
    }
}

fn refused(key: &'static str, registry: &Registry) -> Refusal {
    Refusal::new(key, FIELD).with("registry", registry)
}
