use std::collections::BTreeSet;

use ipnet::IpNet;
use keel::prelude::*;
use keel_guard_agent::Listener;
use keel_guard_rules::rules::{From as Sources, PortRange, Protocol, Rule, Service, What};

use super::access::{digest, id_of, shown};
use super::refusal;
use super::spans::{
    Ports, holds, is_published, is_within, meets, port_of, ports_of, published, text_of,
};
use super::words::Words;
use crate::ops::Seen;

const NAMES: &str = "guard.service";
const OPEN_TO: &str = "guard.port.open_to";
const MARKS: &str = "guard.port.mark";
const BROKEN: &str = "guard.refused.broken";
const CONTAINER: &str = "container-";
const OVERLAPS: &str = "guard.error.overlaps";
const KNOWN: [(u16, &str); 5] = [
    (3306, "mariadb"),
    (5432, "postgresql"),
    (6379, "redis"),
    (11211, "memcached"),
    (27017, "mongodb"),
];
pub(super) static NODES: What = What::Service(Service::Nodes);
const DHCP: &str = "dhcp";
const DHCP_CLIENTS: [&str; 4] = ["systemd-networkd", "dhclient", "dhcpcd", "NetworkManager"];
const LLMNR: &str = "llmnr";
const NAMED: [(Protocol, u16, &str); 4] = [
    (Protocol::Udp, 68, DHCP),
    (Protocol::Udp, 546, DHCP),
    (Protocol::Tcp, 5355, LLMNR),
    (Protocol::Udp, 5355, LLMNR),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardReach")]
pub(super) enum Reach {
    Everyone,
    Addresses,
    Server,
    Container,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardMark")]
pub(super) enum Mark {
    Container,
    Silent,
    Loopback,
    OwnRequest,
    Dhcp,
    Database,
    Nodes,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "GuardPort",
    rename_all = "camelCase"
)]
pub(super) struct Row {
    id: String,
    service: Option<&'static str>,
    name: String,
    ports: String,
    opens: String,
    program: String,
    #[serde(flatten)]
    access: Access,
    own: Option<Own>,
    overlaps: Vec<String>,
    mark: Option<Mark>,
    mark_text: Option<String>,
    note: String,
    revision: String,
    is_rule: bool,
    is_loopback_only: bool,
    is_offered: bool,
    is_always_open: bool,
    can_edit: bool,
    can_close: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "GuardAccess",
    rename_all = "camelCase"
)]
pub(super) struct Access {
    open_to: Reach,
    open_text: String,
    addresses: Vec<String>,
    always_from: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "GuardOwn",
    rename_all = "camelCase"
)]
struct Own {
    open_to: Reach,
    addresses: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "GuardMove",
    rename_all = "camelCase"
)]
pub(super) struct Move {
    id: String,
    service: Option<&'static str>,
    name: String,
    before: Access,
    after: Access,
}

pub(super) struct Line<'a> {
    pub(super) id: String,
    what: What,
    service: Option<&'static str>,
    ports: Ports,
    rule: Option<&'a Rule>,
    listeners: Vec<&'a Listener>,
    is_container: bool,
}

enum Source<'a> {
    Rule(&'a Rule),
    Always(&'a BTreeSet<IpNet>),
    Container,
    Nodes,
}

struct Opening<'a> {
    ports: Ports,
    source: Source<'a>,
}

struct Reached<'a> {
    open_to: Reach,
    addresses: BTreeSet<&'a IpNet>,
    always_from: BTreeSet<&'a IpNet>,
}

pub(super) struct Table<'a> {
    seen: &'a Seen,
    words: &'a Words,
    openings: Option<Vec<Opening<'a>>>,
    pub(super) lines: Vec<Line<'a>>,
}

pub(super) fn in_force(seen: &Seen) -> Result<Option<&[Rule]>> {
    let rules = match &seen.trial {
        Some(trial) => trial.rules.as_ref(),
        None if seen.is_on => seen.rules.as_ref(),
        None => return Ok(None),
    };
    match rules {
        Some(rules) => Ok(Some(rules.as_slice())),
        None => Err(unreadable(seen)),
    }
}

pub(super) fn unreadable(seen: &Seen) -> KeelError {
    let told = seen.problems.iter().find(|told| told.key == BROKEN);
    let params = told.and_then(|told| told.params.as_object().cloned());
    refusal::refused(BROKEN, params.unwrap_or_default())
}

pub(super) fn revision(rule: Option<&Rule>) -> String {
    digest(&json!(rule))
}

pub(super) fn is_apart<'a>(
    seen: &Seen,
    words: &Words,
    what: &What,
    others: impl IntoIterator<Item = &'a What>,
) -> Result<()> {
    let own = ports_of(seen, what);
    let nodes = Some(&NODES).filter(|nodes| *nodes != what);
    let mut others = others.into_iter().chain(nodes);
    match others.find(|other| meets(&own, &ports_of(seen, other))) {
        None => Ok(()),
        Some(other) => Err(KeelError::conflict(OVERLAPS)
            .param("name", name(seen, words, what))
            .param("other", name(seen, words, other))),
    }
}

impl<'a> Table<'a> {
    pub(super) fn new(seen: &'a Seen, words: &'a Words, rules: Option<&'a [Rule]>) -> Self {
        Self {
            seen,
            words,
            openings: rules.map(|rules| openings(seen, rules)),
            lines: lines(seen, rules.unwrap_or_default()),
        }
    }

    pub(super) fn rows(&self) -> Vec<Row> {
        self.lines.iter().map(|line| self.row(line)).collect()
    }

    pub(super) fn offered(&self) -> impl Iterator<Item = &Line<'a>> {
        self.lines.iter().filter(|line| self.is_offered(line))
    }

    pub(super) fn opened_by_turning_off(&self) -> Vec<String> {
        let is_closed = |listener: &Listener| {
            let is_heard = !listener.address.is_loopback() && !is_published(listener);
            is_heard && !self.is_open(listener)
        };
        let closed = self.lines.iter().filter(|line| {
            let mut listeners = line.listeners.iter();
            !line.is_own_request() && !line.is_dhcp() && listeners.any(|one| is_closed(one))
        });
        closed.map(|line| self.name(line)).collect()
    }

    pub(super) fn moves_to(&self, after: &Table<'_>) -> Vec<Move> {
        let mut told = BTreeSet::new();
        let every = after.lines.iter().chain(&self.lines);
        every
            .filter(|line| !line.is_own_request() && !line.is_dhcp())
            .filter(|line| told.insert(line.id.as_str()))
            .filter_map(|line| {
                let (from, before) = self.side(line);
                let (to, after) = after.side(line);
                let is_changed = self.openings.is_some() && from != to;
                (is_changed || before != after).then(|| Move {
                    id: line.id.clone(),
                    service: line.service,
                    name: self.name(line),
                    before,
                    after,
                })
            })
            .collect()
    }

    fn side(&self, line: &Line<'_>) -> (Option<&Sources>, Access) {
        match self.lines.iter().find(|one| one.id == line.id) {
            Some(own) => (own.rule.map(|rule| &rule.from), self.access(own)),
            None => (None, self.access(&line.without_rule())),
        }
    }

    pub(super) fn name(&self, line: &Line<'_>) -> String {
        name(self.seen, self.words, &line.what)
    }

    fn row(&self, line: &Line<'_>) -> Row {
        let heard: Ports = line
            .listeners
            .iter()
            .filter_map(|one| port_of(one))
            .collect();
        let is_service = matches!(line.what, What::Service(_));
        let listed = if is_service && !heard.is_empty() {
            &heard
        } else {
            &line.ports
        };
        let programs = line.listeners.iter();
        let programs: BTreeSet<&str> = programs.filter_map(|one| one.program.as_deref()).collect();
        let mark = self.mark(line);
        let mark_text =
            mark.map(|mark| self.words.say(&format!("{MARKS}.{}", mark.id()), json!({})));
        let is_settled = self.seen.is_on && self.seen.trial.is_none() && is_changeable(self.seen);
        let is_always_open = line.what == NODES;
        let (is_overlapped, overlaps) = self.overlaps(line);
        Row {
            id: line.id.clone(),
            service: line.service,
            name: self.name(line),
            ports: text_of(listed, !is_service),
            opens: text_of(&line.ports, !is_service),
            program: Vec::from_iter(programs).join(", "),
            access: self.access(line),
            own: line.rule.map(Own::from),
            overlaps,
            mark,
            mark_text,
            note: line.rule.map(|rule| rule.note.clone()).unwrap_or_default(),
            revision: revision(line.rule),
            is_rule: line.rule.is_some(),
            is_loopback_only: line.is_loopback_only(),
            is_offered: self.is_offered(line),
            is_always_open,
            can_edit: is_settled && !line.is_container && !line.is_dhcp() && !is_overlapped,
            can_close: is_settled && line.rule.is_some() && !is_always_open,
        }
    }

    fn overlaps(&self, line: &Line<'_>) -> (bool, Vec<String>) {
        let mut names = BTreeSet::new();
        let mut is_overlapped = false;
        for opening in self.openings.iter().flatten() {
            if line.is_container || !meets(&opening.ports, &line.ports) {
                continue;
            }
            match opening.source {
                Source::Rule(rule) if line.rule != Some(rule) => {
                    is_overlapped = true;
                    names.insert(name(self.seen, self.words, &rule.what));
                }
                Source::Nodes if line.what != NODES => {
                    is_overlapped = true;
                    names.insert(name(self.seen, self.words, &NODES));
                }
                Source::Container => {
                    names.insert(named(self.words, &opening.ports));
                }
                Source::Rule(_) | Source::Always(_) | Source::Nodes => {}
            }
        }
        (is_overlapped, Vec::from_iter(names))
    }

    fn is_offered(&self, line: &Line<'_>) -> bool {
        let is_reached = !line.is_loopback_only() && !line.is_container;
        self.openings.is_none() && is_reached && !line.is_own_request() && !line.is_dhcp()
    }

    fn is_open(&self, listener: &Listener) -> bool {
        let openings = self.openings.as_deref();
        openings.is_none_or(|openings| {
            let port = port_of(listener).into_iter().collect::<Ports>();
            Reached::at(openings, &port).open_to == Reach::Everyone
        })
    }

    fn access(&self, line: &Line<'_>) -> Access {
        let is_quiet = line.rule.is_none() && line.is_loopback_only();
        let reached = match &self.openings {
            _ if line.is_container => Reached::only(Reach::Container),
            _ if is_quiet => Reached::only(Reach::Server),
            Some(openings) if !line.is_dhcp() => Reached::at(openings, &line.ports),
            _ => Reached::only(Reach::Everyone),
        };
        let count = reached.addresses.union(&reached.always_from).count();
        let open_text = format!("{OPEN_TO}.{}", reached.open_to.id());
        let text = |networks: BTreeSet<&IpNet>| -> Vec<String> {
            networks.into_iter().map(shown).collect()
        };
        Access {
            open_to: reached.open_to,
            open_text: self.words.say(&open_text, json!({ "count": count })),
            addresses: text(reached.addresses),
            always_from: text(reached.always_from),
        }
    }

    fn mark(&self, line: &Line<'_>) -> Option<Mark> {
        let is_open_base = |one: &Listener| {
            !one.address.is_loopback() && alone(one).is_some_and(|what| is_database(&what))
        };
        let mut listeners = line.listeners.iter();
        let is_kept_for_nodes =
            line.what == NODES && line.listeners.iter().any(|one| self.is_open(one));
        if line.is_container {
            Some(Mark::Container)
        } else if line.listeners.is_empty() {
            Some(Mark::Silent)
        } else if line.is_loopback_only() {
            Some(Mark::Loopback)
        } else if line.is_dhcp() {
            Some(Mark::Dhcp)
        } else if line.is_own_request() {
            Some(Mark::OwnRequest)
        } else if is_kept_for_nodes {
            Some(Mark::Nodes)
        } else if listeners.any(|one| is_open_base(one) && self.is_open(one)) {
            Some(Mark::Database)
        } else {
            None
        }
    }
}

impl<'a> Reached<'a> {
    fn only(open_to: Reach) -> Self {
        Self {
            open_to,
            addresses: BTreeSet::new(),
            always_from: BTreeSet::new(),
        }
    }

    fn at(openings: &[Opening<'a>], ports: &[(Protocol, PortRange)]) -> Self {
        let mut reached = Self::only(Reach::Server);
        let mut is_everyone = false;
        for opening in openings.iter().filter(|one| meets(&one.ports, ports)) {
            match opening.source {
                Source::Container | Source::Nodes => is_everyone = true,
                Source::Always(networks) => reached.always_from.extend(networks),
                Source::Rule(rule) => match &rule.from {
                    Sources::Everyone => is_everyone = true,
                    Sources::Only(networks) => reached.addresses.extend(networks),
                },
            }
        }
        if is_everyone {
            reached.open_to = Reach::Everyone;
            reached.addresses.clear();
        } else if !reached.addresses.is_empty() || !reached.always_from.is_empty() {
            reached.open_to = Reach::Addresses;
        }
        reached
    }
}

impl From<&Rule> for Own {
    fn from(rule: &Rule) -> Self {
        match &rule.from {
            Sources::Everyone => Self {
                open_to: Reach::Everyone,
                addresses: Vec::new(),
            },
            Sources::Only(networks) => Self {
                open_to: Reach::Addresses,
                addresses: networks.iter().map(shown).collect(),
            },
        }
    }
}

impl<'a> Line<'a> {
    fn new(seen: &'a Seen, id: String, what: What, rule: Option<&'a Rule>) -> Self {
        let ports = ports_of(seen, &what);
        let service = known(seen, &what);
        let is_container = rule.is_some() && is_within(&ports, &published(seen));
        let listeners = seen.listeners.iter();
        let listeners = listeners
            .filter(|one| holds(&ports, one) && (is_container || !is_published(one)))
            .collect();
        Self {
            id,
            what,
            service,
            ports,
            rule,
            listeners,
            is_container,
        }
    }

    fn without_rule(&self) -> Self {
        Self {
            id: self.id.clone(),
            what: self.what.clone(),
            service: self.service,
            ports: self.ports.clone(),
            rule: None,
            listeners: self.listeners.clone(),
            is_container: self.is_container,
        }
    }

    fn is_loopback_only(&self) -> bool {
        let mut listeners = self.listeners.iter();
        !self.listeners.is_empty() && listeners.all(|one| one.address.is_loopback())
    }

    fn is_own_request(&self) -> bool {
        let mut listeners = self.listeners.iter();
        self.rule.is_none() && !self.listeners.is_empty() && listeners.all(|one| one.is_own_request)
    }

    fn is_dhcp(&self) -> bool {
        self.service == Some(DHCP)
    }

    fn place(&self) -> (usize, u16, Protocol) {
        let rank = match &self.what {
            What::Service(service) => Service::EVERY.iter().position(|one| one == service),
            What::Ports { .. } => None,
        };
        let first = self.ports.first();
        let (port, protocol) = first.map_or((0, Protocol::Tcp), |(protocol, range)| {
            (range.from(), *protocol)
        });
        (rank.unwrap_or(Service::EVERY.len()), port, protocol)
    }
}

impl Reach {
    fn id(self) -> &'static str {
        match self {
            Self::Everyone => "everyone",
            Self::Addresses => "addresses",
            Self::Server => "server",
            Self::Container => "container",
        }
    }
}

impl Mark {
    fn id(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::Silent => "silent",
            Self::Loopback => "loopback",
            Self::OwnRequest => "own_request",
            Self::Dhcp => "dhcp",
            Self::Database => "database",
            Self::Nodes => "nodes",
        }
    }
}

pub(super) fn name(seen: &Seen, words: &Words, what: &What) -> String {
    let said = |service: &str| words.say(&format!("{NAMES}.{service}"), json!({}));
    match (known(seen, what), what) {
        (Some(LLMNR), What::Ports { protocol, .. }) => {
            format!("{} ({})", said(LLMNR), protocol.as_str().to_uppercase())
        }
        (Some(service), _) => said(service),
        (None, What::Service(service)) => service.as_str().to_owned(),
        (None, What::Ports { protocol, ports }) => {
            let ports: Ports = ports.iter().map(|range| (*protocol, *range)).collect();
            named(words, &ports)
        }
    }
}

fn named(words: &Words, ports: &[(Protocol, PortRange)]) -> String {
    let port = text_of(ports, true);
    words.say(&format!("{NAMES}.port"), json!({ "port": port }))
}

fn is_changeable(seen: &Seen) -> bool {
    seen.is_manageable && seen.is_proven && seen.conflict.is_empty()
}

fn known(seen: &Seen, what: &What) -> Option<&'static str> {
    match what {
        What::Service(service) => Some(service.as_str()),
        What::Ports { .. } => database(what).or_else(|| {
            let (protocol, port) = single(what)?;
            NAMED
                .into_iter()
                .find(|(carrier, number, _)| (*carrier, *number) == (protocol, port))
                .map(|(.., name)| name)
                .filter(|name| *name != DHCP || is_left_to_dhcp(seen, what))
        }),
    }
}

fn is_left_to_dhcp(seen: &Seen, what: &What) -> bool {
    let ports = ports_of(seen, what);
    let mut heard = seen.listeners.iter().filter(|one| holds(&ports, one));
    heard.all(|one| {
        let program = one.program.as_deref();
        program.is_some_and(|program| DHCP_CLIENTS.contains(&program))
    })
}

fn is_database(what: &What) -> bool {
    database(what).is_some()
}

fn database(what: &What) -> Option<&'static str> {
    let (_, port) = single(what).filter(|(protocol, _)| *protocol == Protocol::Tcp)?;
    KNOWN
        .into_iter()
        .find(|(number, _)| *number == port)
        .map(|(_, name)| name)
}

fn single(what: &What) -> Option<(Protocol, u16)> {
    let What::Ports { protocol, ports } = what else {
        return None;
    };
    match ports[..] {
        [one] if one.from() == one.to() => Some((*protocol, one.from())),
        _ => None,
    }
}

fn alone(listener: &Listener) -> Option<What> {
    let (protocol, range) = port_of(listener)?;
    Some(What::Ports {
        protocol,
        ports: vec![range],
    })
}

fn openings<'a>(seen: &'a Seen, rules: &'a [Rule]) -> Vec<Opening<'a>> {
    let named = rules.iter().map(|rule| Opening {
        ports: ports_of(seen, &rule.what),
        source: Source::Rule(rule),
    });
    let ways_in = [Service::Ssh, Service::Panel].map(|service| Opening {
        ports: ports_of(seen, &What::Service(service)),
        source: Source::Always(&seen.always_from),
    });
    let containers = published(seen).into_iter().map(|port| Opening {
        ports: vec![port],
        source: Source::Container,
    });
    let is_unruled = rules.iter().all(|rule| rule.what != NODES);
    let nodes = is_unruled.then(|| Opening {
        ports: ports_of(seen, &NODES),
        source: Source::Nodes,
    });
    named
        .chain(ways_in)
        .chain(containers)
        .chain(nodes)
        .collect()
}

fn lines<'a>(seen: &'a Seen, rules: &'a [Rule]) -> Vec<Line<'a>> {
    let ruled = rules
        .iter()
        .map(|rule| Line::new(seen, rule.id.clone(), rule.what.clone(), Some(rule)));
    let mut lines: Vec<Line<'a>> = ruled.collect();
    let published = published(seen);
    for service in Service::EVERY.map(What::Service) {
        let line = Line::new(seen, id_of(&service), service, None);
        let is_taken = lines.iter().any(|one| meets(&one.ports, &line.ports));
        if !line.listeners.is_empty() && !is_taken && !meets(&published, &line.ports) {
            lines.push(line);
        }
    }
    for listener in &seen.listeners {
        let Some(what) = alone(listener) else {
            continue;
        };
        let is_container = is_published(listener);
        let is_plain = listener.address.is_loopback() || !is_database(&what);
        let mut around = lines.iter().filter(|line| holds(&line.ports, listener));
        let is_told = around.any(|line| {
            if line.is_container != is_container {
                return line.is_container && line.rule.is_some();
            }
            is_container || is_plain || line.what == what
        });
        if is_told {
            continue;
        }
        let mut id = id_of(&what);
        if is_container {
            id.insert_str(0, CONTAINER);
        }
        let mut line = Line::new(seen, id, what, None);
        if is_container {
            line.is_container = true;
            line.listeners = vec![listener];
        }
        lines.push(line);
    }
    lines.sort_by_cached_key(Line::place);
    lines
}
