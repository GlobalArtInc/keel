use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};

use ipnet::IpNet;

use crate::names::{ImageRef, Registry};
use crate::policy::{CLOSED_LABELS, Policy, Registries};
use crate::refusal::Refusal;

const FIELD: &str = "image.reference";
const LOCAL_NAMES: [&str; 5] = [
    "localhost",
    "localhost.localdomain",
    "localhost4.localdomain4",
    "ip6-localhost",
    "ip6-loopback",
];
const OPEN_LABELS: [&str; 2] = ["com.docker.compose.project", "com.docker.compose.service"];
const OPEN_LABEL_PREFIX: &str = "org.opencontainers.image.";

pub fn refusal(reference: &ImageRef, policy: &Policy) -> Option<Refusal> {
    let registry = reference.registry();
    if is_local(&registry) {
        return Some(refused("containers.refusal.registry_local", &registry));
    }
    match policy.registries() {
        Registries::Listed(names) if !names.contains(&registry) => {
            Some(refused("containers.refusal.registry_not_listed", &registry))
        }
        Registries::Listed(_) | Registries::Any => None,
    }
}

pub fn without_tls(reference: &ImageRef, insecure: &[String]) -> Option<Refusal> {
    let registry = reference.registry();
    let address = registry.host().parse::<IpAddr>().ok();
    insecure
        .iter()
        .any(|entry| match entry.parse::<IpNet>() {
            Ok(network) => address.is_some_and(|address| network.contains(&address)),
            Err(_) => {
                entry.eq_ignore_ascii_case(registry.as_str())
                    || entry.eq_ignore_ascii_case(registry.host())
            }
        })
        .then(|| refused("containers.refusal.registry_without_tls", &registry))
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
    LOCAL_NAMES.contains(&host)
        || host.ends_with(".localhost")
        || host.parse::<Ipv4Addr>().is_ok_and(|address| {
            address.is_loopback() || address.is_link_local() || address.octets()[0] == 0
        })
}

fn refused(key: &'static str, registry: &Registry) -> Refusal {
    Refusal::new(key, FIELD).with("registry", registry)
}
