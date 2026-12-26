use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;

use crate::env::{Entry, Reading};
use crate::image::Image;
use crate::reader::{Declared, Reader, StoredFile};
use crate::refusal::{Place, Refusal, Refusals, Why};
use crate::stack::{
    ATTEMPTS_IGNORED, Attachment, Condition, Dependency, EnvFile, EnvironmentVariable, Exposed,
    Health, Label, NetworkMode, Port, Protocol, Restart, Service, Ulimit,
};
use crate::substitute::{Layer, Resolved};
use crate::tree::{Body, Key, Node};
use crate::value::Value;
use crate::words::{self, WordFault};
use crate::{
    ALIAS_LIMIT, ENV_FILE_LIMIT, ITEM_LIMIT, NETWORK_LIMIT, PORT_LIMIT, SERVICE_LIMIT, VALUE_LIMIT,
    VARIABLE_LIMIT, mounts, ports, scalar,
};

const KEYS: &[&str] = &[
    "image",
    "command",
    "entrypoint",
    "environment",
    "env_file",
    "ports",
    "expose",
    "volumes",
    "tmpfs",
    "networks",
    "network_mode",
    "depends_on",
    "restart",
    "healthcheck",
    "mem_limit",
    "cpus",
    "pids_limit",
    "deploy",
    "scale",
    "user",
    "working_dir",
    "hostname",
    "init",
    "read_only",
    "stop_grace_period",
    "labels",
    "container_name",
    "platform",
    "cap_add",
    "cap_drop",
    "security_opt",
    "ulimits",
    "shm_size",
    "configs",
    "secrets",
    "logging",
    "build",
    "extends",
    "privileged",
    "devices",
    "pid",
    "ipc",
    "uts",
    "cgroup",
    "cgroup_parent",
    "userns_mode",
    "volumes_from",
    "external_links",
    "links",
    "profiles",
    "runtime",
    "sysctls",
    "gpus",
];

const UNSUPPORTED: &[&str] = &[
    "annotations",
    "attach",
    "blkio_config",
    "cpu_count",
    "cpu_percent",
    "cpu_period",
    "cpu_quota",
    "cpu_rt_period",
    "cpu_rt_runtime",
    "cpu_shares",
    "cpuset",
    "credential_spec",
    "develop",
    "device_cgroup_rules",
    "dns",
    "dns_opt",
    "dns_search",
    "domainname",
    "extra_hosts",
    "group_add",
    "isolation",
    "label_file",
    "mac_address",
    "mem_reservation",
    "mem_swappiness",
    "memswap_limit",
    "models",
    "oom_kill_disable",
    "oom_score_adj",
    "post_start",
    "pre_start",
    "pre_stop",
    "provider",
    "pull_policy",
    "pull_refresh_after",
    "stdin_open",
    "stop_signal",
    "storage_opt",
    "tty",
    "umask",
    "use_api_socket",
];

const GIVEN: &[&str] = &[
    "CHOWN",
    "DAC_OVERRIDE",
    "FOWNER",
    "FSETID",
    "KILL",
    "NET_BIND_SERVICE",
    "SETGID",
    "SETPCAP",
    "SETUID",
    "SYS_CHROOT",
];
const UNLIMITED: u64 = i64::MAX.unsigned_abs();
const OPEN_FILES_LIMIT: u64 = 1_048_576;
const ULIMITS: &[&str] = &["nofile", "nproc", "core", "memlock", "stack", "fsize"];

fn refused(key: &str) -> Option<Why> {
    Some(match key {
        "logging" => Why::Logging,
        "build" => Why::Build,
        "extends" => Why::Extends,
        "privileged" => Why::Privileged,
        "devices" => Why::Devices,
        "pid" => Why::Pid,
        "ipc" => Why::Ipc,
        "uts" => Why::Uts,
        "cgroup" => Why::Cgroup,
        "cgroup_parent" => Why::CgroupParent,
        "userns_mode" => Why::UsernsMode,
        "volumes_from" => Why::VolumesFrom,
        "external_links" => Why::ExternalLinks,
        "links" => Why::Links,
        "profiles" => Why::Profiles,
        "runtime" => Why::Runtime,
        "sysctls" => Why::Sysctls,
        "gpus" => Why::Gpus,
        _ => return None,
    })
}

fn empty(name: &str, container: String, line: usize) -> Service {
    Service {
        name: name.to_owned(),
        container,
        line,
        lines: BTreeMap::new(),
        image: Image::unknown(),
        command: None,
        entrypoint: None,
        variables: Vec::new(),
        env_files: Vec::new(),
        ports: Vec::new(),
        expose: Vec::new(),
        mounts: Vec::new(),
        tmpfs: Vec::new(),
        network_mode: None,
        networks: Vec::new(),
        depends_on: Vec::new(),
        restart: Restart::No,
        health: None,
        memory: None,
        cpu_millis: None,
        processes: None,
        shm_size: None,
        user: None,
        working_dir: None,
        hostname: None,
        platform: None,
        init: false,
        read_only: false,
        stop_grace_period: None,
        labels: Vec::new(),
        capabilities: Vec::new(),
        cap_drop: Vec::new(),
        no_new_privileges: false,
        ulimits: Vec::new(),
    }
}

pub(crate) fn read(
    reader: &mut Reader<'_>,
    declared: &Declared,
    key: &Key,
    node: &Node,
) -> Service {
    let mut service = if reader.check_key("services", key) {
        let container = format!("{}-{}", declared.set, key.name);
        empty(&key.name, container, key.at.line)
    } else {
        empty("", String::new(), key.at.line)
    };
    let mut container_at = key.at;
    let entries = reader.known_entries("services", node, KEYS, UNSUPPORTED);
    let builds = entries.iter().any(|(name, _, _)| *name == "build");
    let has_image = entries.iter().any(|(name, _, _)| *name == "image");
    if !has_image && !builds && matches!(node.body, Body::Map(_)) {
        reader.refuse_named(key.at, Why::NoImage, &key.name);
    }
    let (mut networks, mut env_files) = (None, None);
    for (name, name_key, value) in entries {
        let line = if name == "image" {
            value.at.line
        } else {
            name_key.at.line
        };
        service.lines.insert(name, line);
        if let Some(why) = refused(name) {
            reader.refuse(name_key.at, why);
            continue;
        }
        match name {
            "networks" => networks = Some(value),
            "env_file" => env_files = Some(value),
            "container_name" => {
                container_at = value.at;
                if let Some(text) = reader.text(name, value) {
                    if text.is_empty() {
                        reader.refuse_value(value.at, Why::BadName, name, "");
                    }
                    service.container = text;
                }
            }
            "volumes" => mounts::volumes(reader, declared, value, &mut service),
            "tmpfs" => mounts::tmpfs(reader, value, &mut service),
            "configs" | "secrets" => {
                mounts::contents(reader, declared, name, value, &mut service);
            }
            "ports" => read_ports(reader, value, &mut service),
            "expose" => read_expose(reader, value, &mut service),
            "deploy" => read_deploy(reader, value, &mut service),
            "depends_on" => read_dependencies(reader, declared, value, &mut service),
            _ => read_simple(reader, name, name_key, value, &mut service),
        }
    }
    if !service.container.is_empty()
        && !reader.check_name("container_name", container_at, &service.container)
    {
        service.container.clear();
    }
    drop_all(&mut service);
    if let Some(node) = env_files {
        read_env_files(reader, node, &mut service);
    }
    match (service.network_mode, networks) {
        (Some(_), Some(node)) => reader.refuse(node.at, Why::NetworkModeAndNetworks),
        (Some(_), None) => {}
        (None, node) => read_networks(reader, declared, node, &mut service),
    }
    check_targets(reader, &service);
    service
}

fn read_simple(
    reader: &mut Reader<'_>,
    name: &'static str,
    key: &Key,
    value: &Node,
    service: &mut Service,
) {
    match name {
        "image" => {
            if let Some(image) = reader.checked(name, value, Why::BadImage, Image::parse) {
                service.image = image;
            }
        }
        "command" => service.command = read_command(reader, name, value),
        "entrypoint" => service.entrypoint = read_command(reader, name, value),
        "environment" => read_environment(reader, value, service),
        "network_mode" => {
            service.network_mode =
                reader.checked(name, value, Why::NetworkMode, |text| match text {
                    "bridge" => Some(NetworkMode::Bridge),
                    "none" => Some(NetworkMode::None),
                    _ => None,
                });
        }
        "restart" => {
            if let Some((restart, attempts)) = reader.checked(name, value, Why::BadRestart, restart)
            {
                service.restart = restart;
                if attempts.is_some() {
                    reader.note(value.at, ATTEMPTS_IGNORED);
                }
            }
        }
        "healthcheck" => service.health = read_health(reader, value),
        "mem_limit" => {
            let found = reader.measured(name, value, Why::BadSize, scalar::size);
            limit(reader, key.at, name, &mut service.memory, found);
        }
        "cpus" => {
            let found = reader.measured(name, value, Why::BadCpus, scalar::cpu_millis);
            limit(reader, key.at, name, &mut service.cpu_millis, found);
        }
        "pids_limit" => {
            let found = reader.checked(name, value, Why::BadNumber, positive);
            limit(reader, key.at, name, &mut service.processes, found);
        }
        "shm_size" => {
            service.shm_size = reader.measured(name, value, Why::BadSize, scalar::size);
        }
        "scale" => read_scale(reader, name, value),
        "user" => {
            service.user = reader.checked(name, value, Why::BadUser, |text| {
                let part = |part: &str| {
                    !part.is_empty()
                        && part
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
                };
                let (user, group) = text.split_once(':').unwrap_or((text, "0"));
                (part(user) && part(group) && text.len() <= 128).then(|| text.to_owned())
            });
        }
        "working_dir" => {
            service.working_dir = reader.checked(name, value, Why::BadPath, scalar::absolute_path);
        }
        "hostname" => {
            service.hostname = reader.checked(name, value, Why::BadName, |text| {
                let label = |label: &str| {
                    !label.is_empty()
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                };
                (text.len() <= 63 && text.split('.').all(label)).then(|| text.to_owned())
            });
        }
        "platform" => {
            service.platform = reader.checked(name, value, Why::BadPlatform, |text| {
                let word = |part: &str| {
                    !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric())
                };
                let parts: Vec<&str> = text.split('/').collect();
                (parts[0] == "linux" && parts.len() <= 3 && parts.iter().all(|part| word(part)))
                    .then(|| text.to_owned())
            });
        }
        "init" => service.init = reader.boolean(name, value).unwrap_or(false),
        "read_only" => service.read_only = reader.boolean(name, value).unwrap_or(false),
        "stop_grace_period" => {
            service.stop_grace_period =
                reader.checked(name, value, Why::BadDuration, scalar::seconds);
        }
        "labels" => read_labels(reader, value, service),
        "cap_add" => service.capabilities = read_capabilities(reader, name, value),
        "cap_drop" => service.cap_drop = read_capabilities(reader, name, value),
        "security_opt" => {
            if !reader.within(name, value, ITEM_LIMIT) {
                return;
            }
            for item in reader.items(name, value) {
                if let Some(option) = reader.text(name, item) {
                    if option == "no-new-privileges:true" {
                        service.no_new_privileges = true;
                    } else {
                        reader.refuse_value(item.at, Why::SecurityOption, name, &option);
                    }
                }
            }
        }
        "ulimits" => read_ulimits(reader, value, service),
        _ => reader
            .refusals
            .push(Refusal::new(key.at, Why::UnsupportedKey).with("key", name)),
    }
}

fn limit<T: PartialEq>(
    reader: &mut Reader<'_>,
    at: Place,
    name: &'static str,
    slot: &mut Option<T>,
    found: Option<T>,
) {
    if slot.is_some() && found.is_some() && *slot != found {
        reader.refuse_named(at, Why::GivenTwice, name);
    }
    if found.is_some() {
        *slot = found;
    }
}

fn positive(text: &str) -> Option<u32> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
        .filter(|number| *number > 0)
}

fn restart(text: &str) -> Option<(Restart, Option<u32>)> {
    Some(match text {
        "no" => (Restart::No, None),
        "always" | "unless-stopped" => (Restart::Always, None),
        "on-failure" => (Restart::OnFailure, None),
        _ => {
            let attempts = positive(text.strip_prefix("on-failure:")?)?;
            (Restart::OnFailure, Some(attempts))
        }
    })
}

fn read_scale(reader: &mut Reader<'_>, field: &'static str, node: &Node) {
    if let Some(text) = reader.text(field, node)
        && text != "1"
    {
        reader.refuse_value(node.at, Why::Scale, field, &text);
    }
}

fn read_command(reader: &mut Reader<'_>, field: &'static str, node: &Node) -> Option<Vec<Value>> {
    if node.is_null() || !reader.within(field, node, ITEM_LIMIT) {
        return None;
    }
    if let Body::List(items) = &node.body {
        if items.is_empty() {
            return empty_command(reader, field, node.at);
        }
        return Some(
            items
                .iter()
                .filter_map(|item| reader.value(field, item))
                .collect(),
        );
    }
    let resolved = reader.resolve(field, node, true)?;
    if resolved.text.len() > VALUE_LIMIT {
        reader.too_long(field, node.at, VALUE_LIMIT);
        return None;
    }
    let (why, near) = match words::split(&resolved) {
        Ok(words) if words.is_empty() => return empty_command(reader, field, node.at),
        Ok(words) if words.len() > ITEM_LIMIT => {
            reader.too_many_items(field, node.at, ITEM_LIMIT);
            return None;
        }
        Ok(words) => return Some(words),
        Err(WordFault::FromVariable) => (Why::AmbiguousCommand, String::new()),
        Err(WordFault::Unclosed) => (Why::BadCommand, String::new()),
        Err(WordFault::Operator(c)) => (Why::BadCommand, c.to_string()),
    };
    reader.refusals.push(
        Refusal::new(node.at, why)
            .with("field", field)
            .with("near", near),
    );
    None
}

fn empty_command<T>(reader: &mut Reader<'_>, field: &'static str, at: Place) -> Option<T> {
    reader
        .refusals
        .push(Refusal::new(at, Why::EmptyCommand).with("field", field));
    None
}

struct Pair {
    name: String,
    value: Option<Value>,
    at: Place,
}

fn pairs(reader: &mut Reader<'_>, field: &'static str, node: &Node) -> Vec<Pair> {
    let mut out: Vec<Pair> = Vec::new();
    match &node.body {
        Body::Map(entries) => {
            for (key, value) in entries {
                let value = if value.is_null() {
                    None
                } else {
                    match reader.value(field, value) {
                        Some(value) => Some(value),
                        None => continue,
                    }
                };
                out.push(Pair {
                    name: key.name.to_string(),
                    value,
                    at: key.at,
                });
            }
        }
        Body::List(items) => {
            let mut seen: HashMap<String, usize> = HashMap::new();
            for item in items {
                let Some(pair) = reader
                    .resolve(field, item, true)
                    .and_then(|resolved| split_pair(reader, field, item.at, resolved))
                else {
                    continue;
                };
                if let Some(first) = seen.insert(pair.name.clone(), item.at.line) {
                    reader.refusals.push(
                        Refusal::new(item.at, Why::RepeatedKey)
                            .with("key", &pair.name)
                            .with("first", first.to_string()),
                    );
                }
                out.push(pair);
            }
        }
        Body::Scalar { .. } => reader.not_a(field, node, "mapping"),
    }
    out
}

fn split_pair(
    reader: &mut Reader<'_>,
    field: &'static str,
    at: Place,
    resolved: Resolved,
) -> Option<Pair> {
    let end = resolved.text.find('=').unwrap_or(resolved.text.len());
    if resolved.secret_in(0..(end + 1).min(resolved.text.len())) {
        reader
            .refusals
            .push(Refusal::new(at, Why::SecretNotAllowed).with("field", field));
        return None;
    }
    let name = resolved.text[..end].to_owned();
    let value = if end < resolved.text.len() {
        let secret = resolved.is_secret();
        Some(reader.sized(field, at, resolved.text[end + 1..].to_owned(), secret)?)
    } else {
        None
    };
    Some(Pair { name, value, at })
}

fn too_many_variables(reader: &mut Reader<'_>, at: Place) {
    reader
        .refusals
        .push(Refusal::new(at, Why::TooManyVariables).with("limit", VARIABLE_LIMIT.to_string()));
}

fn read_environment(reader: &mut Reader<'_>, node: &Node, service: &mut Service) {
    let pairs = pairs(reader, "environment", node);
    if pairs.len() > VARIABLE_LIMIT {
        too_many_variables(reader, node.at);
        return;
    }
    for pair in pairs {
        if !scalar::variable_name(&pair.name) {
            reader.refuse_value(pair.at, Why::BadName, "environment", &pair.name);
            continue;
        }
        let value = match pair.value {
            Some(value) => Some(value),
            None => reader.variable(pair.at, &pair.name),
        };
        if let Some(value) = value {
            service.variables.push(EnvironmentVariable {
                name: pair.name,
                value,
                file: None,
                line: pair.at.line,
            });
        }
    }
}

fn read_labels(reader: &mut Reader<'_>, node: &Node, service: &mut Service) {
    if !reader.within("labels", node, ITEM_LIMIT) {
        return;
    }
    for pair in pairs(reader, "labels", node) {
        if pair.name.is_empty()
            || pair.name.len() > 255
            || pair
                .name
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            reader.refuse_value(pair.at, Why::BadName, "labels", &pair.name);
            continue;
        }
        if pair.name.starts_with("com.docker.compose") {
            reader.refuse_named(pair.at, Why::ReservedLabel, &pair.name);
            continue;
        }
        service.labels.push(Label {
            name: pair.name,
            value: pair.value.unwrap_or_else(|| Value::plain("")),
            line: pair.at.line,
        });
    }
}

fn read_env_files(reader: &mut Reader<'_>, node: &Node, service: &mut Service) {
    let explicit: Layer = service
        .variables
        .iter()
        .map(|variable| (variable.name.clone(), variable.value.clone()))
        .collect();
    let mut above = Layer::new();
    let mut found: BTreeMap<String, EnvironmentVariable> = BTreeMap::new();
    let items: Vec<&Node> = match &node.body {
        Body::List(items) => items.iter().map(|item| &**item).collect(),
        _ => vec![node],
    };
    if let Some(item) = items.get(ENV_FILE_LIMIT) {
        reader.refusals.push(
            Refusal::new(item.at, Why::TooManyEnvFiles).with("limit", ENV_FILE_LIMIT.to_string()),
        );
        return;
    }
    for item in items {
        let Some((at, name, required)) = env_file(reader, item) else {
            continue;
        };
        if let Some(first) = service.env_files.iter().find(|file| file.name == name) {
            reader.refusals.push(
                Refusal::new(at, Why::RepeatedKey)
                    .with("key", &name)
                    .with("first", first.line.to_string()),
            );
            continue;
        }
        let stored = reader.files.get(name.as_str()).copied();
        if stored.is_none() && required {
            reader.refuse_named(at, Why::MissingFile, &name);
        }
        service.env_files.push(EnvFile {
            name,
            missing: stored.is_none(),
            secret: stored.is_some_and(|file| file.secret),
            line: at.line,
        });
        if reader.refusals.stopped() {
            reader.refusals.doubt();
        } else if let Some(file) = stored {
            for entry in env_entries(reader, at, file, &explicit, &mut above) {
                let variable = EnvironmentVariable {
                    name: entry.name.clone(),
                    value: entry.value,
                    file: Some(file.name.to_owned()),
                    line: at.line,
                };
                found.insert(entry.name, variable);
            }
        }
    }
    found.retain(|name, _| !explicit.contains_key(name));
    service.variables.extend(found.into_values());
    if service.variables.len() > VARIABLE_LIMIT {
        too_many_variables(reader, node.at);
    }
}

fn env_file(reader: &mut Reader<'_>, item: &Node) -> Option<(Place, String, bool)> {
    let mut path = Some(item);
    let mut required = true;
    if matches!(item.body, Body::Map(_)) {
        path = None;
        for (key, _, value) in
            reader.known_entries("env_file", item, &["path", "required"], &["format"])
        {
            if key == "path" {
                path = Some(value);
            } else {
                required = reader.boolean(key, value).unwrap_or(true);
            }
        }
        if path.is_none() {
            reader.wrong_shape(item.at, "env_file", "path");
        }
    }
    let path = path?;
    let text = reader.text("env_file", path)?;
    let name = reader.beside("env_file", path.at, &text)?;
    Some((path.at, name, required))
}

fn env_entries(
    reader: &mut Reader<'_>,
    at: Place,
    file: &StoredFile<'_>,
    explicit: &Layer,
    above: &mut Layer,
) -> Vec<Entry> {
    let Ok(text) = std::str::from_utf8(file.content) else {
        reader.refuse_named(at, Why::NotText, file.name);
        return Vec::new();
    };
    let mut refusals = Refusals::default();
    let entries = Reading {
        text,
        secret: file.secret,
        outer: &[&reader.variables, explicit],
        above,
        budget: &mut reader.budget,
        refusals: &mut refusals,
    }
    .entries();
    if file.secret {
        refusals.without_text();
    }
    reader.refusals.absorb(file.name, refusals);
    entries
}

fn read_ports(reader: &mut Reader<'_>, node: &Node, service: &mut Service) {
    for item in reader.items("ports", node) {
        let mapping = if matches!(item.body, Body::Map(_)) {
            long_port(reader, item)
        } else {
            reader.checked("ports", item, Why::BadPort, ports::mapping)
        };
        let Some(mapping) = mapping else { continue };
        if service.ports.len() + mapping.target.count() > PORT_LIMIT {
            too_many_ports(reader, item.at);
            return;
        }
        for (step, target) in (mapping.target.first..=mapping.target.last).enumerate() {
            let published = mapping
                .published
                .as_ref()
                .and_then(|published| (published.first..=published.last).nth(step));
            service.ports.push(Port {
                address: mapping.address,
                published,
                target,
                protocol: mapping.protocol,
                line: item.at.line,
            });
        }
    }
}

fn too_many_ports(reader: &mut Reader<'_>, at: Place) {
    reader
        .refusals
        .push(Refusal::new(at, Why::TooManyPorts).with("limit", PORT_LIMIT.to_string()));
}

fn long_port(reader: &mut Reader<'_>, node: &Node) -> Option<ports::Mapping> {
    let before = reader.refusals.doubts();
    let (mut address, mut published, mut target) = (None, None, None);
    let mut protocol = Protocol::Tcp;
    for (key, _, value) in reader.known_entries(
        "ports",
        node,
        &["target", "published", "host_ip", "protocol"],
        &["mode", "name", "app_protocol"],
    ) {
        match key {
            "target" => target = reader.checked(key, value, Why::BadPort, ports::number),
            "published" => published = reader.checked(key, value, Why::BadPort, ports::number),
            "host_ip" => {
                address =
                    reader.checked(key, value, Why::BadPort, |text| text.parse::<IpAddr>().ok());
            }
            _ => {
                if let Some(found) = reader.checked(key, value, Why::BadPort, ports::protocol) {
                    protocol = found;
                }
            }
        }
    }
    if reader.refusals.doubts() > before {
        return None;
    }
    let Some(target) = target else {
        reader.wrong_shape(node.at, "ports", "target");
        return None;
    };
    let single = |port| ports::Numbers {
        first: port,
        last: port,
    };
    Some(ports::Mapping {
        address,
        published: published.map(single),
        target: single(target),
        protocol,
    })
}

fn read_expose(reader: &mut Reader<'_>, node: &Node, service: &mut Service) {
    for item in reader.items("expose", node) {
        let Some((numbers, protocol)) =
            reader.checked("expose", item, Why::BadPort, ports::exposed)
        else {
            continue;
        };
        if service.expose.len() + numbers.count() > PORT_LIMIT {
            too_many_ports(reader, item.at);
            return;
        }
        service
            .expose
            .extend((numbers.first..=numbers.last).map(|port| Exposed { port, protocol }));
    }
}

fn read_networks(
    reader: &mut Reader<'_>,
    declared: &Declared,
    node: Option<&Node>,
    service: &mut Service,
) {
    let mut wanted: Vec<(Place, String, Option<&Node>)> = Vec::new();
    match node.map(|node| &node.body) {
        None => {}
        Some(Body::List(items)) => {
            let mut seen = HashSet::new();
            for item in items {
                if let Some(name) = reader.text("networks", item) {
                    if !seen.insert(name.clone()) {
                        reader.refuse_named(item.at, Why::DuplicateName, &name);
                    }
                    wanted.push((item.at, name, None));
                }
            }
        }
        Some(Body::Map(entries)) => {
            wanted.extend(entries.iter().map(|(key, options)| {
                (
                    key.at,
                    key.name.to_string(),
                    (!options.is_null()).then_some(&**options),
                )
            }));
        }
        Some(Body::Scalar { .. }) => {
            if let Some(node) = node {
                reader.not_a("networks", node, "list");
            }
            return;
        }
    }
    if let Some((at, _, _)) = wanted.get(NETWORK_LIMIT) {
        reader
            .refusals
            .push(Refusal::new(*at, Why::TooManyNetworks).with("limit", NETWORK_LIMIT.to_string()));
        return;
    }
    let mut left = ALIAS_LIMIT;
    if wanted.is_empty() {
        wanted.push((Place::START, "default".to_owned(), None));
    }
    for (at, network, options) in wanted {
        let Some(name) = declared.networks.get(&network) else {
            reader.refuse_named(at, Why::UndeclaredNetwork, &network);
            continue;
        };
        if name.is_empty() {
            reader.refusals.doubt();
        }
        let mut aliases = vec![service.name.clone()];
        let mut seen = HashSet::from([service.name.clone()]);
        if let Some(options) = options {
            for (_, _, list) in reader.known_entries(
                "networks",
                options,
                &["aliases"],
                &[
                    "driver_opts",
                    "gw_priority",
                    "interface_name",
                    "ipv4_address",
                    "ipv6_address",
                    "link_local_ips",
                    "mac_address",
                    "priority",
                    "use_service_name_alias",
                ],
            ) {
                for item in reader.items("aliases", list) {
                    let Some(fewer) = left.checked_sub(1) else {
                        reader.refusals.push(
                            Refusal::new(item.at, Why::TooManyAliases)
                                .with("limit", ALIAS_LIMIT.to_string()),
                        );
                        return;
                    };
                    left = fewer;
                    if let Some(alias) = reader.text("aliases", item)
                        && check_alias(reader, item.at, &alias)
                        && seen.insert(alias.clone())
                    {
                        aliases.push(alias);
                    }
                }
            }
        }
        service.networks.push(Attachment {
            name: name.clone(),
            network,
            aliases,
        });
    }
}

fn check_alias(reader: &mut Reader<'_>, at: Place, alias: &str) -> bool {
    let fits = scalar::engine_name(alias, true);
    if !fits {
        reader.refuse_value(at, Why::BadName, "aliases", alias);
    }
    fits
}

fn read_dependencies(
    reader: &mut Reader<'_>,
    declared: &Declared,
    node: &Node,
    service: &mut Service,
) {
    if !reader.within("depends_on", node, SERVICE_LIMIT) {
        return;
    }
    let mut wanted: Vec<(Place, String, Condition)> = Vec::new();
    match &node.body {
        Body::List(items) => {
            for item in items {
                if let Some(name) = reader.text("depends_on", item) {
                    wanted.push((item.at, name, Condition::ServiceStarted));
                }
            }
        }
        _ => {
            for (key, options) in reader.entries("depends_on", node) {
                let mut condition = None;
                for (option, option_key, value) in reader.known_entries(
                    "depends_on",
                    options,
                    &["condition", "required", "restart"],
                    &[],
                ) {
                    if option == "condition" {
                        condition =
                            reader.checked(option, value, Why::BadCondition, |text| match text {
                                "service_started" => Some(Condition::ServiceStarted),
                                "service_healthy" => Some(Condition::ServiceHealthy),
                                "service_completed_successfully" => {
                                    Some(Condition::ServiceCompletedSuccessfully)
                                }
                                _ => None,
                            });
                        if condition.is_none() {
                            condition = Some(Condition::ServiceStarted);
                        }
                    } else if reader.boolean(option, value) == Some(option == "restart") {
                        reader.refusals.push(
                            Refusal::new(option_key.at, Why::UnsupportedKey).with("key", option),
                        );
                    }
                }
                let Some(condition) = condition else {
                    if matches!(options.body, Body::Map(_)) {
                        reader.wrong_shape(key.at, "depends_on", "condition");
                    }
                    continue;
                };
                wanted.push((key.at, key.name.to_string(), condition));
            }
        }
    }
    for (at, name, condition) in wanted {
        if !declared.services.contains(&name) {
            reader.refuse_named(at, Why::UnknownService, &name);
        } else if service.depends_on.iter().any(|other| other.service == name) {
            reader.refuse_named(at, Why::DuplicateName, &name);
        } else {
            service.depends_on.push(Dependency {
                service: name,
                condition,
                line: at.line,
            });
        }
    }
}

fn read_health(reader: &mut Reader<'_>, node: &Node) -> Option<Health> {
    let mut health = Health::default();
    let mut off = false;
    let entries = reader.known_entries(
        "healthcheck",
        node,
        &[
            "test",
            "interval",
            "timeout",
            "start_period",
            "start_interval",
            "retries",
            "disable",
        ],
        &[],
    );
    let tested = entries.iter().any(|(key, _, _)| *key == "test");
    for (key, _, value) in entries {
        match key {
            "test" => health.test = read_test(reader, value).unwrap_or_default(),
            "retries" => {
                health.retries = reader.checked(key, value, Why::BadNumber, positive);
            }
            "disable" => off = reader.boolean(key, value).unwrap_or(false),
            _ => {
                let time = reader.checked(key, value, Why::BadDuration, scalar::seconds);
                match key {
                    "interval" => health.interval = time,
                    "timeout" => health.timeout = time,
                    "start_period" => health.start_period = time,
                    _ => health.start_interval = time,
                }
            }
        }
    }
    if off {
        return Some(Health {
            test: vec![Value::plain("NONE")],
            ..Health::default()
        });
    }
    if !tested && matches!(node.body, Body::Map(_)) {
        reader.refuse_value(node.at, Why::BadHealthcheck, "test", "");
    }
    Some(health)
}

fn read_test(reader: &mut Reader<'_>, node: &Node) -> Option<Vec<Value>> {
    if !reader.within("test", node, ITEM_LIMIT) {
        return None;
    }
    let Body::List(items) = &node.body else {
        let command = reader.value("test", node)?;
        return Some(vec![Value::plain("CMD-SHELL"), command]);
    };
    let Some((first, rest)) = items.split_first() else {
        reader.refuse(node.at, Why::BadHealthcheck);
        return None;
    };
    let kind = reader.text("test", first)?;
    let mut test = vec![Value::plain(kind.as_str())];
    test.extend(rest.iter().filter_map(|item| reader.value("test", item)));
    match (kind.as_str(), rest.len()) {
        ("NONE", 0) | ("CMD", 1..) | ("CMD-SHELL", 1) => Some(test),
        _ => {
            reader.refuse_value(first.at, Why::BadHealthcheck, "test", &kind);
            None
        }
    }
}

fn read_deploy(reader: &mut Reader<'_>, node: &Node, service: &mut Service) {
    for (key, node) in deploy_entries(reader, "deploy", node, &["replicas", "resources"]) {
        if key == "replicas" {
            read_scale(reader, "replicas", node);
            continue;
        }
        for (_, node) in deploy_entries(reader, "resources", node, &["limits"]) {
            for (key, value) in deploy_entries(reader, "limits", node, &["cpus", "memory", "pids"])
            {
                let line = match key {
                    "memory" => "mem_limit",
                    "pids" => "pids_limit",
                    _ => key,
                };
                service.lines.entry(line).or_insert(value.at.line);
                match key {
                    "cpus" => {
                        let found = reader.measured(key, value, Why::BadCpus, scalar::cpu_millis);
                        limit(reader, value.at, key, &mut service.cpu_millis, found);
                    }
                    "memory" => {
                        let found = reader.measured(key, value, Why::BadSize, scalar::size);
                        limit(reader, value.at, key, &mut service.memory, found);
                    }
                    _ => {
                        let found = reader.checked(key, value, Why::BadNumber, positive);
                        limit(reader, value.at, key, &mut service.processes, found);
                    }
                }
            }
        }
    }
}

fn deploy_entries<'n>(
    reader: &mut Reader<'_>,
    field: &'static str,
    node: &'n Node,
    known: &'static [&'static str],
) -> Vec<(&'static str, &'n Node)> {
    let mut out = Vec::new();
    for (key, value) in reader.entries(field, node) {
        if key.name.starts_with("x-") {
            continue;
        }
        match known.iter().find(|known| **known == &*key.name) {
            Some(name) => out.push((*name, &**value)),
            None => reader
                .refusals
                .push(Refusal::new(key.at, Why::Deploy).with("key", &*key.name)),
        }
    }
    out
}

fn drop_all(service: &mut Service) {
    if service.cap_drop.iter().any(|name| name == "ALL") {
        service.cap_drop = GIVEN
            .iter()
            .filter(|given| !service.capabilities.iter().any(|name| name == *given))
            .map(|given| (*given).to_owned())
            .collect();
    }
}

fn read_capabilities(reader: &mut Reader<'_>, field: &'static str, node: &Node) -> Vec<String> {
    let mut out = Vec::new();
    if !reader.within(field, node, ITEM_LIMIT) {
        return out;
    }
    let mut seen = HashSet::new();
    for item in reader.items(field, node) {
        let found = reader.checked(field, item, Why::BadName, |text| {
            let name = text.to_ascii_uppercase();
            let name = name.strip_prefix("CAP_").unwrap_or(&name);
            let fits = !name.is_empty()
                && name.len() <= 32
                && name.chars().all(|c| c.is_ascii_uppercase() || c == '_');
            fits.then(|| name.to_owned())
        });
        if let Some(name) = found
            && seen.insert(name.clone())
        {
            out.push(name);
        }
    }
    out
}

fn ulimit(reader: &mut Reader<'_>, name: &str, node: &Node) -> Option<u64> {
    let found = reader.checked("ulimits", node, Why::BadNumber, |text| match text {
        "-1" => Some(UNLIMITED),
        _ => text.parse().ok().filter(|number| *number <= UNLIMITED),
    })?;
    if name == "nofile" && found > OPEN_FILES_LIMIT {
        reader.refusals.push(
            Refusal::new(node.at, Why::TooManyOpenFiles)
                .with("limit", OPEN_FILES_LIMIT.to_string()),
        );
        return None;
    }
    Some(found)
}

fn read_ulimits(reader: &mut Reader<'_>, node: &Node, service: &mut Service) {
    for (key, value) in reader.entries("ulimits", node) {
        if !ULIMITS.contains(&&*key.name) {
            reader
                .refusals
                .push(Refusal::new(key.at, Why::UnsupportedKey).with("key", &*key.name));
            continue;
        }
        let (mut soft, mut hard) = (None, None);
        if matches!(value.body, Body::Map(_)) {
            let sides = reader.known_entries("ulimits", value, &["soft", "hard"], &[]);
            if sides.len() < 2 {
                reader.wrong_shape(value.at, "ulimits", "soft, hard");
            }
            for (side, _, value) in sides {
                let found = ulimit(reader, &key.name, value);
                if side == "soft" {
                    soft = found;
                } else {
                    hard = found;
                }
            }
        } else {
            soft = ulimit(reader, &key.name, value);
            hard = soft;
        }
        let (Some(soft), Some(hard)) = (soft, hard) else {
            continue;
        };
        if soft > hard {
            let shown = if soft == UNLIMITED {
                "-1".to_owned()
            } else {
                soft.to_string()
            };
            reader.refuse_value(value.at, Why::BadNumber, "ulimits", &shown);
        }
        service.ulimits.push(Ulimit {
            name: key.name.to_string(),
            soft,
            hard,
        });
    }
}

fn check_targets(reader: &mut Reader<'_>, service: &Service) {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mounts = service.mounts.iter().map(|m| (&m.target, m.line));
    let tmpfs = service.tmpfs.iter().map(|t| (&t.target, t.line));
    for (target, line) in mounts.chain(tmpfs) {
        if let Some(first) = seen.insert(target, line) {
            reader.refusals.push(
                Refusal::new(Place { line, column: 1 }, Why::DuplicateTarget)
                    .with("path", target)
                    .with("first", first.to_string()),
            );
        }
    }
}

fn overlap(one: Option<IpAddr>, other: Option<IpAddr>) -> bool {
    let (Some(one), Some(other)) = (one, other) else {
        return true;
    };
    let (one, other) = (one.to_canonical(), other.to_canonical());
    one == other
        || one.is_ipv4() == other.is_ipv4() && (one.is_unspecified() || other.is_unspecified())
}

pub(crate) fn check_together(
    reader: &mut Reader<'_>,
    services: &[Service],
    owners: &[usize],
    clear: &mut [bool],
) {
    mounts::settle_files(reader, services, owners, clear);
    let twice = reader.unique_names(
        "container_name",
        services.iter().map(|service| {
            let line = service.lines.get("container_name").copied();
            (&service.container, line.unwrap_or(service.line))
        }),
    );
    for index in twice {
        clear[index] = false;
    }
    let mut taken: HashMap<(u16, Protocol), Vec<(usize, &Port)>> = HashMap::new();
    let ports = services.iter().enumerate();
    for (index, port) in ports.flat_map(|(index, s)| s.ports.iter().map(move |port| (index, port)))
    {
        let Some(published) = port.published else {
            continue;
        };
        let others = taken.entry((published, port.protocol)).or_default();
        let first = others
            .iter()
            .find(|(owner, other)| *owner != index || overlap(other.address, port.address));
        if let Some((_, first)) = first {
            clear[index] = false;
            reader.refusals.push(
                Refusal::new(
                    Place {
                        line: port.line,
                        column: 1,
                    },
                    Why::PortTaken,
                )
                .with("port", published.to_string())
                .with("first", first.line.to_string()),
            );
        }
        others.push((index, port));
    }
}
