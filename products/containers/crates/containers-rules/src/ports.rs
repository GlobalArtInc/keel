use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::num::NonZeroU16;

use serde::{Deserialize, Serialize};

use crate::policy::Policy;
use crate::refusal::Refusal;

pub const TABLE: &str = "keel_containers";

const PORT_CLOSED: &str = "containers.refusal.port_closed";
const LOWEST_PORT: u16 = 1024;
const SERVICE_PORTS: [u16; 6] = [1500, 1501, 1502, 2375, 2376, 5432];
const LOCAL: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::LOCALHOST),
    IpAddr::V6(Ipv6Addr::LOCALHOST),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Port {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<IpAddr>,
    pub server_port: NonZeroU16,
    pub container_port: NonZeroU16,
    pub protocol: Protocol,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Published {
    pub address: IpAddr,
    pub server_port: NonZeroU16,
    pub container_port: NonZeroU16,
    pub protocol: Protocol,
    pub panel_only: bool,
    pub open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Taken {
    pub address: IpAddr,
    pub port: u16,
    pub protocol: Protocol,
}

impl Taken {
    pub fn is_in_the_way_of(&self, wanted: &Self) -> bool {
        self.port == wanted.port
            && self.protocol == wanted.protocol
            && meet(self.address.to_canonical(), wanted.address.to_canonical())
    }

    pub fn can_be_refused(&self) -> bool {
        self.protocol == Protocol::Tcp && LOCAL.contains(&self.address) && !is_closed(self.port)
    }
}

impl From<&Published> for Taken {
    fn from(published: &Published) -> Self {
        Self {
            address: published.address,
            port: published.server_port.get(),
            protocol: published.protocol,
        }
    }
}

impl Port {
    pub fn published(&self, policy: &Policy) -> Published {
        let site = policy.site_address();
        let address = self.address.unwrap_or(site);
        let beyond = !address.is_loopback();
        Published {
            address,
            server_port: self.server_port,
            container_port: self.container_port,
            protocol: self.protocol,
            panel_only: beyond && address == site,
            open: beyond && address != site,
        }
    }
}

pub fn taken(published: &[Published], service: &[u16], listening: &[Taken]) -> Vec<Refusal> {
    let mut refusals = Vec::new();
    for (place, port) in published.iter().enumerate() {
        let number = port.server_port.get();
        let field = field_of(place);
        let wanted = Taken::from(port);
        if is_closed(number) || service.contains(&number) {
            refusals.push(Refusal::new(PORT_CLOSED, field).with("port", number));
        } else if listening
            .iter()
            .any(|taken| taken.is_in_the_way_of(&wanted))
        {
            refusals.push(
                Refusal::new("containers.refusal.port_taken", field)
                    .with("port", number)
                    .with("protocol", port.protocol.as_str()),
            );
        }
    }
    refusals
}

fn meet(one: IpAddr, other: IpAddr) -> bool {
    one == other || covers(one, other) || covers(other, one)
}

fn covers(every: IpAddr, one: IpAddr) -> bool {
    match every {
        IpAddr::V4(every) => every.is_unspecified() && one.is_ipv4(),
        IpAddr::V6(every) => every.is_unspecified(),
    }
}

pub fn table(published: &[Published], closed: &[Taken], policy: &Policy) -> String {
    let (guards, refusing) = (guards(published, policy), refusing());
    let elements = LOCAL.map(|address| {
        let set = set_of(address);
        let closed = change_of("add", address, &refused_at(address, closed));
        format!("flush set inet {TABLE} {set}\n{closed}")
    });
    let elements = elements.concat();
    format!(
        r#"add table inet {TABLE}
flush table inet {TABLE}
table inet {TABLE} {{
    chain prerouting {{
        type filter hook prerouting priority -310; policy accept;
        iifname != "lo" ip daddr 127.0.0.0/8 drop
{guards}    }}
    chain output {{
        type filter hook output priority -310; policy accept;
{guards}    }}
{refusing}}}
{elements}"#
    )
}

pub fn closing(closed: &[Taken], lifted: &[Taken]) -> String {
    let refusing = refusing();
    let elements = LOCAL.map(|address| {
        let closed = refused_at(address, closed);
        let lifted: BTreeSet<u16> = lifted
            .iter()
            .filter(|one| one.protocol == Protocol::Tcp && meet(one.address, address))
            .map(|one| one.port)
            .filter(|port| !closed.contains(port))
            .collect();
        let known = &closed | &lifted;
        change_of("add", address, &known) + &change_of("delete", address, &lifted)
    });
    let elements = elements.concat();
    format!(
        r#"add table inet {TABLE}
add chain inet {TABLE} closed {{ type filter hook output priority -310; policy accept; }}
flush chain inet {TABLE} closed
table inet {TABLE} {{
{refusing}}}
{elements}"#
    )
}

fn guards(published: &[Published], policy: &Policy) -> String {
    let guarded: BTreeSet<_> = published
        .iter()
        .filter(|port| !port.address.is_loopback())
        .filter(|port| port.panel_only || port.address == policy.site_address())
        .map(|port| (port.address, port.protocol, port.server_port))
        .collect();
    guarded
        .into_iter()
        .map(|(address, protocol, port)| {
            let family = family_of(address);
            let protocol = protocol.as_str();
            let panels = panels_of(address, policy)
                .map(IpAddr::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            let others = if panels.is_empty() {
                String::new()
            } else {
                format!(" {family} saddr != {{ {panels} }}")
            };
            format!("        {family} daddr {address} {protocol} dport {port}{others} drop\n")
        })
        .collect()
}

fn refusing() -> String {
    let sets = LOCAL.map(|address| {
        let set = set_of(address);
        format!("    set {set} {{\n        type inet_service;\n    }}\n")
    });
    let rules = LOCAL.map(|address| {
        let (family, set) = (family_of(address), set_of(address));
        format!(
            "        {family} daddr {address} tcp dport @{set} \
             tcp flags & (fin | syn | rst | ack) == syn reject with tcp reset\n"
        )
    });
    format!(
        r#"{}    chain closed {{
        type filter hook output priority -310; policy accept;
{}    }}
"#,
        sets.concat(),
        rules.concat()
    )
}

fn refused_at(address: IpAddr, closed: &[Taken]) -> BTreeSet<u16> {
    let closed = closed.iter().filter(|one| one.can_be_refused());
    let here = closed.filter(|one| one.address == address);
    here.map(|one| one.port).collect()
}

fn change_of(verb: &str, address: IpAddr, ports: &BTreeSet<u16>) -> String {
    if ports.is_empty() {
        return String::new();
    }
    let set = set_of(address);
    let ports: Vec<_> = ports.iter().map(u16::to_string).collect();
    let ports = ports.join(", ");
    format!("{verb} element inet {TABLE} {set} {{ {ports} }}\n")
}

fn set_of(address: IpAddr) -> &'static str {
    if address.is_ipv4() {
        "closed_ip"
    } else {
        "closed_ip6"
    }
}

fn family_of(address: IpAddr) -> &'static str {
    if address.is_ipv4() { "ip" } else { "ip6" }
}

pub(crate) fn refusals(ports: &[Port], policy: &Policy) -> Vec<Refusal> {
    let mut refusals = Vec::new();
    let mut seen = BTreeSet::new();
    for (place, port) in ports.iter().enumerate() {
        let field = field_of(place);
        let address_field = format!("ports[{place}].address");
        let number = port.server_port.get();
        let published = port.published(policy);
        if is_closed(number) {
            refusals.push(Refusal::new(PORT_CLOSED, field.clone()).with("port", number));
        }
        if !seen.insert((published.address, number, port.protocol)) {
            refusals
                .push(Refusal::new("containers.refusal.port_twice", field).with("port", number));
        }
        if !is_address_of_a_server(published.address) {
            refusals.push(
                Refusal::new("containers.refusal.port_address", address_field.clone())
                    .with("address", published.address),
            );
        }
        if published.panel_only && !has_panel_for(published.address, policy) {
            refusals.push(
                Refusal::new("containers.refusal.port_without_panel", address_field)
                    .with("address", published.address),
            );
        }
    }
    refusals
}

fn field_of(place: usize) -> String {
    format!("ports[{place}].server_port")
}

pub fn is_closed(port: u16) -> bool {
    port < LOWEST_PORT || SERVICE_PORTS.contains(&port)
}

pub fn is_address_of_a_server(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let first = address.octets()[0];
            first != 0 && first < 224 && !address.is_link_local()
        }
        IpAddr::V6(address) => {
            !address.is_unspecified()
                && !address.is_multicast()
                && !address.is_unicast_link_local()
                && address.to_ipv4_mapped().is_none()
        }
    }
}

pub fn has_panel_for(address: IpAddr, policy: &Policy) -> bool {
    panels_of(address, policy).next().is_some()
}

fn panels_of(address: IpAddr, policy: &Policy) -> impl Iterator<Item = &IpAddr> {
    policy
        .panel_addresses()
        .iter()
        .filter(move |panel| panel.is_ipv4() == address.is_ipv4())
}
