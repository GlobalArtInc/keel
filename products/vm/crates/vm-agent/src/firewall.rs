use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::net::{IpAddr, Ipv6Addr};

use keel::prelude::*;
use keel::sdk::serde_json;
use sha2::{Digest, Sha256};

use crate::MachineId;
use crate::errors::{DAMAGED, EXISTS, IO};
use crate::mac::{Mac, asked_group};
use crate::policy::NodePolicy;
use crate::records::MachineRecord;

pub(crate) const TABLE: &str = "bridge keel_vm";

const PREFIX: &str = "keel";
const DIGITS_OF_THE_ID: usize = 10;
const DIGEST_BYTES: usize = 8;

const GUARD: &str = "guard";
const OWN: &str = "own";
const ITSELF: &str = "self";
const OUT: &str = "out";
const IN: &str = "in";
const PARTS: [&str; 5] = [GUARD, OWN, ITSELF, OUT, IN];
const LINKS: [(&str, &str); 3] = [("guards", GUARD), ("senders", OUT), ("receivers", IN)];
const REPORTING: &str = "reporting";
const REROUTING: &str = "rerouting";
const SPEAKING: &str = "speaking";
const DORMANT: &str = "dormant";

const BEFORE_CONNTRACK: i32 = -350;
const AFTER_CONNTRACK: i32 = 0;
const LAST: i32 = 350;

const IGMP: u8 = 2;
const TCP: u8 = 6;
const UDP: u8 = 17;
const GRE: u8 = 47;
const ESP: u8 = 50;
const AUTHENTICATION: u8 = 51;
const ICMPV6: u8 = 58;
const SCTP: u8 = 132;
const PLAIN_IN_A_FIRST_FRAGMENT: [u8; 6] = [TCP, UDP, GRE, ESP, ICMPV6, SCTP];
const LINK_LOCAL: &str = "fe80::/10";
const NEIGHBOUR: &str = "ip6 nexthdr 58 ip6 hoplimit 255 icmpv6 type";
const LATER_FRAGMENT_OF_V4: &str = "ip frag-off & 0x1fff != 0";
const LATER_FRAGMENT_OF_V6: &str = "frag frag-off != 0";
const REROUTING_IN_V4: [&str; 2] = [
    "icmp type redirect drop",
    "icmp type router-advertisement drop",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineRules {
    machine: MachineId,
    epoch: i64,
    interfaces: Vec<InterfaceRules>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterfaceRules {
    name: String,
    mac: Mac,
    bridge: String,
    vlan: Option<u16>,
    addresses: Vec<IpAddr>,
}

pub type Others<'a> = dyn Fn() -> Result<Vec<MachineRules>, AgentOpError> + 'a;

#[derive(Debug)]
struct Chain {
    name: String,
    owner: String,
    hook: Option<(&'static str, i32)>,
    rules: Vec<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Listing {
    nftables: Vec<Listed>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Listed {
    table: Option<ListedTable>,
    chain: Option<ListedChain>,
    rule: Option<ListedRule>,
    map: Option<ListedMap>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct ListedTable {
    #[serde(default)]
    flags: Value,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct ListedChain {
    name: String,
    hook: Option<String>,
    prio: Option<i32>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct ListedRule {
    chain: String,
    comment: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct ListedMap {
    name: String,
    #[serde(default)]
    elem: Vec<Value>,
}

#[derive(Debug, Default)]
pub(crate) struct Standing {
    dormant: bool,
    chains: BTreeMap<String, StandingChain>,
    links: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Debug, Default)]
struct StandingChain {
    hook: Option<(String, i32)>,
    rules: usize,
    mark: Option<String>,
}

pub fn interface_name(machine: MachineId, place: usize) -> String {
    format!("{}{place:x}", family_of(machine))
}

fn family_of(machine: MachineId) -> String {
    let id = machine.id().to_string();
    let tail = id.len().saturating_sub(DIGITS_OF_THE_ID);
    format!("{PREFIX}{}", id[tail..].to_ascii_lowercase())
}

impl MachineRules {
    pub fn of(record: &MachineRecord, policy: &NodePolicy) -> Result<Self, AgentOpError> {
        let damaged = |error: AgentOpError| AgentOpError::new(DAMAGED, error.detail());
        record.spec.valid().map_err(damaged)?;
        let machine = MachineId::from(record.id);
        let interfaces = record.spec.interfaces.iter().enumerate();
        let interfaces = interfaces.map(|(place, interface)| {
            policy.bridge(&interface.bridge, interface.vlan)?;
            let mac = Mac::of_card(&interface.mac)
                .ok_or_else(|| AgentOpError::new(DAMAGED, "the MAC is not one of a card"))?;
            Ok(InterfaceRules {
                name: interface_name(machine, place),
                mac,
                bridge: interface.bridge.clone(),
                vlan: interface.vlan,
                addresses: interface.addresses.clone(),
            })
        });
        Ok(Self {
            machine,
            epoch: record.epoch,
            interfaces: interfaces.collect::<Result<_, AgentOpError>>()?,
        })
    }

    pub fn machine(&self) -> MachineId {
        self.machine
    }

    pub fn epoch(&self) -> i64 {
        self.epoch
    }

    pub fn interfaces(&self) -> &[InterfaceRules] {
        &self.interfaces
    }

    pub(crate) fn bridges(&self) -> BTreeSet<&str> {
        let interfaces = self.interfaces.iter();
        interfaces
            .map(|interface| interface.bridge.as_str())
            .collect()
    }

    fn chains(&self) -> impl Iterator<Item = Chain> {
        self.interfaces.iter().flat_map(|interface| {
            let owner = format!("{} {}", self.machine.id(), self.epoch);
            interface.chains(&owner)
        })
    }

    fn names(&self) -> BTreeSet<&str> {
        let interfaces = self.interfaces.iter();
        interfaces
            .map(|interface| interface.name.as_str())
            .collect()
    }
}

impl InterfaceRules {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn mac(&self) -> Mac {
        self.mac
    }

    pub fn bridge(&self) -> &str {
        &self.bridge
    }

    pub fn vlan(&self) -> Option<u16> {
        self.vlan
    }

    pub fn addresses(&self) -> &[IpAddr] {
        &self.addresses
    }

    fn chains(&self, owner: &str) -> [Chain; 5] {
        [
            (GUARD, self.guard()),
            (OWN, self.own()),
            (ITSELF, self.itself()),
            (OUT, self.out()),
            (IN, self.inward()),
        ]
        .map(|(part, rules)| Chain {
            name: chain_of(&self.name, part),
            owner: owner.to_owned(),
            hook: None,
            rules,
        })
    }

    fn guard(&self) -> Vec<String> {
        let Self {
            name, mac, bridge, ..
        } = self;
        let port = match self.vlan {
            Some(vlan) => format!("meta ibrpvid {vlan} "),
            None => String::new(),
        };
        let to_own = format!("{port}jump {}", chain_of(name, OWN));
        let [redirect, router] = REROUTING_IN_V4.map(str::to_owned);
        vec![
            format!("meta ibrname != \"{bridge}\" drop"),
            format!("ether saddr != {mac} drop"),
            "ether type != { arp, ip, ip6 } drop".to_owned(),
            format!("{LATER_FRAGMENT_OF_V4} {to_own}"),
            format!("{LATER_FRAGMENT_OF_V6} {to_own}"),
            "udp sport 67 drop".to_owned(),
            "udp sport 547 drop".to_owned(),
            "udp dport 68 drop".to_owned(),
            "udp dport 546 drop".to_owned(),
            redirect,
            router,
            "tcp dport 25 drop".to_owned(),
            to_own,
            "drop".to_owned(),
        ]
    }

    fn own(&self) -> Vec<String> {
        let mac = self.mac;
        let mut rules = Vec::new();
        for address in self.v4() {
            let arp = "arp htype 1 arp ptype ip arp hlen 6 arp plen 4 arp operation";
            rules.extend([
                format!("ip saddr {address} meta l4proto != {IGMP} accept"),
                format!("{arp} request arp saddr ether {mac} arp saddr ip {address} accept"),
                format!("{arp} reply arp saddr ether {mac} arp saddr ip {address} accept"),
                format!("{arp} request arp saddr ether {mac} arp saddr ip 0.0.0.0 arp daddr ip {address} accept"),
            ]);
        }
        let names = self.names_in_v6();
        let itself = chain_of(&self.name, ITSELF);
        rules.extend(names.iter().flat_map(|address| {
            [
                format!("ip6 saddr {address} jump {itself}"),
                format!(
                    "ip6 saddr :: {NEIGHBOUR} nd-neighbor-solicit icmpv6 taddr {address} accept"
                ),
            ]
        }));
        if !names.is_empty() {
            rules.extend([
                format!("ip6 saddr :: {NEIGHBOUR} nd-router-solicit ip6 length 8 accept"),
                format!("jump {REPORTING}"),
            ]);
        }
        rules.push("drop".to_owned());
        rules
    }

    fn itself(&self) -> Vec<String> {
        let names = self.names_in_v6();
        let mut rules = Vec::new();
        if !names.is_empty() {
            let names_itself = |option: u8| {
                let [a, b, c, d, e, f] = self.mac.bytes();
                format!("0x{option:02x}01{a:02x}{b:02x}{c:02x}{d:02x}{e:02x}{f:02x}")
            };
            let (source, target) = (names_itself(1), names_itself(2));
            let (asks, answers) = ("nd-neighbor-solicit", "nd-neighbor-advert");
            rules.extend([
                format!("jump {SPEAKING}"),
                format!("jump {REPORTING}"),
                format!("{NEIGHBOUR} {asks} ip6 length 24 accept"),
                format!("{NEIGHBOUR} {asks} ip6 length 32 @th,192,64 {source} accept"),
                format!("{NEIGHBOUR} nd-router-solicit ip6 length 8 accept"),
                format!("{NEIGHBOUR} nd-router-solicit ip6 length 16 @th,64,64 {source} accept"),
            ]);
            rules.extend(names.iter().flat_map(|address| {
                let about = format!("{NEIGHBOUR} {answers} icmpv6 taddr {address}");
                [
                    format!("{about} ip6 length 24 accept"),
                    format!("{about} ip6 length 32 @th,192,64 {target} accept"),
                ]
            }));
        }
        rules.push("drop".to_owned());
        rules
    }

    fn out(&self) -> Vec<String> {
        vec!["accept".to_owned()]
    }

    fn inward(&self) -> Vec<String> {
        if self.addresses.is_empty() {
            return vec!["drop".to_owned()];
        }
        let names = self.names_in_v6();
        let mut heard = BTreeSet::from([self.mac, Mac::BROADCAST]);
        let mut kinds = Vec::new();
        if self.v4().next().is_some() {
            kinds.extend(["arp", "ip"]);
        }
        if !names.is_empty() {
            let asked = names.into_iter().map(asked_group);
            let everyone = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1);
            heard.extend(asked.chain([everyone]).map(Mac::of_group));
            kinds.push("ip6");
        }
        vec![
            format!("meta obrname != \"{}\" drop", self.bridge),
            format!("ether daddr != {} drop", set(heard.into_iter())),
            format!("ether type != {} drop", set(kinds.into_iter())),
            format!("jump {REROUTING}"),
            "accept".to_owned(),
        ]
    }

    fn v4(&self) -> impl Iterator<Item = IpAddr> {
        self.addresses.iter().copied().filter(IpAddr::is_ipv4)
    }

    fn names_in_v6(&self) -> Vec<Ipv6Addr> {
        let addresses = self.addresses.iter().filter_map(|address| match address {
            IpAddr::V6(address) => Some(*address),
            IpAddr::V4(_) => None,
        });
        let mut names: Vec<_> = addresses.collect();
        if !names.is_empty() {
            names.push(self.mac.link_local());
        }
        names
    }
}

impl ListedTable {
    fn is_dormant(&self) -> bool {
        let several = self.flags.as_array();
        self.flags == DORMANT || several.is_some_and(|flags| flags.contains(&json!(DORMANT)))
    }
}

impl Chain {
    fn mark(&self) -> String {
        let rules = self.rules.join("\n");
        let digest = Sha256::digest(format!("{}\n{}{rules}", self.owner, self.declaration()));
        let digits = digest.iter().take(DIGEST_BYTES);
        let digits: String = digits.map(|byte| format!("{byte:02x}")).collect();
        format!("{} {digits}", self.owner)
    }

    fn declaration(&self) -> String {
        let hook = self.hook.map_or_else(String::new, |(point, priority)| {
            format!("type filter hook {point} priority {priority}; policy accept; ")
        });
        format!("\tchain {} {{ {hook}}}\n", self.name)
    }

    fn body(&self) -> String {
        let rules = self.rules.join("\n\t\t");
        let (name, mark) = (&self.name, self.mark());
        format!("\tchain {name} {{\n\t\t{rules} comment \"{mark}\"\n\t}}\n")
    }
}

impl Standing {
    pub(crate) fn read(listing: &[u8]) -> Result<Self, AgentOpError> {
        let listing: Listing = serde_json::from_slice(listing)
            .map_err(|error| AgentOpError::new(IO, format!("the list of the rules: {error}")))?;
        let mut tables = listing.nftables.iter().filter_map(|of| of.table.as_ref());
        let mut standing = Self::default();
        if tables.any(ListedTable::is_dormant) {
            standing.dormant = true;
            return Ok(standing);
        }
        for listed in listing.nftables {
            if let Some(chain) = listed.chain {
                let known = standing.chains.entry(chain.name).or_default();
                known.hook = chain.hook.zip(chain.prio);
            }
            if let Some(rule) = listed.rule {
                let chain = standing.chains.entry(rule.chain).or_default();
                chain.rules += 1;
                chain.mark = rule.comment;
            }
            if let Some(map) = listed.map {
                let links = map.elem.iter().filter_map(link).collect();
                standing.links.insert(map.name, links);
            }
        }
        Ok(standing)
    }

    pub(crate) fn holds(&self, rules: &MachineRules) -> bool {
        self.holds_the_common()
            && rules.chains().all(|chain| self.holds_chain(&chain))
            && rules.names().iter().all(|name| self.links_to(name))
            && self.left_over(rules.machine, &rules.names()).is_empty()
    }

    fn holds_the_common(&self) -> bool {
        common().iter().all(|chain| self.holds_chain(chain))
    }

    fn holds_chain(&self, chain: &Chain) -> bool {
        self.chains.get(&chain.name).is_some_and(|known| {
            let hook = known
                .hook
                .as_ref()
                .map(|(point, prio)| (point.as_str(), *prio));
            hook == chain.hook
                && known.rules == chain.rules.len()
                && known.mark.as_ref() == Some(&chain.mark())
        })
    }

    fn links_to(&self, interface: &str) -> bool {
        LINKS.iter().all(|(map, part)| {
            let links = self.links.get(*map);
            links.and_then(|links| links.get(interface)) == Some(&chain_of(interface, part))
        })
    }

    fn owner(&self, interface: &str) -> Option<MachineId> {
        PARTS.iter().find_map(|part| {
            let mark = self.chains.get(&chain_of(interface, part))?.mark.as_ref()?;
            let id: Id = mark.split(' ').next()?.parse().ok()?;
            Some(MachineId::from(id))
        })
    }

    fn left_over(&self, machine: MachineId, wanted: &BTreeSet<&str>) -> BTreeSet<&str> {
        let family = family_of(machine);
        let of_chains = self.chains.keys().filter_map(|chain| {
            let (interface, part) = chain.rsplit_once('-')?;
            PARTS.contains(&part).then_some(interface)
        });
        let of_links = self.links.values().flat_map(BTreeMap::keys);
        of_chains
            .chain(of_links.map(String::as_str))
            .filter(|interface| interface.starts_with(&family) && !wanted.contains(interface))
            .filter(|interface| self.owner(interface).is_none_or(|owner| owner == machine))
            .collect()
    }
}

pub(crate) fn change(
    standing: &Standing,
    rules: &MachineRules,
    others: &Others<'_>,
) -> Result<String, AgentOpError> {
    let others = if standing.holds_the_common() {
        Vec::new()
    } else {
        others()?
    };
    let names = rules.names();
    let of_another = |name: &&str| {
        let owner = standing.owner(name);
        owner.is_some_and(|owner| owner != rules.machine)
            || others.iter().any(|other| other.names().contains(name))
    };
    if let Some(name) = names.iter().copied().find(|name| of_another(name)) {
        return Err(AgentOpError::new(
            EXISTS,
            format!("the interface {name} belongs to another machine of the node"),
        ));
    }
    let (mut machines, mut taken) = (vec![rules], names.clone());
    for other in &others {
        if other.names().is_disjoint(&taken) {
            taken.extend(other.names());
            machines.push(other);
        }
    }
    let chains = machines.iter().flat_map(|machine| machine.chains());
    let chains: Vec<Chain> = common().into_iter().chain(chains).collect();
    let mut script = String::new();
    if standing.dormant {
        script += &format!("delete table {TABLE}\n");
    }
    script += &format!("table {TABLE} {{\n");
    for (map, _) in LINKS {
        script += &format!("\tmap {map} {{ type ifname : verdict; }}\n");
    }
    script.extend(chains.iter().map(Chain::declaration));
    script += "}\n";
    for chain in &chains {
        script += &format!("flush chain {TABLE} {}\n", chain.name);
    }
    script += &format!("table {TABLE} {{\n");
    script.extend(chains.iter().map(Chain::body));
    script += "}\n";
    for name in machines.iter().flat_map(|machine| machine.names()) {
        for (map, part) in LINKS {
            let chain = chain_of(name, part);
            script += &format!("add element {TABLE} {map} {{ \"{name}\" : jump {chain} }}\n");
        }
    }
    script += &removal(standing, &standing.left_over(rules.machine, &names));
    Ok(script)
}

pub(crate) fn withdrawal(standing: &Standing, machine: MachineId) -> Option<String> {
    let script = removal(standing, &standing.left_over(machine, &BTreeSet::new()));
    (!script.is_empty()).then_some(script)
}

fn removal(standing: &Standing, interfaces: &BTreeSet<&str>) -> String {
    let mut script = String::new();
    for interface in interfaces {
        for (map, links) in &standing.links {
            if links.contains_key(*interface) {
                script += &format!("delete element {TABLE} {map} {{ \"{interface}\" }}\n");
            }
        }
        let chains = PARTS.map(|part| chain_of(interface, part));
        let chains = chains
            .iter()
            .filter(|name| standing.chains.contains_key(*name));
        for verb in ["flush", "delete"] {
            for chain in chains.clone() {
                script += &format!("{verb} chain {TABLE} {chain}\n");
            }
        }
    }
    script
}

fn common() -> [Chain; 7] {
    let reached = |name: &str, rules: &[&str]| Chain {
        name: name.to_owned(),
        owner: PREFIX.to_owned(),
        hook: None,
        rules: rules.iter().map(|rule| (*rule).to_owned()).collect(),
    };
    let chain = |name, point, priority, rules: &[&str]| Chain {
        hook: Some((point, priority)),
        ..reached(name, rules)
    };
    let known = format!("{{ {TCP}, {UDP}, {AUTHENTICATION}, {ICMPV6} }}");
    let plain = set(PLAIN_IN_A_FIRST_FRAGMENT.into_iter());
    let hiding = format!("frag frag-off 0 frag nexthdr != {plain} drop");
    let [redirect, router] = REROUTING_IN_V4;
    [
        chain(
            "guarding",
            "prerouting",
            BEFORE_CONNTRACK,
            &[
                &format!("iifname \"keel*\" {hiding}"),
                "iifname vmap @guards",
                "iifname \"keel*\" drop",
            ],
        ),
        chain(
            "unforwarded",
            "input",
            BEFORE_CONNTRACK,
            &["iifname \"keel*\" ether daddr 01:80:c2:00:00:00-01:80:c2:00:00:0f drop"],
        ),
        chain(
            "sending",
            "prerouting",
            AFTER_CONNTRACK,
            &["iifname vmap @senders", "iifname \"keel*\" drop"],
        ),
        chain(
            "receiving",
            "postrouting",
            LAST,
            &["oifname vmap @receivers", "oifname \"keel*\" drop"],
        ),
        reached(
            REPORTING,
            &[&format!(
                "ip6 saddr {{ ::, {LINK_LOCAL} }} icmpv6 type {{ mld-listener-report, mld-listener-done, mld2-listener-report }} accept"
            )],
        ),
        reached(
            SPEAKING,
            &[
                "icmpv6 type { destination-unreachable, packet-too-big, time-exceeded, parameter-problem, echo-request, echo-reply } accept",
                &format!("meta l4proto != {AUTHENTICATION} {LATER_FRAGMENT_OF_V6} accept"),
                "tcp dport != 25 accept",
                "udp dport != 546 accept",
                &format!("meta l4proto != {known} accept"),
            ],
        ),
        reached(
            REROUTING,
            &[
                &format!("{LATER_FRAGMENT_OF_V4} return"),
                redirect,
                router,
                "ether type != ip6 return",
                &hiding,
                &format!("{LATER_FRAGMENT_OF_V6} return"),
                "icmpv6 type != { nd-router-advert, nd-redirect } return",
                &format!("meta l4proto != {ICMPV6} return"),
                "drop",
            ],
        ),
    ]
}

fn chain_of(interface: &str, part: &str) -> String {
    format!("{interface}-{part}")
}

fn link(element: &Value) -> Option<(String, String)> {
    let interface = element.get(0)?.as_str()?;
    let chain = element.get(1)?.get("jump")?.get("target")?.as_str()?;
    Some((interface.to_owned(), chain.to_owned()))
}

fn set(members: impl Iterator<Item = impl Display>) -> String {
    let members: Vec<String> = members.map(|member| member.to_string()).collect();
    format!("{{ {} }}", members.join(", "))
}

#[cfg(all(test, feature = "testing"))]
pub(crate) mod tests {
    use super::*;
    use crate::scope::{Site, spec};

    const MACHINE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
    const OTHER: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA2";
    const TWIN: &str = "01BX5ZZKBKSV4RRFFQ69G5FA1Z";
    const EPOCH: i64 = 1_798_000_000_000;

    fn record(id: &str, epoch: i64, change: impl FnOnce(&mut Value)) -> MachineRecord {
        let mut spec = spec();
        change(&mut spec);
        let record = json!({
            "version": 1,
            "id": id,
            "epoch": epoch,
            "specRev": 1,
            "ownership": "owned",
            "spec": spec,
            "set": id,
            "retired": [],
        });
        serde_json::from_value(record).unwrap()
    }

    pub(crate) fn rules(id: &str, epoch: i64, change: impl FnOnce(&mut Value)) -> MachineRules {
        MachineRules::of(&record(id, epoch, change), &Site::new().policy()).unwrap()
    }

    fn one() -> MachineRules {
        rules(MACHINE, EPOCH, |_| {})
    }

    fn with_two(id: &str) -> MachineRules {
        rules(id, EPOCH, |spec| {
            let mut second = spec["interfaces"][0].clone();
            second["mac"] = json!("52:54:00:aa:00:02");
            second["vlan"] = Value::Null;
            second["addresses"] = json!(["192.0.2.11"]);
            spec["interfaces"].as_array_mut().unwrap().push(second);
        })
    }

    fn with(addresses: Value) -> InterfaceRules {
        let rules = rules(MACHINE, EPOCH, |spec| {
            spec["interfaces"][0]["addresses"] = addresses;
        });
        rules.interfaces[0].clone()
    }

    fn alone() -> Result<Vec<MachineRules>, AgentOpError> {
        Ok(Vec::new())
    }

    fn nobody_is_asked() -> Result<Vec<MachineRules>, AgentOpError> {
        panic!("the rules of the others stand")
    }

    fn listed(machines: &[&MachineRules]) -> Value {
        let mut objects = vec![json!({ "metainfo": { "json_schema_version": 1 } })];
        let chains = machines.iter().flat_map(|rules| rules.chains());
        for chain in common().into_iter().chain(chains) {
            let (name, last) = (&chain.name, chain.rules.len() - 1);
            let mut declared = json!({ "family": "bridge", "table": "keel_vm", "name": name });
            if let Some((point, priority)) = chain.hook {
                declared["hook"] = json!(point);
                declared["prio"] = json!(priority);
                declared["policy"] = json!("accept");
            }
            objects.push(json!({ "chain": declared }));
            for place in 0..=last {
                let mut rule = json!({ "chain": name, "expr": [] });
                if place == last {
                    rule["comment"] = json!(chain.mark());
                }
                objects.push(json!({ "rule": rule }));
            }
        }
        for (map, part) in LINKS {
            let names = machines.iter().flat_map(|rules| rules.names());
            let elements: Vec<Value> = names
                .map(|name| json!([name, { "jump": { "target": chain_of(name, part) } }]))
                .collect();
            objects.push(json!({ "map": { "name": map, "map": "verdict", "elem": elements } }));
        }
        json!({ "nftables": objects })
    }

    fn standing(listing: &Value) -> Standing {
        Standing::read(listing.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn the_rules_of_a_machine_are_these() {
        let script = change(&Standing::default(), &one(), &alone).unwrap();
        assert_eq!(script, include_str!("firewall.nft"));
    }

    #[test]
    fn each_interface_has_chains_of_its_own_and_an_address_opens_only_its_family() {
        let two = with_two(MACHINE);
        let [first, second] = [&two.interfaces[0], &two.interfaces[1]];
        assert_eq!(first.chains("x")[1].rules, one().interfaces[0].own());
        assert_eq!(first.chains("x")[2].rules, one().interfaces[0].itself());
        let all = second
            .chains("x")
            .map(|chain| chain.rules.join("\n"))
            .join("\n");
        for foreign in [
            "aa:00:01",
            "192.0.2.10 ",
            "2001:db8",
            "ip6 saddr",
            "ibrpvid",
            first.name(),
        ] {
            assert!(!all.contains(foreign), "{foreign}");
        }
        let names = [first.name(), second.name()];
        assert_eq!(names, ["keelffq69g5fa10", "keelffq69g5fa11"]);
        let last = interface_name(two.machine(), 15);
        assert_eq!(last.len(), 15);

        let v6 = with(json!(["2001:db8::10"]));
        assert!(
            v6.own()
                .iter()
                .all(|rule| !rule.contains("arp") && !rule.contains("ip saddr"))
        );
        for (heard, kinds) in [(&v6, "{ ip6 }"), (second, "{ arp, ip }")] {
            let heard = heard.inward();
            assert!(heard.contains(&format!("ether type != {kinds} drop")));
            assert!(heard.ends_with(&["jump rerouting".to_owned(), "accept".to_owned()]));
        }
        let bare = with(json!([]));
        assert_eq!(
            (bare.own(), bare.inward()),
            (vec!["drop".to_owned()], vec!["drop".to_owned()])
        );
    }

    #[test]
    fn an_interface_has_three_unnamed_sets_however_many_addresses_it_has() {
        let v4 = ["192.0.2.10", "192.0.2.11", "192.0.2.12"];
        let v6 = ["2001:db8::10", "2001:db8::11", "2001:db8::12"];
        let many = with(json!([v4, v6].concat()));
        let rules = many.chains("x").into_iter().flat_map(|chain| chain.rules);
        assert_eq!(rules.filter(|rule| rule.contains('{')).count(), 3);
    }

    #[test]
    fn a_record_the_node_would_not_take_gives_no_rules() {
        let policy = Site::new().policy();
        let quote = "br0\" accept; drop comment \"";
        for (field, value, key) in [
            ("mac", json!("52:54:00:aa:00:01 accept"), DAMAGED),
            ("mac", json!("ff:ff:ff:ff:ff:ff"), DAMAGED),
            ("addresses", json!(["fe80::1"]), DAMAGED),
            ("bridge", json!("br9"), crate::errors::POLICY),
            ("vlan", json!(121), crate::errors::POLICY),
        ] {
            let record = record(MACHINE, EPOCH, |spec| {
                spec["interfaces"][0][field] = value.clone()
            });
            let refused = MachineRules::of(&record, &policy).unwrap_err();
            assert_eq!(refused.key(), key, "{field} {value}");
        }
        let record = record(MACHINE, EPOCH, |spec| {
            spec["interfaces"][0]["bridge"] = json!(quote)
        });
        assert!(MachineRules::of(&record, &policy).is_err());
    }

    #[test]
    fn rules_hold_only_whole_and_of_the_same_epoch() {
        let (one, other) = (one(), rules(OTHER, EPOCH, |_| {}));
        let whole = listed(&[&one, &other]);
        assert!(standing(&whole).holds(&one) && standing(&whole).holds(&other));
        assert!(!standing(&whole).holds(&rules(MACHINE, EPOCH + 1, |_| {})));
        assert!(!standing(&whole).holds(&with_two(MACHINE)));
        assert!(!standing(&listed(&[&with_two(MACHINE)])).holds(&one));
        assert!(!standing(&listed(&[&other])).holds(&one));
        assert!(!Standing::default().holds(&one));
        let objects = whole["nftables"].as_array().unwrap().len();
        let of_other = |object: &Value| object.to_string().contains("keelffq69g5fa20-");
        for place in 1..objects {
            let object = &whole["nftables"][place];
            if of_other(object) && object.get("map").is_none() || object.get("chain").is_some() {
                continue;
            }
            let mut lost = whole.clone();
            lost["nftables"].as_array_mut().unwrap().remove(place);
            assert!(!standing(&lost).holds(&one), "{object}");
        }
        for flags in [json!("dormant"), json!(["dormant", "persist"])] {
            let mut asleep = whole.clone();
            let table = json!({ "table": { "name": "keel_vm", "flags": flags } });
            asleep["nftables"].as_array_mut().unwrap().insert(1, table);
            assert!(!standing(&asleep).holds(&one), "{flags}");
        }
        for (field, value) in [("prio", json!(0)), ("hook", json!("forward"))] {
            let mut moved = whole.clone();
            moved["nftables"][1]["chain"][field] = value;
            assert!(!standing(&moved).holds(&one), "{field}");
        }
        assert!(Standing::read(b"{\"nftables\":").is_err());
    }

    #[test]
    fn a_change_takes_away_the_interfaces_the_machine_no_longer_has_and_nobody_elses() {
        let other = rules(OTHER, EPOCH, |_| {});
        let before = standing(&listed(&[&with_two(MACHINE), &other]));
        let gone = "delete element bridge keel_vm guards { \"keelffq69g5fa11\" }\n";
        let script = change(&before, &one(), &nobody_is_asked).unwrap();
        assert!(script.contains(gone));
        assert!(!script.contains("delete chain bridge keel_vm keelffq69g5fa10"));
        assert!(!script.contains("keelffq69g5fa2"));

        let removal = withdrawal(&before, one().machine).unwrap();
        assert!(!removal.contains("keelffq69g5fa2") && !removal.contains("table"));
        assert_eq!(removal.matches("delete element").count(), 6);
        assert_eq!(removal.matches("flush chain").count(), 10);
        assert_eq!(removal.matches("delete chain").count(), 10);
        assert_eq!(
            withdrawal(&standing(&listed(&[&other])), one().machine),
            None
        );
    }

    #[test]
    fn a_change_that_puts_up_the_common_chains_puts_up_the_rules_of_every_machine() {
        let (one, other) = (one(), rules(OTHER, EPOCH, |_| {}));
        let others = || Ok(vec![other.clone()]);
        let mut open = listed(&[&one, &other]);
        let guarding = json!("guarding");
        let objects = open["nftables"].as_array_mut().unwrap();
        objects.retain(|object| object["rule"]["chain"] != guarding);
        let mut asleep = listed(&[&one, &other]);
        asleep["nftables"][0] = json!({ "table": { "name": "keel_vm", "flags": "dormant" } });
        for (before, begins) in [
            (Standing::default(), "table bridge keel_vm {\n"),
            (standing(&open), "table bridge keel_vm {\n"),
            (
                standing(&asleep),
                "delete table bridge keel_vm\ntable bridge keel_vm {\n",
            ),
        ] {
            let script = change(&before, &one, &others).unwrap();
            assert!(script.starts_with(begins), "{script}");
            for chain in one.chains().chain(other.chains()) {
                assert_eq!(script.matches(&chain.body()).count(), 1, "{}", chain.name);
            }
            assert_eq!(script.matches("add element").count(), 6);
            let broken = || Err(AgentOpError::new(IO, "the records are not read"));
            assert_eq!(change(&before, &one, &broken).unwrap_err().key(), IO);
        }
    }

    #[test]
    fn two_machines_with_the_same_interface_name_do_not_share_it() {
        let twin: Id = TWIN.parse().unwrap();
        let mut ours = one();
        ours.machine = MachineId::from(twin);
        let taken = standing(&listed(&[&one()]));
        let refused = change(&taken, &ours, &nobody_is_asked).unwrap_err();
        assert_eq!(refused.key(), EXISTS);
        let lost = change(&Standing::default(), &ours, &|| Ok(vec![one()]));
        assert_eq!(lost.unwrap_err().key(), EXISTS);
        let both = || Ok(vec![one(), ours.clone()]);
        let other = rules(OTHER, EPOCH, |_| {});
        let script = change(&Standing::default(), &other, &both).unwrap();
        assert!(script.contains(MACHINE) && !script.contains(TWIN));
        assert!(!taken.left_over(one().machine, &BTreeSet::new()).is_empty());
    }
}
