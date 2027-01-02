use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::blocks;
use crate::loaded::{Unreadable, objects};
use crate::table::TABLE;

const OWN_FAMILY: &str = "inet";
const OWN_TABLES: [&str; 3] = [TABLE, blocks::TABLE, "keel_containers"];
const CLUSTER: &str = "KUBE-";
const LISTS: [&str; 2] = ["f2b-", "crowdsec"];
const TUNNEL: &str = "ts-input";

const PLAIN_OBJECTS: [&str; 13] = [
    "metainfo",
    "table",
    "set",
    "counter",
    "quota",
    "limit",
    "ct helper",
    "ct timeout",
    "ct expectation",
    "secmark",
    "synproxy",
    "flowtable",
    "tunnel",
];
const PLAIN_STATEMENTS: [&str; 21] = [
    "accept",
    "return",
    "continue",
    "counter",
    "log",
    "limit",
    "quota",
    "last",
    "meter",
    "ct count",
    "ct helper",
    "ct timeout",
    "ct expectation",
    "mangle",
    "secmark",
    "snat",
    "dnat",
    "masquerade",
    "redirect",
    "set",
    "map",
];
const PLAIN_TARGETS: [&str; 15] = [
    "CHECKSUM",
    "CLASSIFY",
    "CONNMARK",
    "DNAT",
    "DSCP",
    "LOG",
    "MARK",
    "MASQUERADE",
    "NETMAP",
    "NFLOG",
    "REDIRECT",
    "SNAT",
    "TCPMSS",
    "TOS",
    "TTL",
];
const DROPPING_TARGETS: [&str; 3] = ["DROP", "REJECT", "TARPIT"];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Place {
    pub family: String,
    pub table: String,
    pub chain: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "found", rename_all = "snake_case")]
pub enum Conflict {
    Ufw,
    Firewalld,
    OldTables,
    Cluster(Place),
    Drops(Place),
    Untracked(Place),
    Unknown(Place),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Signs {
    pub ufw: bool,
    pub firewalld: bool,
    pub old_tables: bool,
}

#[derive(Deserialize)]
struct ChainObject {
    family: String,
    table: String,
    name: String,
    hook: Option<String>,
    policy: Option<String>,
}

#[derive(Deserialize)]
struct RuleObject {
    family: String,
    table: String,
    chain: String,
    #[serde(default)]
    expr: Vec<Value>,
}

#[derive(Deserialize)]
struct MapObject {
    family: String,
    table: String,
    name: String,
    #[serde(default)]
    elem: Vec<Value>,
}

#[derive(Default)]
struct Chain {
    hook: Option<String>,
    policy: Option<String>,
    rules: Vec<Vec<Value>>,
}

#[derive(Default)]
struct RuleSet {
    chains: BTreeMap<Place, Chain>,
    maps: BTreeMap<Place, Vec<Value>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Deed {
    Drop,
    Untrack,
    Go(String),
    Track,
    Unknown,
}

pub fn conflicts(listing: &str, signs: Signs) -> Result<BTreeSet<Conflict>, Unreadable> {
    let rules = RuleSet::read(listing)?;
    let mut found = BTreeSet::new();
    for (is_there, conflict) in [
        (signs.ufw, Conflict::Ufw),
        (signs.firewalld, Conflict::Firewalld),
        (signs.old_tables, Conflict::OldTables),
    ] {
        if is_there {
            found.insert(conflict);
        }
    }
    if let Some(place) = rules
        .chains
        .keys()
        .find(|place| place.chain.starts_with(CLUSTER))
    {
        found.insert(Conflict::Cluster(place.clone()));
    }
    for (place, chain) in &rules.chains {
        for deed in chain.rules.iter().flat_map(|rule| rules.deeds(place, rule)) {
            match deed {
                Deed::Untrack => found.insert(Conflict::Untracked(place.clone())),
                Deed::Track => found.insert(Conflict::Unknown(place.clone())),
                Deed::Drop | Deed::Go(_) | Deed::Unknown => false,
            };
        }
        rules.judge(place, chain, &mut found);
    }
    Ok(found)
}

impl RuleSet {
    fn read(listing: &str) -> Result<Self, Unreadable> {
        let mut rules = Self::default();
        for (kind, about) in objects(listing)? {
            let broken = |error: serde_json::Error| Unreadable(error.to_string());
            match kind.as_str() {
                "chain" => {
                    let chain: ChainObject = serde_json::from_value(about).map_err(broken)?;
                    let place = Place {
                        family: chain.family,
                        table: chain.table,
                        chain: chain.name,
                    };
                    let entry = rules.chains.entry(place).or_default();
                    (entry.hook, entry.policy) = (chain.hook, chain.policy);
                }
                "rule" => {
                    let rule: RuleObject = serde_json::from_value(about).map_err(broken)?;
                    let place = Place {
                        family: rule.family,
                        table: rule.table,
                        chain: rule.chain,
                    };
                    rules.chains.entry(place).or_default().rules.push(rule.expr);
                }
                "map" => {
                    let map: MapObject = serde_json::from_value(about).map_err(broken)?;
                    let place = Place {
                        family: map.family,
                        table: map.table,
                        chain: map.name,
                    };
                    rules.maps.insert(place, map.elem);
                }
                kind if PLAIN_OBJECTS.contains(&kind) => {}
                kind => return Err(Unreadable(format!("an object {kind:?} is not known"))),
            }
        }
        rules.chains.retain(|place, _| !is_own(place));
        Ok(rules)
    }

    fn judge(&self, base: &Place, chain: &Chain, found: &mut BTreeSet<Conflict>) {
        let is_incoming = match chain.hook.as_deref() {
            Some("input" | "ingress") => true,
            Some("prerouting") => false,
            _ => return,
        };
        match chain.policy.as_deref() {
            None | Some("accept") => {}
            Some("drop") => {
                found.insert(Conflict::Drops(base.clone()));
            }
            Some(_) => {
                found.insert(Conflict::Unknown(base.clone()));
            }
        }
        if !is_incoming {
            self.judge_early(base, found);
            return;
        }
        let mut seen = BTreeSet::from([base.clone()]);
        let mut ahead = vec![base.clone()];
        while let Some(place) = ahead.pop() {
            let Some(chain) = self.chains.get(&place) else {
                found.insert(Conflict::Unknown(place));
                continue;
            };
            let is_list = is_list(&place.chain);
            for rule in &chain.rules {
                for deed in self.deeds(&place, rule) {
                    match deed {
                        Deed::Drop if is_list && names_a_source(rule) => {}
                        Deed::Drop => {
                            found.insert(Conflict::Drops(place.clone()));
                        }
                        Deed::Unknown => {
                            found.insert(Conflict::Unknown(place.clone()));
                        }
                        Deed::Untrack | Deed::Track => {}
                        Deed::Go(chain) => {
                            let next = Place {
                                chain,
                                ..place.clone()
                            };
                            if seen.insert(next.clone()) {
                                ahead.push(next);
                            }
                        }
                    }
                }
            }
        }
    }

    fn judge_early(&self, base: &Place, found: &mut BTreeSet<Conflict>) {
        let mut seen = BTreeSet::from([base.clone()]);
        let mut ahead = vec![base.clone()];
        while let Some(place) = ahead.pop() {
            let rules = self
                .chains
                .get(&place)
                .map_or(&[][..], |chain| &chain.rules);
            for rule in rules.iter().filter(|rule| !has_a_condition(rule)) {
                for deed in self.deeds(&place, rule) {
                    match deed {
                        Deed::Drop => {
                            found.insert(Conflict::Drops(place.clone()));
                        }
                        Deed::Go(chain) => {
                            let next = Place {
                                chain,
                                ..place.clone()
                            };
                            if seen.insert(next.clone()) {
                                ahead.push(next);
                            }
                        }
                        Deed::Untrack | Deed::Track | Deed::Unknown => {}
                    }
                }
            }
        }
    }

    fn deeds(&self, place: &Place, rule: &[Value]) -> Vec<Deed> {
        rule.iter()
            .flat_map(|statement| self.deeds_of(place, statement))
            .collect()
    }

    fn deeds_of(&self, place: &Place, statement: &Value) -> Vec<Deed> {
        let Some((kind, about)) = named(statement) else {
            return vec![Deed::Unknown];
        };
        match kind {
            "drop" | "reject" => vec![Deed::Drop],
            "notrack" => vec![Deed::Untrack],
            "jump" | "goto" => match about["target"].as_str() {
                Some(chain) => vec![Deed::Go(chain.to_owned())],
                None => vec![Deed::Unknown],
            },
            "match" => match (about.get("left"), about.get("right")) {
                (Some(_), Some(_)) => Vec::new(),
                _ => vec![Deed::Unknown],
            },
            "vmap" => self.verdicts(place, &about["data"]),
            "xt" => target(about),
            kind if PLAIN_STATEMENTS.contains(&kind) => Vec::new(),
            _ => vec![Deed::Unknown],
        }
    }

    fn verdicts(&self, place: &Place, data: &Value) -> Vec<Deed> {
        let elements = match data {
            Value::String(name) => {
                let map = Place {
                    chain: name.trim_start_matches('@').to_owned(),
                    ..place.clone()
                };
                self.maps.get(&map)
            }
            data => data["set"].as_array(),
        };
        let Some(elements) = elements else {
            return vec![Deed::Unknown];
        };
        elements
            .iter()
            .flat_map(|element| match element.get(1).and_then(named) {
                Some(("accept" | "drop" | "return" | "continue" | "jump" | "goto", _)) => {
                    self.deeds_of(place, &element[1])
                }
                _ => vec![Deed::Unknown],
            })
            .collect()
    }
}

fn named(statement: &Value) -> Option<(&str, &Value)> {
    let statement = statement.as_object().filter(|parts| parts.len() == 1)?;
    let (kind, about) = statement.iter().next()?;
    Some((kind, about))
}

fn target(about: &Value) -> Vec<Deed> {
    let deed = match (about["type"].as_str(), about["name"].as_str()) {
        (Some("match"), Some(_)) => return Vec::new(),
        (Some("target"), Some(name)) if PLAIN_TARGETS.contains(&name) => return Vec::new(),
        (Some("target"), Some(name)) if DROPPING_TARGETS.contains(&name) => Deed::Drop,
        (Some("target"), Some("NOTRACK")) => Deed::Untrack,
        (Some("target"), Some("CT")) => Deed::Track,
        _ => Deed::Unknown,
    };
    vec![deed]
}

fn is_own(place: &Place) -> bool {
    place.family == OWN_FAMILY && OWN_TABLES.contains(&place.table.as_str())
}

fn is_list(chain: &str) -> bool {
    let chain = chain.to_ascii_lowercase();
    chain == TUNNEL || LISTS.iter().any(|list| chain.starts_with(list))
}

fn has_a_condition(rule: &[Value]) -> bool {
    rule.iter().filter_map(named).any(|(kind, about)| {
        kind == "match" || kind == "xt" && about["type"] == "match" && about["name"] != "comment"
    })
}

fn names_a_source(rule: &[Value]) -> bool {
    rule.iter().filter_map(named).any(|(kind, about)| {
        let is_source = about["op"] == "==" && about["left"]["payload"]["field"] == "saddr";
        kind == "match" && is_source
            || kind == "xt" && about["type"] == "match" && about["name"] == "set"
    })
}
