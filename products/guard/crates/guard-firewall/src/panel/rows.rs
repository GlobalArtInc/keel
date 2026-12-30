use std::collections::{BTreeMap, BTreeSet};

use ipnet::IpNet;
use keel::prelude::*;
use keel_guard_agent::Listener;
use keel_guard_rules::rules::{From as Sources, PortRange, Protocol, Rule, Service, What};

use super::access::{digest, id_of, shown};
use super::refusal;
use super::words::Words;
use crate::ops::Seen;

const NAMES: &str = "guard.service";
const OPEN_TO: &str = "guard.port.open_to";
const MARKS: &str = "guard.port.mark";
const BROKEN: &str = "guard.refused.broken";
const CONTAINER: &str = "container-";
const KNOWN: [(u16, &str); 5] = [
    (3306, "mariadb"),
    (5432, "postgresql"),
    (6379, "redis"),
    (11211, "memcached"),
    (27017, "mongodb"),
];

type Ports = Vec<(Protocol, PortRange)>;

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
    Database,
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
    mark: Option<Mark>,
    mark_text: Option<String>,
    note: String,
    revision: String,
    is_rule: bool,
    is_loopback_only: bool,
    is_offered: bool,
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

pub(super) struct Line {
    pub(super) id: String,
    what: What,
    rule: Option<Rule>,
    listeners: Vec<Listener>,
    is_container: bool,
}

pub(super) struct Table<'a> {
    seen: &'a Seen,
    words: &'a Words,
    is_filtered: bool,
    pub(super) lines: Vec<Line>,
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

impl<'a> Table<'a> {
    pub(super) fn new(seen: &'a Seen, words: &'a Words, rules: Option<&[Rule]>) -> Self {
        Self {
            seen,
            words,
            is_filtered: rules.is_some(),
            lines: lines(seen, rules.unwrap_or_default()),
        }
    }

    pub(super) fn rows(&self) -> Vec<Row> {
        self.lines.iter().map(|line| self.row(line)).collect()
    }

    pub(super) fn offered(&self) -> impl Iterator<Item = &Line> {
        self.lines.iter().filter(|line| self.is_offered(line))
    }

    pub(super) fn opened_by_turning_off(&self) -> Vec<String> {
        let closed = self.lines.iter().filter(|line| {
            let is_heard = !line.listeners.is_empty() && !line.is_loopback_only();
            is_heard && !line.is_own_request() && self.reach(line) != Reach::Everyone
        });
        closed
            .filter(|line| !line.is_container)
            .map(|line| self.name(line))
            .collect()
    }

    pub(super) fn moves_to(&self, after: &Table<'_>) -> Vec<Move> {
        let by_id = |table: &Table<'_>| -> BTreeMap<String, Access> {
            let lines = table.lines.iter().filter(|line| !line.is_own_request());
            lines
                .map(|line| (line.id.clone(), table.access(line)))
                .collect()
        };
        let (old, new) = (by_id(self), by_id(after));
        let mut seen = BTreeSet::new();
        let every = after.lines.iter().chain(&self.lines);
        every
            .filter(|line| !line.is_own_request() && seen.insert(line.id.clone()))
            .filter_map(|line| {
                let side = |table: &Table<'_>, known: &BTreeMap<String, Access>| {
                    let known = known.get(&line.id).cloned();
                    known.unwrap_or_else(|| table.access(&line.without_rule()))
                };
                let (before, after) = (side(self, &old), side(after, &new));
                (before != after).then(|| Move {
                    id: line.id.clone(),
                    service: known(&line.what),
                    name: self.name(line),
                    before,
                    after,
                })
            })
            .collect()
    }

    pub(super) fn name(&self, line: &Line) -> String {
        name(self.words, &line.what)
    }

    fn row(&self, line: &Line) -> Row {
        let every = ports_of(self.seen, &line.what);
        let heard: Ports = line
            .listeners
            .iter()
            .filter_map(|one| {
                let port = one.port.get();
                Some((one.protocol, PortRange::new(port, port).ok()?))
            })
            .collect();
        let is_service = matches!(line.what, What::Service(_));
        let listed = if is_service && !heard.is_empty() {
            &heard
        } else {
            &every
        };
        let programs: BTreeSet<&str> = line
            .listeners
            .iter()
            .filter_map(|one| one.program.as_deref())
            .collect();
        let mark = self.mark(line);
        let is_settled = self.seen.is_on && self.seen.trial.is_none();
        Row {
            id: line.id.clone(),
            service: known(&line.what),
            name: self.name(line),
            ports: text_of(listed, !is_service),
            opens: text_of(&every, !is_service),
            program: Vec::from_iter(programs).join(", "),
            access: self.access(line),
            mark,
            mark_text: mark
                .map(|mark| self.words.say(&format!("{MARKS}.{}", mark.id()), json!({}))),
            note: line
                .rule
                .as_ref()
                .map(|rule| rule.note.clone())
                .unwrap_or_default(),
            revision: revision(line.rule.as_ref()),
            is_rule: line.rule.is_some(),
            is_loopback_only: line.is_loopback_only(),
            is_offered: self.is_offered(line),
            can_edit: is_settled && !line.is_container,
            can_close: is_settled && line.rule.is_some(),
        }
    }

    fn is_offered(&self, line: &Line) -> bool {
        let is_reached = !line.is_loopback_only() && !line.is_container;
        !self.is_filtered && is_reached && !line.is_own_request()
    }

    fn always_from(&self, line: &Line) -> Option<&BTreeSet<IpNet>> {
        let is_way_in = matches!(line.what, What::Service(Service::Ssh | Service::Panel));
        let always = &self.seen.always_from;
        (self.is_filtered && is_way_in && !always.is_empty()).then_some(always)
    }

    fn reach(&self, line: &Line) -> Reach {
        let rule = line.rule.as_ref().map(|rule| &rule.from);
        match rule {
            _ if line.is_container => Reach::Container,
            Some(Sources::Everyone) => Reach::Everyone,
            Some(Sources::Only(_)) => Reach::Addresses,
            None if self.always_from(line).is_some() => Reach::Addresses,
            None if self.is_filtered || line.is_loopback_only() => Reach::Server,
            None => Reach::Everyone,
        }
    }

    fn access(&self, line: &Line) -> Access {
        let empty = BTreeSet::new();
        let own = match line.rule.as_ref().map(|rule| &rule.from) {
            Some(Sources::Only(networks)) => networks,
            _ => &empty,
        };
        let always = self.always_from(line).unwrap_or(&empty);
        let open_to = self.reach(line);
        let count = own.union(always).count();
        let open_text = format!("{OPEN_TO}.{}", open_to.id());
        let open_text = self.words.say(&open_text, json!({ "count": count }));
        Access {
            open_to,
            open_text,
            addresses: own.iter().map(shown).collect(),
            always_from: always.iter().map(shown).collect(),
        }
    }

    fn mark(&self, line: &Line) -> Option<Mark> {
        if line.is_container {
            Some(Mark::Container)
        } else if line.listeners.is_empty() {
            Some(Mark::Silent)
        } else if line.is_loopback_only() {
            Some(Mark::Loopback)
        } else if line.is_own_request() {
            Some(Mark::OwnRequest)
        } else if is_database(&line.what) && self.reach(line) == Reach::Everyone {
            Some(Mark::Database)
        } else {
            None
        }
    }
}

impl Line {
    pub(super) fn of(rule: &Rule) -> Self {
        Self {
            id: rule.id.clone(),
            what: rule.what.clone(),
            rule: Some(rule.clone()),
            listeners: Vec::new(),
            is_container: false,
        }
    }

    fn without_rule(&self) -> Self {
        Self {
            id: self.id.clone(),
            what: self.what.clone(),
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

    fn place(&self, seen: &Seen) -> (usize, u16, Protocol) {
        let rank = match &self.what {
            What::Service(service) => Service::EVERY.iter().position(|one| one == service),
            What::Ports { .. } => None,
        };
        let first = ports_of(seen, &self.what).into_iter().next();
        let first = first.map_or((0, Protocol::Tcp), |(protocol, range)| {
            (range.from(), protocol)
        });
        (rank.unwrap_or(Service::EVERY.len()), first.0, first.1)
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
            Self::Database => "database",
        }
    }
}

pub(super) fn name(words: &Words, what: &What) -> String {
    match known(what) {
        Some(service) => words.say(&format!("{NAMES}.{service}"), json!({})),
        None => {
            let ports = match what {
                What::Service(_) => Vec::new(),
                What::Ports { protocol, ports } => with(*protocol, ports),
            };
            let port = text_of(&ports, true);
            words.say(&format!("{NAMES}.port"), json!({ "port": port }))
        }
    }
}

fn known(what: &What) -> Option<&'static str> {
    match what {
        What::Service(service) => Some(service.as_str()),
        What::Ports { .. } => database(what),
    }
}

fn is_database(what: &What) -> bool {
    database(what).is_some()
}

fn database(what: &What) -> Option<&'static str> {
    let What::Ports {
        protocol: Protocol::Tcp,
        ports,
    } = what
    else {
        return None;
    };
    let [one] = ports[..] else {
        return None;
    };
    KNOWN
        .into_iter()
        .find(|(port, _)| (*port, *port) == (one.from(), one.to()))
        .map(|(_, name)| name)
}

fn lines(seen: &Seen, rules: &[Rule]) -> Vec<Line> {
    let mut covered: Ports = Vec::new();
    let mut lines: Vec<Line> = Vec::new();
    for rule in rules {
        let ports = ports_of(seen, &rule.what);
        let listeners = seen.listeners.iter();
        let listeners = listeners.filter(|one| !is_published(one) && holds(&ports, one));
        lines.push(Line {
            listeners: listeners.cloned().collect(),
            ..Line::of(rule)
        });
        covered.extend(ports);
    }
    let mut rest: BTreeMap<String, Line> = BTreeMap::new();
    for listener in &seen.listeners {
        let is_container = is_published(listener);
        if !is_container && holds(&covered, listener) {
            continue;
        }
        let port = listener.port.get();
        let Ok(range) = PortRange::new(port, port) else {
            continue;
        };
        let alone = What::Ports {
            protocol: listener.protocol,
            ports: vec![range],
        };
        let service = Service::EVERY
            .into_iter()
            .map(What::Service)
            .find(|service| holds(&ports_of(seen, service), listener));
        let what = service.filter(|_| !is_container).unwrap_or(alone);
        let mut id = id_of(&what);
        if is_container {
            id.insert_str(0, CONTAINER);
        }
        let line = rest.entry(id.clone()).or_insert_with(|| Line {
            id,
            what,
            rule: None,
            listeners: Vec::new(),
            is_container,
        });
        line.listeners.push(listener.clone());
    }
    lines.extend(rest.into_values());
    lines.sort_by_cached_key(|line| line.place(seen));
    lines
}

fn is_published(listener: &Listener) -> bool {
    listener.is_container && !listener.address.is_loopback()
}

fn holds(ports: &[(Protocol, PortRange)], listener: &Listener) -> bool {
    ports.iter().any(|(protocol, range)| {
        *protocol == listener.protocol && range.contains(listener.port.get())
    })
}

fn ports_of(seen: &Seen, what: &What) -> Ports {
    match what {
        What::Ports { protocol, ports } => with(*protocol, ports),
        What::Service(service) => {
            let own = seen.services.iter().filter(|one| one.service == *service);
            own.flat_map(|one| with(one.protocol, &one.ports)).collect()
        }
    }
}

fn with(protocol: Protocol, ports: &[PortRange]) -> Ports {
    ports.iter().map(|range| (protocol, *range)).collect()
}

fn text_of(ports: &[(Protocol, PortRange)], names_protocol: bool) -> String {
    let texts: BTreeMap<(u16, u16, Option<Protocol>), String> = ports
        .iter()
        .map(|(protocol, range)| {
            let (from, to) = (range.from(), range.to());
            let mut text = from.to_string();
            if from != to {
                text.push_str(&format!("-{to}"));
            }
            let told = Some(*protocol).filter(|one| names_protocol && *one == Protocol::Udp);
            if told.is_some() {
                text.push_str("/udp");
            }
            ((from, to, told), text)
        })
        .collect();
    Vec::from_iter(texts.into_values()).join(", ")
}
