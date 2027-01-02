use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display, Formatter};
use std::net::IpAddr;
use std::num::NonZeroU16;
use std::ops::RangeInclusive;
use std::str::FromStr;

use ipnet::{IpNet, Ipv4Net, Ipv6Net};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::loaded::{INPUT, Unreadable, elements, objects};
use crate::refusal::Refusal;
use crate::rules::{NOTE_LIMIT, is_mapped};
use crate::table::{chain, set_of, widest};

pub const TABLE: &str = "keel_guard_blocks";
pub const ATTEMPTS: RangeInclusive<u32> = 3..=20;
pub const SPANS: [u32; 7] = [600, 1800, 3600, 21_600, 86_400, 604_800, 2_592_000];
pub const WIDEST_V4: u8 = 8;
pub const WIDEST_V6: u8 = 32;

const SITE: u8 = 64;
const SITE_MASK: &str = "ffff:ffff:ffff:ffff::";
const MARK: &str = "drawn_";
const BLOCKS_LIMIT: u32 = 65_536;
const UNKNOWN: &str = "-";

pub type Ports = BTreeMap<Service, BTreeSet<NonZeroU16>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Service {
    Ssh,
    Mail,
    Ftp,
}

impl Service {
    pub const EVERY: [Self; 3] = [Self::Ssh, Self::Mail, Self::Ftp];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ssh => "ssh",
            Self::Mail => "mail",
            Self::Ftp => "ftp",
        }
    }
}

impl Display for Service {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Service {
    type Err = Refusal;

    fn from_str(text: &str) -> Result<Self, Refusal> {
        let mut every = Self::EVERY.into_iter();
        every
            .find(|service| service.as_str() == text)
            .ok_or(Refusal::Service)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Asked")]
pub struct Settings {
    attempts: u32,
    window: u32,
    term: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    attempts: u32,
    window: u32,
    term: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            attempts: 5,
            window: 600,
            term: 3600,
        }
    }
}

impl TryFrom<Asked> for Settings {
    type Error = Refusal;

    fn try_from(asked: Asked) -> Result<Self, Refusal> {
        Self::new(asked.attempts, asked.window, asked.term)
    }
}

impl Settings {
    pub fn new(attempts: u32, window: u32, term: u32) -> Result<Self, Refusal> {
        if ATTEMPTS.contains(&attempts) && SPANS.contains(&window) && SPANS.contains(&term) {
            Ok(Self {
                attempts,
                window,
                term,
            })
        } else {
            Err(Refusal::Settings)
        }
    }

    pub fn attempts(self) -> u32 {
        self.attempts
    }

    pub fn window(self) -> u32 {
        self.window
    }

    pub fn term(self) -> u32 {
        self.term
    }
}

pub fn network_of(address: IpAddr) -> IpNet {
    match address.to_canonical() {
        IpAddr::V4(address) => Ipv4Net::from(address).into(),
        IpAddr::V6(address) => Ipv6Net::new_assert(address, SITE).trunc().into(),
    }
}

pub fn allowed_network(text: &str) -> Result<IpNet, Refusal> {
    let text = text.trim();
    if let Ok(address) = text.parse::<IpAddr>() {
        return Ok(network_of(address));
    }
    let network = text.parse::<IpNet>().map_err(|_| Refusal::NotNetwork)?;
    if is_mapped(&network) {
        return Err(Refusal::MappedNetwork(network));
    }
    let widest = match network {
        IpNet::V4(_) => WIDEST_V4,
        IpNet::V6(_) => WIDEST_V6,
    };
    if network.prefix_len() < widest {
        return Err(Refusal::TooWide(network));
    }
    if network.prefix_len() == network.max_prefix_len() {
        return Ok(network_of(network.addr()));
    }
    Ok(network.trunc())
}

pub fn allowed_note(note: &str) -> Result<String, Refusal> {
    let note = note.trim();
    if note.chars().count() > NOTE_LIMIT || note.chars().any(char::is_control) {
        return Err(Refusal::AllowedNote);
    }
    Ok(note.to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    pub service: Service,
    pub network: IpNet,
    pub left: u32,
    pub attempts: Option<u32>,
    pub since: u64,
    pub last: IpAddr,
}

impl Block {
    pub fn shown(&self) -> String {
        match self.network {
            IpNet::V4(network) => network.addr().to_string(),
            IpNet::V6(network) => network.to_string(),
        }
    }

    fn set(&self) -> String {
        set_name(self.service, &self.network)
    }

    fn element(&self) -> String {
        let attempts = self.attempts.map(|attempts| attempts.to_string());
        format!(
            "{} timeout {}s comment \"{} {} {}\"",
            self.network.network(),
            self.left.max(1),
            attempts.as_deref().unwrap_or(UNKNOWN),
            self.since,
            self.last
        )
    }

    pub fn added(&self) -> String {
        format!(
            "{}add element inet {TABLE} {} {{ {} }}\n",
            lifted(self.service, &self.network),
            self.set(),
            self.element()
        )
    }

    fn read(service: Service, element: &Value) -> Option<Self> {
        let element = &element["elem"];
        let address: IpAddr = element["val"].as_str()?.parse().ok()?;
        let left = u32::try_from(element["expires"].as_u64()?).ok()?;
        let comment = element["comment"].as_str().unwrap_or_default();
        let mut words = comment.split(' ');
        let attempts = words.next().and_then(|word| word.parse().ok());
        let since = words.next().and_then(|word| word.parse().ok());
        let last = words.next().and_then(|word| word.parse().ok());
        Some(Self {
            service,
            network: network_of(address),
            left,
            attempts,
            since: since.unwrap_or_default(),
            last: last.unwrap_or(address),
        })
    }
}

fn set_name(service: Service, network: &IpNet) -> String {
    let family = if network.addr().is_ipv4() { '4' } else { '6' };
    format!("{service}{family}")
}

pub fn lifted(service: Service, network: &IpNet) -> String {
    let set = set_name(service, network);
    let key = network.network();
    format!("destroy element inet {TABLE} {set} {{ {key} }}\n")
}

pub fn emptied(service: Service) -> String {
    format!("flush set inet {TABLE} {service}4\nflush set inet {TABLE} {service}6\n")
}

pub fn absent() -> String {
    format!("add table inet {TABLE}\ndelete table inet {TABLE}\n")
}

#[derive(Clone, Copy, Debug)]
pub struct Drawing<'a> {
    pub ports: &'a Ports,
    pub allowed: &'a BTreeSet<IpNet>,
    pub term: u32,
}

impl Drawing<'_> {
    pub fn is_in(&self, loaded: &Loaded) -> bool {
        loaded.mark.as_deref() == Some(self.mark().as_str()) && loaded.rules == self.rules().len()
    }

    pub fn text(&self, blocks: &[Block]) -> String {
        let kept: Vec<Block> = blocks
            .iter()
            .filter(|block| block.left > 0 && self.ports.contains_key(&block.service))
            .filter(|block| !contains(self.allowed, &block.network))
            .map(|block| Block {
                left: block.left.min(self.term),
                ..*block
            })
            .collect();
        format!(
            "{}table inet {TABLE} {{\n{}{}}}\n",
            absent(),
            chain(&self.mark(), &[]),
            self.body(&kept)
        )
    }

    fn mark(&self) -> String {
        let text = self.body(&[]);
        let mixed = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |mixed, byte| {
            (mixed ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        format!("{MARK}{mixed:016x}")
    }

    fn body(&self, blocks: &[Block]) -> String {
        let mut text = String::new();
        let (v4, v6): (Vec<IpNet>, Vec<IpNet>) = widest(self.allowed)
            .into_iter()
            .partition(|network| network.addr().is_ipv4());
        for (family, networks) in [("4", v4), ("6", v6)] {
            let options = "flags interval;\n        auto-merge;";
            text += &set(&format!("allowed{family}"), family, options, networks);
        }
        let options = format!(
            "flags timeout;\n        timeout {}s;\n        size {BLOCKS_LIMIT};",
            self.term
        );
        for service in Service::EVERY {
            for family in ["4", "6"] {
                let name = format!("{service}{family}");
                let blocks = blocks.iter().filter(|block| block.set() == name);
                text += &set(&name, family, &options, blocks.map(Block::element));
            }
        }
        let hook = "type filter hook input priority filter - 1; policy accept;";
        let mut lines = vec![hook.to_owned()];
        lines.extend(self.rules());
        text + &chain(INPUT, &lines)
    }

    fn rules(&self) -> Vec<String> {
        let mut rules = vec![
            "iif \"lo\" accept".to_owned(),
            "fib saddr type local accept".to_owned(),
            "ip saddr @allowed4 accept".to_owned(),
            "ip6 saddr @allowed6 accept".to_owned(),
        ];
        for (service, ports) in self.ports.iter().filter(|(_, ports)| !ports.is_empty()) {
            let ports = set_of(ports);
            rules.push(format!("tcp dport {ports} ip saddr @{service}4 drop"));
            rules.push(format!(
                "tcp dport {ports} ip6 saddr & {SITE_MASK} @{service}6 drop"
            ));
        }
        rules
    }
}

fn set(
    name: &str,
    family: &str,
    options: &str,
    elements: impl IntoIterator<Item = impl ToString>,
) -> String {
    let mut elements = elements.into_iter().peekable();
    let elements = match elements.peek() {
        Some(_) => format!("        elements = {}\n", set_of(elements)),
        None => String::new(),
    };
    format!(
        "    set {name} {{\n        type ipv{family}_addr;\n        {options}\n{elements}    }}\n"
    )
}

pub fn contains(allowed: &BTreeSet<IpNet>, network: &IpNet) -> bool {
    allowed.iter().any(|allowed| allowed.contains(network))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loaded {
    mark: Option<String>,
    rules: usize,
    pub blocks: Vec<Block>,
}

impl Loaded {
    pub fn is_whole(&self) -> bool {
        self.mark.is_some()
    }
}

pub fn read(listing: &str) -> Result<Loaded, Unreadable> {
    let objects = objects(listing)?;
    let ours = |kind: &'static str| {
        objects
            .iter()
            .filter(move |(found, about)| found == kind && about["table"] == TABLE)
            .map(|(_, about)| about)
    };
    let mut is_whole = ours("chain").any(|chain| chain["name"] == INPUT && chain["hook"] == INPUT);
    let mut blocks = Vec::new();
    for service in Service::EVERY {
        for family in ["4", "6"] {
            let name = format!("{service}{family}");
            let Some(set) = ours("set").find(|set| set["name"] == name.as_str()) else {
                is_whole = false;
                continue;
            };
            let found = elements(set).iter().map(|one| Block::read(service, one));
            for block in found {
                is_whole &= block.is_some();
                blocks.extend(block);
            }
        }
    }
    let mark = ours("chain")
        .filter_map(|chain| chain["name"].as_str())
        .find(|name| name.starts_with(MARK));
    Ok(Loaded {
        mark: mark.filter(|_| is_whole).map(str::to_owned),
        rules: ours("rule").filter(|rule| rule["chain"] == INPUT).count(),
        blocks,
    })
}
