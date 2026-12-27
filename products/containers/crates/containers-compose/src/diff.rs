use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::refusal::shown;
use crate::stack::{Condition, NetworkMode, Port, Restart, Section, Service, Source, Stack};
use crate::value::Value;

const KEPT_IN_PLACE: &[&str] = &["depends_on", "platform", "env_file"];
const FILE_CHANGED: &str = "file_content";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Thing {
    Container,
    Volume,
    Network,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Create,
    Recreate,
    Keep,
    Remove,
    Unneeded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub thing: Thing,
    pub action: Action,
    pub name: String,
    pub service: Option<String>,
    pub reasons: Vec<Reason>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reason {
    pub field: &'static str,
    pub name: Option<String>,
    pub was: Option<String>,
    pub now: Option<String>,
    pub hidden: bool,
    pub line: Option<usize>,
}

struct Fact {
    value: Value,
    quiet: bool,
    mounted: bool,
    line: usize,
}

type Facts = BTreeMap<(&'static str, String), Fact>;
type Contents<'s> = BTreeMap<(Section, &'s str), &'s Value>;

fn contents(stack: &Stack) -> Contents<'_> {
    let contents = stack.contents.iter();
    contents
        .map(|content| ((content.section, content.key.as_str()), &content.value))
        .collect()
}

#[must_use]
pub fn changes(old: &Stack, new: &Stack) -> Vec<Change> {
    let mut out = Vec::new();
    let (old_contents, new_contents) = (contents(old), contents(new));
    for service in &new.services {
        let before = old.services.iter().find(|other| other.name == service.name);
        let (action, reasons) = match before {
            None => (Action::Create, Vec::new()),
            Some(before) => {
                let reasons = compare(
                    &facts(before, &old_contents),
                    &facts(service, &new_contents),
                );
                let in_place = reasons
                    .iter()
                    .all(|reason| KEPT_IN_PLACE.contains(&reason.field));
                let action = if in_place {
                    Action::Keep
                } else {
                    Action::Recreate
                };
                (action, reasons)
            }
        };
        out.push(Change {
            thing: Thing::Container,
            action,
            name: service.container.clone(),
            service: Some(service.name.clone()),
            reasons,
        });
    }
    for service in &old.services {
        if !new.services.iter().any(|other| other.name == service.name) {
            out.push(Change {
                thing: Thing::Container,
                action: Action::Remove,
                name: service.container.clone(),
                service: Some(service.name.clone()),
                reasons: Vec::new(),
            });
        }
    }
    let volumes = |stack: &Stack| -> Vec<(String, bool)> {
        let volumes = stack.volumes.iter();
        volumes.map(|v| (v.name.clone(), v.external)).collect()
    };
    let networks = |stack: &Stack| -> Vec<(String, bool)> {
        let networks = stack.networks.iter();
        networks.map(|n| (n.name.clone(), n.external)).collect()
    };
    resources(Thing::Volume, &volumes(old), &volumes(new), &mut out);
    resources(Thing::Network, &networks(old), &networks(new), &mut out);
    out
}

fn resources(thing: Thing, old: &[(String, bool)], new: &[(String, bool)], out: &mut Vec<Change>) {
    let before: BTreeSet<&str> = old.iter().map(|(name, _)| name.as_str()).collect();
    let after: BTreeSet<&str> = new.iter().map(|(name, _)| name.as_str()).collect();
    let mut push = |action, name: &str| {
        out.push(Change {
            thing,
            action,
            name: name.to_owned(),
            service: None,
            reasons: Vec::new(),
        });
    };
    for (name, external) in new {
        let there = *external || before.contains(name.as_str());
        push(if there { Action::Keep } else { Action::Create }, name);
    }
    for (name, _) in old {
        if !after.contains(name.as_str()) {
            push(Action::Unneeded, name);
        }
    }
}

fn compare(old: &Facts, new: &Facts) -> Vec<Reason> {
    let keys: BTreeSet<_> = old.keys().chain(new.keys()).collect();
    keys.into_iter()
        .filter_map(|key| {
            let (was, now) = (old.get(key), new.get(key));
            if was.map(|fact| &fact.value) == now.map(|fact| &fact.value) {
                return None;
            }
            if let (Some(alone), None) | (None, Some(alone)) = (was, now)
                && alone.mounted
            {
                return None;
            }
            let hidden = [was, now]
                .into_iter()
                .flatten()
                .any(|fact| fact.quiet || fact.value.is_secret());
            let show = |fact: Option<&Fact>| {
                fact.filter(|_| !hidden)
                    .map(|fact| shown(fact.value.expose()))
            };
            let (field, name) = key;
            Some(Reason {
                field,
                name: (!name.is_empty()).then(|| name.clone()),
                was: show(was),
                now: show(now),
                hidden,
                line: now.map(|fact| fact.line),
            })
        })
        .collect()
}

struct Collector<'s> {
    service: &'s Service,
    facts: Facts,
}

impl Collector<'_> {
    fn line(&self, field: &str) -> usize {
        self.service
            .lines
            .get(field)
            .copied()
            .unwrap_or(self.service.line)
    }

    fn put(&mut self, field: &'static str, name: &str, value: Value, line: usize) {
        let fact = Fact {
            value,
            quiet: false,
            mounted: false,
            line,
        };
        self.fact(field, name, fact);
    }

    fn fact(&mut self, field: &'static str, name: &str, fact: Fact) {
        self.facts.insert((field, name.to_owned()), fact);
    }

    fn content(&mut self, field: &'static str, name: &str, value: &Value, line: usize) {
        let quiet = field == FILE_CHANGED;
        let settings = self.facts.get(&(field, name.to_owned()));
        let settings = settings.filter(|fact| !fact.mounted);
        let (value, mounted) = match settings {
            Some(fact) => {
                let both = format!("{}\0{}", fact.value.expose(), value.expose());
                (Value::secret(both), false)
            }
            None => (value.clone(), true),
        };
        let fact = Fact {
            value,
            quiet,
            mounted,
            line,
        };
        self.fact(field, name, fact);
    }

    fn variables(&mut self) {
        let service = self.service;
        let secret = service.env_files.iter().filter(|file| file.secret);
        let secret: BTreeMap<&str, usize> =
            secret.map(|file| (file.name.as_str(), file.line)).collect();
        let mut closed: BTreeMap<&str, String> = BTreeMap::new();
        for variable in &service.variables {
            let file = variable.file.as_deref();
            if let Some(file) = file.filter(|file| secret.contains_key(file)) {
                let written = format!("{}\0{}\0", variable.name, variable.value.expose());
                closed.entry(file).or_default().push_str(&written);
                continue;
            }
            let fact = Fact {
                value: variable.value.clone(),
                quiet: file.is_some(),
                mounted: false,
                line: variable.line,
            };
            self.fact("environment", &variable.name, fact);
        }
        for (file, written) in closed {
            let fact = Fact {
                value: Value::secret(written),
                quiet: true,
                mounted: false,
                line: secret.get(file).copied().unwrap_or(service.line),
            };
            self.fact(FILE_CHANGED, file, fact);
        }
    }

    fn one(&mut self, field: &'static str, name: &str, value: Option<impl ToString>) {
        if let Some(value) = value {
            let line = self.line(field);
            self.put(field, name, Value::plain(value.to_string()), line);
        }
    }

    fn words(&mut self, field: &'static str, name: &str, words: Option<&Vec<Value>>) {
        if let Some(words) = words {
            let line = self.line(field);
            self.put(field, name, joined(words), line);
        }
    }
}

fn joined(words: &[Value]) -> Value {
    let text: Vec<String> = words
        .iter()
        .map(|word| {
            let word = word.expose();
            let simple = !word.is_empty()
                && !word.contains(|c: char| c.is_whitespace() || matches!(c, '"' | '\\'));
            if simple {
                word.to_owned()
            } else {
                format!("{word:?}")
            }
        })
        .collect();
    let text = text.join(" ");
    if words.iter().any(Value::is_secret) {
        Value::secret(text)
    } else {
        Value::plain(text)
    }
}

pub(crate) fn port_address(port: &Port) -> String {
    let published = port
        .published
        .map_or_else(|| "auto".to_owned(), |port| port.to_string());
    match port.address {
        Some(std::net::IpAddr::V6(address)) => format!("[{address}]:{published}"),
        Some(address) => format!("{address}:{published}"),
        None => published,
    }
}

fn source(source: &Source) -> String {
    match source {
        Source::Volume { name, .. } => format!("volume:{name}"),
        Source::File { name, .. } => format!("file:{name}"),
        Source::Folder { name } => format!("folder:{name}"),
        Source::ServerFolder { path } => format!("server_folder:{path}"),
        Source::Content { section, key } => format!("{}:{key}", section.as_str()),
    }
}

fn facts(service: &Service, contents: &Contents<'_>) -> Facts {
    let mut c = Collector {
        service,
        facts: Facts::new(),
    };
    c.one("container_name", "", Some(&service.container));
    let image = &service.image;
    let line = c.line("image");
    c.put("image", "", Value::plain(image.given.as_str()), line);
    c.words("command", "", service.command.as_ref());
    c.words("entrypoint", "", service.entrypoint.as_ref());
    c.variables();
    let files: Vec<&str> = service.env_files.iter().map(|f| f.name.as_str()).collect();
    c.one(
        "env_file",
        "",
        (!files.is_empty()).then(|| files.join(", ")),
    );
    let mut ports: BTreeMap<String, (BTreeSet<String>, usize)> = BTreeMap::new();
    for port in &service.ports {
        ports
            .entry(format!("{}/{}", port.target, port.protocol.as_str()))
            .or_insert_with(|| (BTreeSet::new(), port.line))
            .0
            .insert(port_address(port));
    }
    for (target, (addresses, line)) in ports {
        let addresses: Vec<String> = addresses.into_iter().collect();
        c.put("ports", &target, Value::plain(addresses.join(", ")), line);
    }
    for port in &service.expose {
        let name = format!("{}/{}", port.port, port.protocol.as_str());
        c.one("expose", &name, Some(true));
    }
    for mount in &service.mounts {
        c.put(
            "volumes",
            &mount.target,
            Value::plain(source(&mount.source)),
            mount.line,
        );
        if let Source::File { name, sha256, .. } = &mount.source {
            c.content(FILE_CHANGED, name, sha256, mount.line);
        }
        if let Source::Content { section, key } = &mount.source
            && let Some(value) = contents.get(&(*section, key.as_str()))
        {
            c.content(section.as_str(), key, value, mount.line);
        }
        let mode = if mount.read_only { "ro" } else { "rw" };
        c.put("volume_mode", &mount.target, Value::plain(mode), mount.line);
    }
    for tmpfs in &service.tmpfs {
        let size = tmpfs.size.map(|size| format!("size={size}"));
        c.put(
            "tmpfs",
            &tmpfs.target,
            Value::plain(size.unwrap_or_default()),
            tmpfs.line,
        );
    }
    c.one(
        "network_mode",
        "",
        service.network_mode.map(|mode| match mode {
            NetworkMode::Bridge => "bridge",
            NetworkMode::None => "none",
        }),
    );
    for network in &service.networks {
        let mut aliases = network.aliases.clone();
        aliases.sort();
        c.one("networks", &network.name, Some(aliases.join(", ")));
    }
    for dependency in &service.depends_on {
        let condition = match dependency.condition {
            Condition::ServiceStarted => "service_started",
            Condition::ServiceHealthy => "service_healthy",
            Condition::ServiceCompletedSuccessfully => "service_completed_successfully",
        };
        c.put(
            "depends_on",
            &dependency.service,
            Value::plain(condition),
            dependency.line,
        );
    }
    let restart = match service.restart {
        Restart::No => "no".to_owned(),
        Restart::Always => "always".to_owned(),
        Restart::OnFailure => "on-failure".to_owned(),
    };
    c.one("restart", "", Some(restart));
    if let Some(health) = &service.health {
        c.words("healthcheck", "test", Some(&health.test));
        c.one("healthcheck", "interval", health.interval);
        c.one("healthcheck", "timeout", health.timeout);
        c.one("healthcheck", "start_period", health.start_period);
        c.one("healthcheck", "start_interval", health.start_interval);
        c.one("healthcheck", "retries", health.retries);
    }
    c.one("mem_limit", "", service.memory);
    c.one("cpus", "", service.cpu_millis);
    c.one("pids_limit", "", service.processes);
    c.one("shm_size", "", service.shm_size);
    c.one("user", "", service.user.as_ref());
    c.one("working_dir", "", service.working_dir.as_ref());
    c.one("hostname", "", service.hostname.as_ref());
    c.one("platform", "", service.platform.as_ref());
    c.one("init", "", Some(service.init));
    c.one("read_only", "", Some(service.read_only));
    c.one("stop_grace_period", "", service.stop_grace_period);
    for label in &service.labels {
        c.put("labels", &label.name, label.value.clone(), label.line);
    }
    for name in &service.capabilities {
        c.one("cap_add", name, Some(true));
    }
    for name in &service.cap_drop {
        c.one("cap_drop", name, Some(true));
    }
    c.one("security_opt", "", Some(service.no_new_privileges));
    for limit in &service.ulimits {
        c.one(
            "ulimits",
            &limit.name,
            Some(format!("{}:{}", limit.soft, limit.hard)),
        );
    }
    c.facts
}
