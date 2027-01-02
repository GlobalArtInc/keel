use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::net::IpAddr;
use std::num::{NonZeroU16, NonZeroU32};

use ipnet::IpNet;
use serde::{Deserialize, Serialize};

use crate::rules::{FTP_PORT, PortRange, Version, Who};

pub const TABLE: &str = "keel_guard";
pub const VERSION_ID_LIMIT: usize = 32;

pub(crate) const VERSION_CHAIN: &str = "version_";
pub(crate) const TRIAL: &str = "trial";
pub(crate) const OPENED: &str = "opened4";
pub(crate) const OPENED_V6: &str = "opened6";

const ACCEPT: &str = "accept";
const TAKEN: &str = "goto taken";
const FOLLOWED_PORTS: &str = "1024-65535";
const UPLINKS: &str = "uplinks";
const FORMER_UPLINKS: &str = "former_uplinks";
const OPENING_FLAGS: &str = "tcp flags & (fin|syn|rst|ack)";

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Unwritable {
    #[error(
        "an id of a version is up to {} lowercase letters and digits",
        VERSION_ID_LIMIT
    )]
    VersionId,
    #[error("the grace ends before the trial, and the trial before a new connection is forgotten")]
    Times,
    #[error("the entry is a port of SSH, whose connections are never reset")]
    EntryIsSsh,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct VersionId(String);

impl TryFrom<String> for VersionId {
    type Error = Unwritable;

    fn try_from(text: String) -> Result<Self, Unwritable> {
        Self::new(text)
    }
}

impl VersionId {
    pub fn new(text: impl Into<String>) -> Result<Self, Unwritable> {
        let text = text.into();
        let is_allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
        if (1..=VERSION_ID_LIMIT).contains(&text.len()) && text.bytes().all(is_allowed) {
            Ok(Self(text))
        } else {
            Err(Unwritable::VersionId)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub address: IpAddr,
    pub port: NonZeroU16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Times {
    pub trial: NonZeroU32,
    pub grace: NonZeroU32,
    pub opened: NonZeroU32,
}

impl Default for Times {
    fn default() -> Self {
        const {
            Self {
                trial: NonZeroU32::new(120).unwrap(),
                grace: NonZeroU32::new(3).unwrap(),
                opened: NonZeroU32::new(600).unwrap(),
            }
        }
    }
}

pub struct Trial<'a> {
    pub id: &'a VersionId,
    pub old: Option<&'a Version>,
    pub new: &'a Version,
    pub entry: Option<Entry>,
    pub times: Times,
}

pub fn confirmed(id: &VersionId, version: &Version) -> String {
    let body = [
        helper(&[version]),
        uplinks_of(UPLINKS, version),
        input(id, ""),
        chain("now", &decisions(version, UPLINKS, ACCEPT)),
    ];
    table(&body.concat())
}

impl Trial<'_> {
    pub fn text(&self) -> Result<String, Unwritable> {
        let Times {
            trial,
            grace,
            opened,
        } = self.times;
        if grace >= trial || trial > opened {
            return Err(Unwritable::Times);
        }
        if let Some(entry) = self.entry
            && self.new.server().ssh.contains(&entry.port)
        {
            return Err(Unwritable::EntryIsSsh);
        }
        let versions: Vec<_> = self.old.into_iter().chain([self.new]).collect();
        let (former_uplinks, now) = match self.old {
            Some(old) => (
                uplinks_of(FORMER_UPLINKS, old),
                decisions(old, FORMER_UPLINKS, ACCEPT),
            ),
            None => (String::new(), vec![ACCEPT.to_owned()]),
        };
        let mut next = Vec::from_iter(self.entry.map(reset));
        next.extend(decisions(self.new, UPLINKS, TAKEN));
        let body = [
            helper(&versions),
            countdown(TRIAL, trial),
            countdown("grace", grace),
            opened_of(OPENED, "ipv4_addr", opened),
            opened_of(OPENED_V6, "ipv6_addr", opened),
            uplinks_of(UPLINKS, self.new),
            former_uplinks,
            input(self.id, "        meta nfproto @trial goto next\n"),
            chain("next", &next),
            chain("taken", &self.taken()),
            chain("now", &now),
        ];
        Ok(table(&body.concat()))
    }

    fn taken(&self) -> Vec<String> {
        let server = self.new.server();
        let ports: BTreeSet<NonZeroU16> = server
            .panel
            .iter()
            .chain(&server.ssh)
            .copied()
            .chain(self.entry.map(|entry| entry.port))
            .collect();
        let mut lines = Vec::new();
        if !ports.is_empty() {
            let ports = set_of(ports);
            for (family, set) in [("ip", OPENED), ("ip6", OPENED_V6)] {
                lines.push(format!(
                    "{OPENING_FLAGS} == syn tcp dport {ports} \
                     add @{set} {{ {family} saddr . tcp sport . tcp dport }}"
                ));
            }
        }
        lines.push(ACCEPT.to_owned());
        lines
    }
}

pub fn absent() -> String {
    format!("add table inet {TABLE}\ndelete table inet {TABLE}\n")
}

fn table(body: &str) -> String {
    format!("{}table inet {TABLE} {{\n{body}}}\n", absent())
}

fn helper(versions: &[&Version]) -> String {
    if versions
        .iter()
        .all(|version| version.followed_ftp().next().is_none())
    {
        return String::new();
    }
    "    ct helper ftp {\n        type \"ftp\" protocol tcp;\n    }\n".to_owned()
}

fn countdown(name: &str, seconds: NonZeroU32) -> String {
    format!(
        "    set {name} {{\n        type nf_proto;\n        flags timeout;\n        \
         elements = {{ ipv4 timeout {seconds}s, ipv6 timeout {seconds}s }}\n    }}\n"
    )
}

fn opened_of(name: &str, address: &str, seconds: NonZeroU32) -> String {
    format!(
        "    set {name} {{\n        type {address} . inet_service . inet_service;\n        \
         flags dynamic,timeout;\n        timeout {seconds}s;\n        size 65535;\n    }}\n"
    )
}

fn uplinks_of(set: &str, version: &Version) -> String {
    let uplinks = version.uplinks();
    let elements = if uplinks.is_empty() {
        String::new()
    } else {
        let names = set_of(uplinks.iter().map(|name| format!("\"{name}\"")));
        format!("        elements = {names}\n")
    };
    format!("    set {set} {{\n        type ifname;\n{elements}    }}\n")
}

fn input(id: &VersionId, trial: &str) -> String {
    let id = id.as_str();
    format!(
        r#"    chain {VERSION_CHAIN}{id} {{
    }}
    chain input {{
        type filter hook input priority filter; policy accept;
        iif "lo" accept
        meta l4proto != {{ tcp, udp }} accept
{trial}        goto now
    }}
"#
    )
}

pub(crate) fn chain(name: &str, lines: &[String]) -> String {
    let mut text = format!("    chain {name} {{\n");
    for line in lines {
        let _ = writeln!(text, "        {line}");
    }
    text + "    }\n"
}

fn reset(entry: Entry) -> String {
    let address = entry.address.to_canonical();
    let port = entry.port;
    let (family, set) = match address {
        IpAddr::V4(_) => ("ip", OPENED),
        IpAddr::V6(_) => ("ip6", OPENED_V6),
    };
    format!(
        "{family} saddr {address} tcp dport {port} {OPENING_FLAGS} != syn \
         {family} saddr . tcp sport . tcp dport != @{set} \
         meta nfproto != @grace reject with tcp reset"
    )
}

fn decisions(version: &Version, uplinks: &str, allow: &str) -> Vec<String> {
    let mut lines = vec![
        format!("meta iifkind \"bridge\" iifname != @{uplinks} {allow}"),
        "ct state established accept".to_owned(),
        "udp sport 67 udp dport 68 accept".to_owned(),
        "ip6 saddr fe80::/10 udp dport 546 accept".to_owned(),
    ];
    let followed: Vec<_> = version.followed_ftp().flat_map(sources).collect();
    if !followed.is_empty() {
        lines.push(format!(
            "ct state related ct helper \"ftp\" tcp dport {FOLLOWED_PORTS} accept"
        ));
    }
    for source in followed {
        lines.push(format!(
            "{source}tcp dport {FTP_PORT} ct helper set \"ftp\""
        ));
    }
    for opening in version.openings() {
        let protocol = opening.protocol.as_str();
        let ports = set_of(merged(opening.ports).into_iter().map(written));
        for source in sources(opening.who) {
            lines.push(format!("{source}{protocol} dport {ports} {allow}"));
        }
    }
    lines.push("drop".to_owned());
    lines
}

fn sources(who: Who<'_>) -> Vec<String> {
    let Who::Only(networks) = who else {
        return vec![String::new()];
    };
    let (v4, v6): (Vec<IpNet>, Vec<IpNet>) = widest(networks)
        .into_iter()
        .partition(|network| matches!(network, IpNet::V4(_)));
    [("ip", "ipv4", v4), ("ip6", "ipv6", v6)]
        .into_iter()
        .filter(|(_, _, networks)| !networks.is_empty())
        .map(|(family, whole, networks)| {
            if networks[0].prefix_len() == 0 {
                format!("meta nfproto {whole} ")
            } else {
                format!("{family} saddr {} ", set_of(networks))
            }
        })
        .collect()
}

pub(crate) fn widest(networks: &BTreeSet<IpNet>) -> Vec<IpNet> {
    let mut sorted: Vec<IpNet> = networks.iter().map(IpNet::trunc).collect();
    sorted.sort_unstable_by_key(|network| (network.network(), network.prefix_len()));
    let mut kept: Vec<IpNet> = Vec::with_capacity(sorted.len());
    for network in sorted {
        if !kept.last().is_some_and(|last| last.contains(&network)) {
            kept.push(network);
        }
    }
    kept
}

fn merged(mut ports: Vec<PortRange>) -> Vec<(u16, u16)> {
    ports.sort_unstable();
    let mut merged: Vec<(u16, u16)> = Vec::with_capacity(ports.len());
    for range in ports {
        match merged.last_mut() {
            Some((_, to)) if range.from() <= to.saturating_add(1) => *to = range.to().max(*to),
            _ => merged.push((range.from(), range.to())),
        }
    }
    merged
}

fn written((from, to): (u16, u16)) -> String {
    if from == to {
        from.to_string()
    } else {
        format!("{from}-{to}")
    }
}

pub(crate) fn set_of(elements: impl IntoIterator<Item = impl ToString>) -> String {
    let elements: Vec<_> = elements
        .into_iter()
        .map(|element| element.to_string())
        .collect();
    format!("{{ {} }}", elements.join(", "))
}
