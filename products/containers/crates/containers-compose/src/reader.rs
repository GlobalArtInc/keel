use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::rc::Rc;

use crate::refusal::{Place, Refusal, Refusals, Why};
use crate::scalar::{self, engine_name};
use crate::stack::{Network, Service, Source, Stack, Volume};
use crate::substitute::{Fault, FaultKind, Resolved, Variables, substitute};
use crate::tree::{self, Body, Key, Node, Style};
use crate::value::Value;
use crate::{FILE_LIMIT, SERVICE_LIMIT, TEXT_LIMIT, VALUE_LIMIT, order, service};

#[derive(Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub secret: bool,
}

impl fmt::Debug for Variable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = if self.secret { "(secret)" } else { &self.value };
        f.debug_struct("Variable")
            .field("name", &self.name)
            .field("value", &value)
            .field("secret", &self.secret)
            .finish()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub text: &'a str,
    pub name: &'a str,
    pub variables: &'a [Variable],
    pub files: &'a [String],
    pub adopting: bool,
}

pub(crate) struct Reader<'a> {
    pub refusals: Refusals,
    pub files: BTreeSet<&'a str>,
    pub adopting: bool,
    pub unclear: Vec<(Place, String)>,
    variables: Variables<'a>,
    budget: usize,
}

pub(crate) struct Declared {
    pub set: String,
    pub volumes: BTreeMap<String, String>,
    pub networks: BTreeMap<String, String>,
    pub configs: BTreeMap<String, Source>,
    pub secrets: BTreeMap<String, Source>,
    pub services: BTreeSet<String>,
}

const TOP_KEYS: &[&str] = &[
    "name", "services", "volumes", "networks", "configs", "secrets", "include", "version",
];
const UNNAMED: &str = "unnamed";
const RESOURCE_KEYS: &[&str] = &["name", "driver", "driver_opts", "external"];

pub fn read(input: &Input<'_>) -> Result<Stack, Vec<Refusal>> {
    let mut reader = Reader {
        refusals: Refusals::default(),
        files: input.files.iter().map(String::as_str).collect(),
        adopting: input.adopting,
        variables: input
            .variables
            .iter()
            .map(|variable| {
                (
                    variable.name.as_str(),
                    (variable.value.as_str(), variable.secret),
                )
            })
            .collect::<HashMap<_, _>>(),
        unclear: Vec::new(),
        budget: TEXT_LIMIT,
    };
    let stack = match tree::build(input.text, &mut reader.refusals) {
        Some(root) => reader.stack(&root, input.name),
        None => {
            if reader.refusals.is_empty() {
                reader.refuse(Place::START, Why::NoServices);
            }
            None
        }
    };
    match stack {
        Some(stack) if reader.refusals.is_empty() => Ok(stack),
        _ => Err(reader.refusals.finish()),
    }
}

impl Reader<'_> {
    pub fn refuse(&mut self, at: Place, why: Why) {
        self.refusals.push(Refusal::new(at, why));
    }

    pub fn refuse_value(&mut self, at: Place, why: Why, field: &'static str, value: &str) {
        self.refusals.push(
            Refusal::new(at, why)
                .with("field", field)
                .with("value", value),
        );
    }

    pub fn refuse_named(&mut self, at: Place, why: Why, name: &str) {
        self.refusals.push(Refusal::new(at, why).with("name", name));
    }

    pub fn too_long(&mut self, field: &'static str, at: Place, limit: usize) {
        self.refusals.push(
            Refusal::new(at, Why::TooLong)
                .with("field", field)
                .with("limit", limit.to_string()),
        );
    }

    pub fn wrong_shape(&mut self, at: Place, field: &'static str, expected: &'static str) {
        self.refusals.push(
            Refusal::new(at, Why::WrongShape)
                .with("field", field)
                .with("expected", expected),
        );
    }

    pub fn entries<'n>(&mut self, field: &'static str, node: &'n Node) -> &'n [(Key, Rc<Node>)] {
        match &node.body {
            Body::Map(entries) => entries,
            _ => {
                self.not_a(field, node, "mapping");
                &[]
            }
        }
    }

    pub fn items<'n>(&mut self, field: &'static str, node: &'n Node) -> &'n [Rc<Node>] {
        match &node.body {
            Body::List(items) => items,
            _ => {
                self.not_a(field, node, "list");
                &[]
            }
        }
    }

    pub fn not_a(&mut self, field: &'static str, node: &Node, expected: &'static str) {
        if node.is_null() {
            self.refusals
                .push(Refusal::new(node.at, Why::EmptyValue).with("field", field));
        } else {
            self.wrong_shape(node.at, field, expected);
        }
    }

    pub fn known_entries<'n>(
        &mut self,
        field: &'static str,
        node: &'n Node,
        known: &'static [&'static str],
        unsupported: &'static [&'static str],
    ) -> Vec<(&'static str, &'n Key, &'n Node)> {
        let mut out = Vec::new();
        for (key, value) in self.entries(field, node) {
            if key.name.starts_with("x-") {
                continue;
            }
            match known.iter().find(|known| **known == &*key.name) {
                Some(name) => out.push((*name, key, &**value)),
                None => self.unknown(key, known, unsupported),
            }
        }
        out
    }

    fn unknown(&mut self, key: &Key, known: &[&'static str], unsupported: &[&'static str]) {
        if unsupported.contains(&&*key.name) {
            self.refusals
                .push(Refusal::new(key.at, Why::UnsupportedKey).with("key", &*key.name));
            return;
        }
        let mut refusal = Refusal::new(key.at, Why::UnknownKey).with("key", &*key.name);
        if !self.refusals.is_full()
            && let Some(similar) = closest(&key.name, known.iter().chain(unsupported))
        {
            refusal = refusal.with("similar", similar);
        }
        self.refusals.push(refusal);
    }

    pub fn resolve(&mut self, field: &'static str, node: &Node, exact: bool) -> Option<Resolved> {
        let Body::Scalar { text, style } = &node.body else {
            self.not_a(field, node, "text");
            return None;
        };
        if node.is_null() {
            self.not_a(field, node, "text");
            return None;
        }
        if exact && *style == Style::Plain && scalar::rewritten(text) {
            self.refuse_value(node.at, Why::AmbiguousValue, field, text);
            return None;
        }
        match substitute(text, &self.variables, &mut self.budget) {
            Ok(resolved) if resolved.text.contains('\0') => {
                self.refuse(node.at, Why::ControlCharacter);
                None
            }
            Ok(resolved) => Some(resolved),
            Err(faults) => {
                for fault in faults {
                    self.fault(node.at, text, *style, fault);
                }
                None
            }
        }
    }

    fn fault(&mut self, node: Place, text: &str, style: Style, fault: Fault) {
        let at = if style == Style::Literal {
            Place {
                line: node.line + 1 + text[..fault.offset].matches('\n').count(),
                column: 1,
            }
        } else {
            node
        };
        self.refusals.push(match fault.kind {
            FaultKind::Syntax => Refusal::new(at, Why::BadSubstitution).with(
                "near",
                text[fault.offset..].chars().take(24).collect::<String>(),
            ),
            FaultKind::Unknown { name } => {
                Refusal::new(at, Why::UnknownVariable).with("name", name)
            }
            FaultKind::Required { name, message } => Refusal::new(at, Why::RequiredVariable)
                .with("name", name)
                .with("message", message),
            FaultKind::TooMuch => {
                Refusal::new(at, Why::TooMuchText).with("limit", TEXT_LIMIT.to_string())
            }
        });
    }

    pub fn open(&mut self, field: &'static str, at: Place, resolved: Resolved) -> Option<String> {
        if resolved.is_secret() {
            self.refusals
                .push(Refusal::new(at, Why::SecretNotAllowed).with("field", field));
            return None;
        }
        Some(resolved.text)
    }

    pub fn text(&mut self, field: &'static str, node: &Node) -> Option<String> {
        let resolved = self.resolve(field, node, true)?;
        self.open(field, node.at, resolved)
    }

    pub fn number_text(&mut self, field: &'static str, node: &Node) -> Option<String> {
        let resolved = self.resolve(field, node, false)?;
        self.open(field, node.at, resolved)
    }

    pub fn value(&mut self, field: &'static str, node: &Node) -> Option<Value> {
        let resolved = self.resolve(field, node, true)?;
        let secret = resolved.is_secret();
        self.sized(field, node.at, resolved.text, secret)
    }

    pub fn sized(
        &mut self,
        field: &'static str,
        at: Place,
        text: String,
        secret: bool,
    ) -> Option<Value> {
        if text.len() > VALUE_LIMIT {
            self.too_long(field, at, VALUE_LIMIT);
            return None;
        }
        Some(if secret {
            Value::secret(text)
        } else {
            Value::plain(text)
        })
    }

    pub fn variable(&mut self, at: Place, name: &str) -> Option<Value> {
        if let Some((text, secret)) = self.variables.get(name).copied() {
            let Some(left) = self.budget.checked_sub(text.len()) else {
                self.refusals
                    .push(Refusal::new(at, Why::TooMuchText).with("limit", TEXT_LIMIT.to_string()));
                return None;
            };
            self.budget = left;
            if text.contains('\0') {
                self.refuse(at, Why::ControlCharacter);
                return None;
            }
            return self.sized("environment", at, text.to_owned(), secret);
        }
        self.refuse_named(at, Why::UnknownVariable, name);
        None
    }

    pub fn checked<T>(
        &mut self,
        field: &'static str,
        node: &Node,
        why: Why,
        parse: impl FnOnce(&str) -> Option<T>,
    ) -> Option<T> {
        let text = self.text(field, node)?;
        let parsed = parse(&text);
        if parsed.is_none() {
            self.refuse_value(node.at, why, field, &text);
        }
        parsed
    }

    pub fn measured<T>(
        &mut self,
        field: &'static str,
        node: &Node,
        why: Why,
        parse: impl FnOnce(&str) -> Option<T>,
    ) -> Option<T> {
        let text = self.number_text(field, node)?;
        let parsed = parse(&text);
        if parsed.is_none() {
            self.refuse_value(node.at, why, field, &text);
        }
        parsed
    }

    pub fn boolean(&mut self, field: &'static str, node: &Node) -> Option<bool> {
        self.measured(field, node, Why::BadBoolean, |text| match text {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        })
    }

    pub fn check_name(&mut self, field: &'static str, at: Place, name: &str) -> bool {
        let fits = engine_name(name, self.adopting);
        if !fits {
            self.refuse_value(at, Why::BadName, field, name);
        }
        fits
    }

    fn stack(&mut self, root: &Node, default_name: &str) -> Option<Stack> {
        if root.is_null() {
            self.refuse(Place::START, Why::NoServices);
            return None;
        }
        let entries = self.known_entries("file", root, TOP_KEYS, &["models"]);
        let section = |name: &str| {
            entries
                .iter()
                .find(|(known, _, _)| *known == name)
                .map(|(_, key, node)| (*key, *node))
        };
        for (name, why) in [("include", Why::Include), ("version", Why::Version)] {
            if let Some((key, _)) = section(name) {
                self.refuse(key.at, why);
            }
        }
        let set = self.set_name(section("name").map(|(_, node)| node), default_name);
        let volumes = self.volumes(section("volumes").map(|(_, node)| node), &set);
        let mut networks = self.networks(section("networks").map(|(_, node)| node), &set);
        let configs = self.contents("configs", section("configs").map(|(_, node)| node));
        let secrets = self.contents("secrets", section("secrets").map(|(_, node)| node));
        let Some((services_key, services_node)) = section("services") else {
            self.refuse(Place::START, Why::NoServices);
            return None;
        };
        let listed = self.entries("services", services_node);
        if listed.is_empty() {
            self.refuse(services_key.at, Why::NoServices);
            return None;
        }
        if listed.len() > SERVICE_LIMIT {
            self.refusals.push(
                Refusal::new(services_key.at, Why::TooManyServices)
                    .with("limit", SERVICE_LIMIT.to_string())
                    .with("count", listed.len().to_string()),
            );
            return None;
        }
        let default = Network {
            key: "default".to_owned(),
            name: format!("{set}_default"),
            external: false,
            line: services_key.at.line,
        };
        let declared = Declared {
            set: set.clone(),
            volumes: volumes
                .iter()
                .map(|volume| (volume.key.clone(), volume.name.clone()))
                .collect(),
            networks: std::iter::once(&default)
                .chain(&networks)
                .map(|network| (network.key.clone(), network.name.clone()))
                .collect(),
            configs,
            secrets,
            services: listed.iter().map(|(key, _)| key.name.to_string()).collect(),
        };
        let services: Vec<Service> = listed
            .iter()
            .map(|(key, node)| service::read(self, &declared, key, node))
            .collect();
        let mut attached = services.iter().flat_map(|service| &service.networks);
        if attached.any(|attachment| attachment.name == default.name)
            && !networks.iter().any(|network| network.key == "default")
        {
            networks.push(default);
        }
        service::check_together(self, &services);
        self.unique_names("volumes", volumes.iter().map(|v| (&v.name, v.line)));
        self.unique_names("networks", networks.iter().map(|n| (&n.name, n.line)));
        let order = order::start_order(&services, &mut self.refusals);
        Some(Stack {
            name: set,
            services,
            order,
            volumes,
            networks,
        })
    }

    pub fn unique_names<'n>(
        &mut self,
        field: &'static str,
        names: impl Iterator<Item = (&'n String, usize)>,
    ) {
        let mut seen = HashMap::new();
        for (name, line) in names {
            if let Some(first) = seen.insert(name, line) {
                self.refusals.push(
                    Refusal::new(Place { line, column: 1 }, Why::DuplicateName)
                        .with("field", field)
                        .with("name", name)
                        .with("first", first.to_string()),
                );
            }
        }
    }

    fn set_name(&mut self, node: Option<&Node>, default_name: &str) -> String {
        let (at, name) = match node {
            Some(node) => match self.text("name", node) {
                Some(name) => (node.at, name),
                None => return UNNAMED.to_owned(),
            },
            None => (Place::START, default_name.to_owned()),
        };
        let dotted = node.is_some() && name.contains('.');
        if !engine_name(&name, self.adopting && node.is_none()) || dotted {
            self.refuse_value(at, Why::BadName, "name", &name);
            return UNNAMED.to_owned();
        }
        name
    }

    fn volumes(&mut self, node: Option<&Node>, set: &str) -> Vec<Volume> {
        self.resources(
            "volumes",
            node,
            set,
            "local",
            Why::VolumeDriver,
            &["labels"],
        )
        .into_iter()
        .map(|(key, name, external, line)| Volume {
            key,
            name,
            external,
            line,
        })
        .collect()
    }

    fn networks(&mut self, node: Option<&Node>, set: &str) -> Vec<Network> {
        const UNSUPPORTED: &[&str] = &[
            "attachable",
            "enable_ipv4",
            "enable_ipv6",
            "internal",
            "ipam",
            "labels",
        ];
        self.resources(
            "networks",
            node,
            set,
            "bridge",
            Why::NetworkDriver,
            UNSUPPORTED,
        )
        .into_iter()
        .map(|(key, name, external, line)| Network {
            key,
            name,
            external,
            line,
        })
        .collect()
    }

    fn resources(
        &mut self,
        field: &'static str,
        node: Option<&Node>,
        set: &str,
        only_driver: &str,
        driver_refused: Why,
        unsupported: &'static [&'static str],
    ) -> Vec<(String, String, bool, usize)> {
        let Some(node) = node else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (key, node) in self.entries(field, node) {
            if key.name.starts_with("x-") {
                continue;
            }
            let mut given = None;
            let mut external = false;
            let options = if node.is_null() {
                Vec::new()
            } else {
                self.known_entries(field, node, RESOURCE_KEYS, unsupported)
            };
            for (option, option_key, value) in options {
                match option {
                    "name" => given = self.text("name", value).map(|name| (value.at, name)),
                    "external" => {
                        external = self.boolean("external", value).unwrap_or(false);
                        if external && !self.adopting {
                            self.refuse_named(option_key.at, Why::External, &key.name);
                        }
                    }
                    "driver" => {
                        if let Some(driver) = self.text("driver", value)
                            && driver != only_driver
                        {
                            self.refuse_value(value.at, driver_refused, "driver", &driver);
                        }
                    }
                    _ => self.refuse_named(option_key.at, Why::DriverOptions, &key.name),
                }
            }
            let (at, name) = given.unwrap_or_else(|| {
                let name = if external {
                    key.name.to_string()
                } else {
                    format!("{set}_{}", key.name)
                };
                (key.at, name)
            });
            self.check_name(field, at, &name);
            out.push((key.name.to_string(), name, external, key.at.line));
        }
        out
    }

    fn contents(&mut self, field: &'static str, node: Option<&Node>) -> BTreeMap<String, Source> {
        let secret = field == "secrets";
        let mut out = BTreeMap::new();
        let Some(node) = node else {
            return out;
        };
        for (key, node) in self.entries(field, node) {
            if key.name.starts_with("x-") {
                continue;
            }
            let mut sources = Vec::new();
            let mut given = false;
            let entries = self.known_entries(
                field,
                node,
                &["file", "content", "external"],
                &[
                    "environment",
                    "name",
                    "labels",
                    "driver",
                    "driver_opts",
                    "template_driver",
                ],
            );
            for (option, option_key, value) in entries {
                match option {
                    "file" => {
                        given = true;
                        if let Some(name) = self.stored_file(field, value) {
                            sources.push(Source::File { name, secret });
                        }
                    }
                    "content" => {
                        given = true;
                        if let Some(resolved) = self.resolve(field, value, true) {
                            if resolved.text.len() > FILE_LIMIT {
                                self.too_long(field, value.at, FILE_LIMIT);
                            }
                            let hidden = secret || resolved.is_secret();
                            sources.push(Source::Content {
                                key: key.name.to_string(),
                                value: if hidden {
                                    Value::secret(resolved.text)
                                } else {
                                    Value::plain(resolved.text)
                                },
                            });
                        }
                    }
                    _ => {
                        given = true;
                        self.refuse_named(option_key.at, Why::External, &key.name);
                    }
                }
            }
            if !given && matches!(node.body, Body::Map(_)) {
                self.wrong_shape(key.at, field, "file");
            }
            self.check_name(field, key.at, &key.name);
            if sources.len() > 1 {
                self.refuse_named(key.at, Why::GivenTwice, &key.name);
            }
            let source = sources.pop().unwrap_or(Source::File {
                name: String::new(),
                secret,
            });
            out.insert(key.name.to_string(), source);
        }
        out
    }

    pub fn stored_file(&mut self, field: &'static str, node: &Node) -> Option<String> {
        let path = self.text(field, node)?;
        let name = self.beside(field, node.at, &path)?;
        if self.files.contains(name.as_str()) {
            return Some(name);
        }
        self.refuse_named(node.at, Why::MissingFile, &name);
        None
    }

    pub fn beside(&mut self, field: &'static str, at: Place, path: &str) -> Option<String> {
        let name = path.strip_prefix("./").unwrap_or(path);
        let name = name.strip_suffix('/').unwrap_or(name);
        let why = if path.starts_with(['/', '~']) || name.split('/').any(|part| part == "..") {
            Why::OutsidePath
        } else if matches!(name, "" | ".") || name.contains('/') {
            Why::NestedPath
        } else if name.len() > 63 || name.chars().any(char::is_control) {
            Why::BadPath
        } else {
            return Some(name.to_owned());
        };
        self.refuse_value(at, why, field, path);
        None
    }
}

fn closest<'k>(name: &str, known: impl Iterator<Item = &'k &'static str>) -> Option<&'static str> {
    if name.len() > 40 {
        return None;
    }
    let allowed = if name.chars().count() < 5 { 1 } else { 2 };
    known
        .map(|known| (distance(name, known), *known))
        .filter(|(distance, _)| *distance <= allowed)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, known)| known)
}

fn distance(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.to_lowercase().chars().collect();
    let right: Vec<char> = right.chars().collect();
    let mut before: Vec<usize> = Vec::new();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    for (i, a) in left.iter().enumerate() {
        let mut row = vec![i + 1];
        for (j, b) in right.iter().enumerate() {
            let mut best = (previous[j] + usize::from(a != b))
                .min(previous[j + 1] + 1)
                .min(row[j] + 1);
            if i > 0 && j > 0 && *a == right[j - 1] && left[i - 1] == *b {
                best = best.min(before[j - 1] + 1);
            }
            row.push(best);
        }
        before = std::mem::replace(&mut previous, row);
    }
    previous[right.len()]
}
