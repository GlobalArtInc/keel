use std::collections::BTreeSet;
use std::net::IpAddr;
use std::num::NonZeroU16;

use ipnet::IpNet;
use serde::{Deserialize, Serialize};

use crate::refusal::Refusal;

pub const RULES_LIMIT: usize = 200;
pub const ADDRESSES_LIMIT: usize = 200;
pub const RANGES_LIMIT: usize = 200;
pub const ID_LIMIT: usize = 64;
pub const NOTE_LIMIT: usize = 200;
pub const INTERFACE_LIMIT: usize = 15;

pub(crate) const FTP_PORT: u16 = 21;

const WEB_TCP: [u16; 2] = [80, 443];
const WEB_UDP: [u16; 1] = [443];
const MAIL: [u16; 8] = [25, 465, 587, 110, 143, 993, 995, 4190];
const DNS: [u16; 1] = [53];
const MAPPED_PREFIX: u8 = 96;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ends {
    from: u16,
    to: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "Ends")]
pub struct PortRange {
    from: u16,
    to: u16,
}

impl PortRange {
    pub fn new(from: u16, to: u16) -> Result<Self, Refusal> {
        if from == 0 || from > to {
            return Err(Refusal::Range { from, to });
        }
        Ok(Self { from, to })
    }

    pub fn from(self) -> u16 {
        self.from
    }

    pub fn to(self) -> u16 {
        self.to
    }

    pub(crate) const fn one(port: u16) -> Self {
        Self {
            from: port,
            to: port,
        }
    }

    pub fn contains(self, port: u16) -> bool {
        (self.from..=self.to).contains(&port)
    }
}

impl TryFrom<Ends> for PortRange {
    type Error = Refusal;

    fn try_from(ends: Ends) -> Result<Self, Refusal> {
        Self::new(ends.from, ends.to)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Service {
    Ssh,
    Panel,
    Nodes,
    Web,
    Mail,
    Dns,
    Ftp,
}

impl Service {
    pub const EVERY: [Self; 7] = [
        Self::Ssh,
        Self::Panel,
        Self::Nodes,
        Self::Web,
        Self::Mail,
        Self::Dns,
        Self::Ftp,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ssh => "ssh",
            Self::Panel => "panel",
            Self::Nodes => "nodes",
            Self::Web => "web",
            Self::Mail => "mail",
            Self::Dns => "dns",
            Self::Ftp => "ftp",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum What {
    Service(Service),
    Ports {
        protocol: Protocol,
        ports: Vec<PortRange>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum From {
    Everyone,
    Only(BTreeSet<IpNet>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub what: What,
    pub from: From,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Rule>")]
pub struct Rules(Vec<Rule>);

impl Rules {
    pub fn new(rules: Vec<Rule>) -> Result<Self, Refusal> {
        if rules.len() > RULES_LIMIT {
            return Err(Refusal::TooManyRules);
        }
        let mut seen = BTreeSet::new();
        for (place, rule) in rules.iter().enumerate() {
            check(place, rule)?;
            if !seen.insert(rule.id.as_str()) {
                return Err(Refusal::IdTwice { rule: place });
            }
        }
        Ok(Self(rules))
    }

    pub fn as_slice(&self) -> &[Rule] {
        &self.0
    }
}

impl TryFrom<Vec<Rule>> for Rules {
    type Error = Refusal;

    fn try_from(rules: Vec<Rule>) -> Result<Self, Refusal> {
        Self::new(rules)
    }
}

fn check(place: usize, rule: &Rule) -> Result<(), Refusal> {
    let is_id_byte = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    if !(1..=ID_LIMIT).contains(&rule.id.len()) || !rule.id.bytes().all(is_id_byte) {
        return Err(Refusal::Id { rule: place });
    }
    if rule.note.chars().count() > NOTE_LIMIT || rule.note.chars().any(char::is_control) {
        return Err(Refusal::Note { rule: place });
    }
    if let What::Ports { ports, .. } = &rule.what {
        if ports.is_empty() {
            return Err(Refusal::NoPorts { rule: place });
        }
        if ports.len() > RANGES_LIMIT {
            return Err(Refusal::TooManyRanges { rule: place });
        }
    }
    if let From::Only(networks) = &rule.from {
        if networks.is_empty() {
            return Err(Refusal::NoAddresses { rule: place });
        }
        check_networks(networks)?;
    }
    Ok(())
}

fn check_networks(networks: &BTreeSet<IpNet>) -> Result<(), Refusal> {
    if networks.len() > ADDRESSES_LIMIT {
        return Err(Refusal::TooManyAddresses);
    }
    match networks.iter().find(|network| is_mapped(network)) {
        Some(network) => Err(Refusal::MappedNetwork(*network)),
        None => Ok(()),
    }
}

fn is_mapped(network: &IpNet) -> bool {
    match network {
        IpNet::V4(_) => false,
        IpNet::V6(network) => {
            network.prefix_len() >= MAPPED_PREFIX && network.addr().to_ipv4_mapped().is_some()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ftp {
    pub passive: Option<PortRange>,
    pub helper: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Published {
    pub protocol: Protocol,
    pub port: NonZeroU16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub ssh: BTreeSet<NonZeroU16>,
    pub panel: BTreeSet<NonZeroU16>,
    pub nodes: BTreeSet<NonZeroU16>,
    pub ftp: Ftp,
    pub published: BTreeSet<Published>,
}

impl Server {
    fn published_ports(&self) -> Vec<(Protocol, Vec<PortRange>)> {
        let of = |protocol| {
            let published = self.published.iter();
            published
                .filter(|published| published.protocol == protocol)
                .map(|published| PortRange::one(published.port.get()))
                .collect()
        };
        [Protocol::Tcp, Protocol::Udp]
            .map(|protocol| (protocol, of(protocol)))
            .into()
    }

    pub fn ports(&self, service: Service) -> Vec<(Protocol, Vec<PortRange>)> {
        let found = |ports: &BTreeSet<NonZeroU16>| {
            let ports = ports.iter().map(|port| PortRange::one(port.get()));
            vec![(Protocol::Tcp, ports.collect())]
        };
        let fixed = |ports: &[u16]| ports.iter().copied().map(PortRange::one).collect();
        match service {
            Service::Ssh => found(&self.ssh),
            Service::Panel => found(&self.panel),
            Service::Nodes => found(&self.nodes),
            Service::Web => vec![
                (Protocol::Tcp, fixed(&WEB_TCP)),
                (Protocol::Udp, fixed(&WEB_UDP)),
            ],
            Service::Mail => vec![(Protocol::Tcp, fixed(&MAIL))],
            Service::Dns => vec![(Protocol::Tcp, fixed(&DNS)), (Protocol::Udp, fixed(&DNS))],
            Service::Ftp => {
                let mut ports = vec![PortRange::one(FTP_PORT)];
                ports.extend(self.ftp.passive);
                vec![(Protocol::Tcp, ports)]
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    rules: Rules,
    server: Server,
    always_from: BTreeSet<IpNet>,
    uplinks: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Saved")]
pub struct Version {
    rules: Rules,
    server: Server,
    always_from: BTreeSet<IpNet>,
    uplinks: BTreeSet<String>,
}

#[derive(Clone, Copy)]
pub(crate) enum Who<'a> {
    Everyone,
    Only(&'a BTreeSet<IpNet>),
}

pub(crate) struct Opening<'a> {
    pub protocol: Protocol,
    pub ports: Vec<PortRange>,
    pub who: Who<'a>,
}

impl TryFrom<Saved> for Version {
    type Error = Refusal;

    fn try_from(saved: Saved) -> Result<Self, Refusal> {
        Self::new(saved.rules, saved.server, saved.always_from, saved.uplinks)
    }
}

impl Version {
    pub fn new(
        rules: Rules,
        server: Server,
        always_from: BTreeSet<IpNet>,
        uplinks: BTreeSet<String>,
    ) -> Result<Self, Refusal> {
        check_networks(&always_from)?;
        if let Some(name) = uplinks.iter().find(|name| !is_interface(name)) {
            return Err(Refusal::Interface(name.clone()));
        }
        Ok(Self {
            rules,
            server,
            always_from,
            uplinks,
        })
    }

    pub fn rules(&self) -> &Rules {
        &self.rules
    }

    pub fn server(&self) -> &Server {
        &self.server
    }

    pub fn always_from(&self) -> &BTreeSet<IpNet> {
        &self.always_from
    }

    pub fn uplinks(&self) -> &BTreeSet<String> {
        &self.uplinks
    }

    pub(crate) fn openings(&self) -> Vec<Opening<'_>> {
        let mut openings = Vec::new();
        let mut open = |ports: Vec<(Protocol, Vec<PortRange>)>, who| {
            let filled = ports.into_iter().filter(|(_, ports)| !ports.is_empty());
            openings.extend(filled.map(|(protocol, ports)| Opening {
                protocol,
                ports,
                who,
            }));
        };
        open(self.server.published_ports(), Who::Everyone);
        if !self.always_from.is_empty() {
            for service in [Service::Ssh, Service::Panel] {
                open(self.server.ports(service), Who::Only(&self.always_from));
            }
        }
        for rule in &self.rules.0 {
            let ports = match &rule.what {
                What::Service(service) => self.server.ports(*service),
                What::Ports { protocol, ports } => vec![(*protocol, ports.clone())],
            };
            open(ports, rule.from.who());
        }
        let nodes = What::Service(Service::Nodes);
        if self.rules.0.iter().all(|rule| rule.what != nodes) {
            open(self.server.ports(Service::Nodes), Who::Everyone);
        }
        openings
    }

    pub(crate) fn followed_ftp(&self) -> impl Iterator<Item = Who<'_>> {
        self.rules
            .0
            .iter()
            .filter(|rule| self.server.ftp.helper && rule.what == What::Service(Service::Ftp))
            .map(|rule| rule.from.who())
    }
}

impl From {
    fn who(&self) -> Who<'_> {
        match self {
            Self::Everyone => Who::Everyone,
            Self::Only(networks) => Who::Only(networks),
        }
    }
}

impl Who<'_> {
    pub(crate) fn admits(self, address: IpAddr) -> bool {
        match self {
            Self::Everyone => true,
            Self::Only(networks) => networks.iter().any(|network| network.contains(&address)),
        }
    }
}

fn is_interface(name: &str) -> bool {
    let is_allowed =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'@' | b'-');
    (1..=INTERFACE_LIMIT).contains(&name.len()) && name.bytes().all(is_allowed)
}
