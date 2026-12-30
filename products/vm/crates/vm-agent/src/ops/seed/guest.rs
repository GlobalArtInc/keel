use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel::prelude::*;
use keel::sdk::serde_json;

use super::{Placed, SeedAddress, SeedSecrets, SeedSources};
use crate::errors::IO;

const BOUNDARY: &str = "=_keel_seed";
const LINE: usize = 76;
const CLOUD_CONFIG: &str = "#cloud-config";
const METRIC_STEP: u32 = 100;

pub(super) struct Documents {
    pub(super) meta: String,
    pub(super) network: String,
    pub(super) user: String,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "kebab-case")]
struct Meta<'a> {
    instance_id: String,
    local_hostname: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    public_keys: Vec<&'a str>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Network {
    version: u8,
    ethernets: BTreeMap<String, Ethernet>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "kebab-case")]
struct Ethernet {
    r#match: Match,
    set_name: String,
    dhcp4: bool,
    dhcp6: bool,
    accept_ra: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    addresses: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    routes: Vec<Route>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nameservers: Option<Nameservers>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Match {
    macaddress: String,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "kebab-case")]
struct Route {
    to: &'static str,
    via: IpAddr,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    on_link: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    metric: Option<u32>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Nameservers {
    addresses: Vec<IpAddr>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Password<'a> {
    password: &'a str,
    chpasswd: Expiry,
    ssh_pwauth: bool,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Sealed {
    preserve_hostname: bool,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Expiry {
    expire: bool,
}

pub(super) fn documents(
    sources: &SeedSources,
    interfaces: &[Placed<'_>],
) -> Result<Documents, AgentOpError> {
    let secrets = sources.secrets.as_ref();
    let keys = secrets.map_or(&[][..], |secrets| &secrets.keys);
    Ok(Documents {
        meta: json(&Meta {
            instance_id: sources.instance.to_string(),
            local_hostname: &sources.hostname,
            public_keys: keys.iter().map(|key| key.expose()).collect(),
        })?,
        network: json(&network(interfaces))?,
        user: user(secrets)?,
    })
}

fn network(interfaces: &[Placed<'_>]) -> Network {
    let of_family = |v6: bool| {
        let gateways = interfaces
            .iter()
            .flat_map(|(_, addresses)| gateways(addresses));
        gateways.filter(|gateway| gateway.is_ipv6() == v6).count()
    };
    let several = [of_family(false) > 1, of_family(true) > 1];
    let mut metrics = [0; 2];
    let ethernets = interfaces
        .iter()
        .enumerate()
        .map(|(at, (spec, addresses))| {
            let routes = gateways(addresses)
                .into_iter()
                .map(|via| {
                    let family = usize::from(via.is_ipv6());
                    metrics[family] += METRIC_STEP;
                    Route {
                        to: if via.is_ipv6() { "::/0" } else { "0.0.0.0/0" },
                        via,
                        on_link: !on_the_link(via, addresses),
                        metric: several[family].then_some(metrics[family]),
                    }
                })
                .collect();
            let resolvers = distinct(addresses.iter().flat_map(|one| &one.resolvers).copied());
            let name = format!("eth{at}");
            let ethernet = Ethernet {
                r#match: Match {
                    macaddress: spec.mac.clone(),
                },
                set_name: name.clone(),
                dhcp4: false,
                dhcp6: false,
                accept_ra: false,
                addresses: addresses
                    .iter()
                    .map(|one| format!("{}/{}", one.ip, one.prefix))
                    .collect(),
                routes,
                nameservers: (!resolvers.is_empty()).then_some(Nameservers {
                    addresses: resolvers,
                }),
            };
            (name, ethernet)
        });
    Network {
        version: 2,
        ethernets: ethernets.collect(),
    }
}

fn gateways(addresses: &[&SeedAddress]) -> Vec<IpAddr> {
    distinct(addresses.iter().filter_map(|one| one.gateway))
}

fn distinct(addresses: impl Iterator<Item = IpAddr>) -> Vec<IpAddr> {
    let mut known = BTreeSet::new();
    addresses.filter(|address| known.insert(*address)).collect()
}

fn on_the_link(gateway: IpAddr, addresses: &[&SeedAddress]) -> bool {
    matches!(gateway, IpAddr::V6(gateway) if gateway.is_unicast_link_local())
        || addresses.iter().any(|one| one.reaches(gateway))
}

fn user(secrets: Option<&SeedSecrets>) -> Result<String, AgentOpError> {
    let Some(secrets) = secrets else {
        let config = json(&Sealed {
            preserve_hostname: true,
        })?;
        return Ok(format!("{CLOUD_CONFIG}\n{config}"));
    };
    let mut parts = Vec::new();
    if let Some(password) = &secrets.password {
        let config = json(&Password {
            password: password.hash.expose(),
            chpasswd: Expiry { expire: false },
            ssh_pwauth: password.ssh,
        })?;
        parts.push(("keel.cfg", format!("{CLOUD_CONFIG}\n{config}")));
    }
    if let Some(given) = &secrets.user_data {
        parts.push(("user.cfg", given.expose().to_owned()));
    }
    if parts.is_empty() {
        return Ok(format!("{CLOUD_CONFIG}\n{{}}\n"));
    }
    let mut message =
        format!("Content-Type: multipart/mixed; boundary=\"{BOUNDARY}\"\nMIME-Version: 1.0\n\n");
    for (name, config) in parts {
        message.push_str(&format!(
            "--{BOUNDARY}\n\
             Content-Type: text/cloud-config; charset=\"utf-8\"\n\
             Content-Transfer-Encoding: base64\n\
             Content-Disposition: attachment; filename=\"{name}\"\n\n"
        ));
        let encoded = STANDARD.encode(config);
        for line in encoded.as_bytes().chunks(LINE) {
            message.extend(line.iter().copied().map(char::from));
            message.push('\n');
        }
    }
    message.push_str(&format!("--{BOUNDARY}--\n"));
    Ok(message)
}

fn json(document: &impl Serialize) -> Result<String, AgentOpError> {
    serde_json::to_string_pretty(document)
        .map(|text| text + "\n")
        .map_err(|_| AgentOpError::new(IO, "a document for the guest cannot be written"))
}
