use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::refusal::shown;
use crate::stack::{Condition, NetworkMode, Port, Restart, Service, Source, Stack};
use crate::value::Value;

const KEPT_IN_PLACE: &[&str] = &["depends_on", "platform"];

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
    line: usize,
}

type Facts = BTreeMap<(&'static str, String), Fact>;

#[must_use]
pub fn changes(old: &Stack, new: &Stack) -> Vec<Change> {
    let mut out = Vec::new();
    for service in &new.services {
        let before = old.services.iter().find(|other| other.name == service.name);
        let (action, reasons) = match before {
            None => (Action::Create, Vec::new()),
            Some(before) => {
                let reasons = compare(&facts(before), &facts(service));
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
            let hidden = [was, now]
                .into_iter()
                .flatten()
                .any(|fact| fact.value.is_secret());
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
        self.facts
            .insert((field, name.to_owned()), Fact { value, line });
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

fn source(source: &Source) -> Value {
    Value::plain(match source {
        Source::Volume { name, .. } => format!("volume:{name}"),
        Source::File { name, .. } => format!("file:{name}"),
        Source::Folder { name } => format!("folder:{name}"),
        Source::ServerFolder { path } => format!("server_folder:{path}"),
        Source::Content { value, .. } => {
            let text = format!("content:{}", value.expose());
            return if value.is_secret() {
                Value::secret(text)
            } else {
                Value::plain(text)
            };
        }
    })
}

fn facts(service: &Service) -> Facts {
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
    for variable in &service.environment {
        c.put(
            "environment",
            &variable.name,
            variable.value.clone(),
            variable.line,
        );
    }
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
        c.put("volumes", &mount.target, source(&mount.source), mount.line);
        let mode = if mount.read_only { "ro" } else { "rw" };
        c.put("volume_mode", &mount.target, Value::plain(mode), mount.line);
    }
    for tmpfs in &service.tmpfs {
        let size = tmpfs.size.map(|size| format!("size={size}"));
        let mode = tmpfs.mode.map(|mode| format!("mode={mode:o}"));
        let options: Vec<String> = size.into_iter().chain(mode).collect();
        c.put(
            "tmpfs",
            &tmpfs.target,
            Value::plain(options.join(",")),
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
        Restart::UnlessStopped => "unless-stopped".to_owned(),
        Restart::OnFailure { attempts: None } => "on-failure".to_owned(),
        Restart::OnFailure {
            attempts: Some(attempts),
        } => format!("on-failure:{attempts}"),
    };
    c.one("restart", "", Some(restart));
    if let Some(check) = &service.healthcheck {
        c.one("healthcheck", "disable", check.disabled.then_some(true));
        c.words("healthcheck", "test", check.test.as_ref());
        c.one("healthcheck", "interval", check.interval_ms);
        c.one("healthcheck", "timeout", check.timeout_ms);
        c.one("healthcheck", "start_period", check.start_period_ms);
        c.one("healthcheck", "start_interval", check.start_interval_ms);
        c.one("healthcheck", "retries", check.retries);
    }
    c.one("mem_limit", "", service.memory);
    c.one("cpus", "", service.cpu_millis);
    c.one("pids_limit", "", service.pids);
    c.one("shm_size", "", service.shm_size);
    c.one("user", "", service.user.as_ref());
    c.one("working_dir", "", service.working_dir.as_ref());
    c.one("hostname", "", service.hostname.as_ref());
    c.one("platform", "", service.platform.as_ref());
    c.one("init", "", Some(service.init));
    c.one("read_only", "", Some(service.read_only));
    c.one("stop_grace_period", "", service.stop_grace_ms);
    for label in &service.labels {
        c.put("labels", &label.name, label.value.clone(), label.line);
    }
    for name in &service.cap_add {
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
