use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;

use crate::image::Image;
use crate::reader::{Declared, Reader};
use crate::refusal::{Place, Refusal, Why};
use crate::stack::{
    Attachment, Condition, Dependency, EnvFile, EnvironmentVariable, Exposed, Healthcheck, Label,
    NetworkMode, Port, Protocol, Restart, Service, Ulimit,
};
use crate::substitute::Resolved;
use crate::tree::{Body, Key, Node};
use crate::value::Value;
use crate::words::{self, WordFault};
use crate::{PORT_LIMIT, VALUE_LIMIT, VARIABLE_LIMIT, mounts, ports, scalar};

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
    "pre_stop",
    "provider",
    "pull_policy",
    "stdin_open",
    "stop_signal",
    "storage_opt",
    "tty",
    "use_api_socket",
];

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
        environment: Vec::new(),
        env_files: Vec::new(),
        ports: Vec::new(),
        expose: Vec::new(),
        mounts: Vec::new(),
        tmpfs: Vec::new(),
        network_mode: None,
        networks: Vec::new(),
        depends_on: Vec::new(),
        restart: Restart::No,
        healthcheck: None,
        memory: None,
        cpu_millis: None,
        pids: None,
        shm_size: None,
        user: None,
        working_dir: None,
        hostname: None,
        platform: None,
        init: false,
        read_only: false,
        stop_grace_ms: None,
        labels: Vec::new(),
        cap_add: Vec::new(),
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
    let container = format!("{}-{}", declared.set, key.name);
    let mut service = empty(&key.name, container, key.at.line);
    let mut container_at = key.at;
    let entries = reader.known_entries("services", node, KEYS, UNSUPPORTED);
    let builds = entries.iter().any(|(name, _, _)| *name == "build");
    let has_image = entries.iter().any(|(name, _, _)| *name == "image");
    if !has_image && !builds && matches!(node.body, Body::Map(_)) {
        reader.refuse_named(key.at, Why::NoImage, &key.name);
    }
    let mut networks = None;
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
            "container_name" => {
                container_at = value.at;
                if let Some(name) = reader.text(name, value) {
                    service.container = name;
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
    reader.check_name("container_name", container_at, &service.container);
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
        "env_file" => read_env_files(reader, value, service),
        "network_mode" => {
            service.network_mode =
                reader.checked(name, value, Why::NetworkMode, |text| match text {
                    "bridge" => Some(NetworkMode::Bridge),
                    "none" => Some(NetworkMode::None),
                    _ => None,
                });
        }
        "restart" => {
            if let Some(restart) = reader.checked(name, value, Why::BadRestart, restart) {
                service.restart = restart;
            }
        }
        "healthcheck" => service.healthcheck = Some(read_healthcheck(reader, value)),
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
            limit(reader, key.at, name, &mut service.pids, found);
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
            service.stop_grace_ms =
                reader.checked(name, value, Why::BadDuration, scalar::duration_ms);
        }
        "labels" => read_labels(reader, value, service),
        "cap_add" => service.cap_add = read_capabilities(reader, name, value),
        "cap_drop" => service.cap_drop = read_capabilities(reader, name, value),
        "security_opt" => {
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

fn restart(text: &str) -> Option<Restart> {
    Some(match text {
        "no" => Restart::No,
        "always" => Restart::Always,
        "unless-stopped" => Restart::UnlessStopped,
        "on-failure" => Restart::OnFailure { attempts: None },
        _ => Restart::OnFailure {
            attempts: Some(positive(text.strip_prefix("on-failure:")?)?),
        },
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
    if let Body::List(items) = &node.body {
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

fn read_environment(reader: &mut Reader<'_>, node: &Node, service: &mut Service) {
    let pairs = pairs(reader, "environment", node);
    if pairs.len() > VARIABLE_LIMIT {
        reader.refusals.push(
            Refusal::new(node.at, Why::TooManyVariables).with("limit", VARIABLE_LIMIT.to_string()),
        );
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
            service.environment.push(EnvironmentVariable {
                name: pair.name,
                value,
                line: pair.at.line,
            });
        }
    }
}

fn read_labels(reader: &mut Reader<'_>, node: &Node, service: &mut Service) {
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
        if pair.name.starts_with("com.docker.compose.") {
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
    let items: Vec<&Node> = match &node.body {
        Body::List(items) => items.iter().map(|item| &**item).collect(),
        _ => vec![node],
    };
    for item in items {
        let mut path = Some(item);
        if matches!(item.body, Body::Map(_)) {
            path = None;
            for (key, name, value) in
                reader.known_entries("env_file", item, &["path", "required"], &["format"])
            {
                if key == "path" {
                    path = Some(value);
                } else if reader.boolean(key, value) == Some(false) {
                    reader
                        .refusals
                        .push(Refusal::new(name.at, Why::UnsupportedKey).with("key", key));
                }
            }
            if path.is_none() {
                reader.wrong_shape(item.at, "env_file", "path");
            }
        }
        let Some(path) = path else { continue };
        if let Some(name) = reader.stored_file("env_file", path) {
            service.env_files.push(EnvFile {
                name,
                line: path.at.line,
            });
        }
    }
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
    let before = reader.refusals.count();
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
    if reader.refusals.count() > before {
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
    if wanted.is_empty() {
        wanted.push((Place::START, "default".to_owned(), None));
    }
    for (at, network, options) in wanted {
        let Some(name) = declared.networks.get(&network) else {
            reader.refuse_named(at, Why::UndeclaredNetwork, &network);
            continue;
        };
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
                ],
            ) {
                for item in reader.items("aliases", list) {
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

fn read_healthcheck(reader: &mut Reader<'_>, node: &Node) -> Healthcheck {
    let mut check = Healthcheck::default();
    for (key, _, value) in reader.known_entries(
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
    ) {
        match key {
            "test" => read_test(reader, value, &mut check),
            "retries" => {
                check.retries = reader.checked(key, value, Why::BadNumber, positive);
            }
            "disable" => check.disabled |= reader.boolean(key, value).unwrap_or(false),
            _ => {
                let time = reader.checked(key, value, Why::BadDuration, scalar::duration_ms);
                match key {
                    "interval" => check.interval_ms = time,
                    "timeout" => check.timeout_ms = time,
                    "start_period" => check.start_period_ms = time,
                    _ => check.start_interval_ms = time,
                }
            }
        }
    }
    check
}

fn read_test(reader: &mut Reader<'_>, node: &Node, check: &mut Healthcheck) {
    let Body::List(items) = &node.body else {
        if let Some(command) = reader.value("test", node) {
            check.test = Some(vec![Value::plain("CMD-SHELL"), command]);
        }
        return;
    };
    let Some((first, rest)) = items.split_first() else {
        reader.refuse(node.at, Why::BadHealthcheck);
        return;
    };
    let Some(kind) = reader.text("test", first) else {
        return;
    };
    let mut test = vec![Value::plain(kind.as_str())];
    test.extend(rest.iter().filter_map(|item| reader.value("test", item)));
    match (kind.as_str(), rest.len()) {
        ("NONE", 0) => check.disabled = true,
        ("CMD", 1..) | ("CMD-SHELL", 1) => check.test = Some(test),
        _ => reader.refuse_value(first.at, Why::BadHealthcheck, "test", &kind),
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
                        limit(reader, value.at, key, &mut service.pids, found);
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

fn read_capabilities(reader: &mut Reader<'_>, field: &'static str, node: &Node) -> Vec<String> {
    let mut out = Vec::new();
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

fn read_ulimits(reader: &mut Reader<'_>, node: &Node, service: &mut Service) {
    let number = |text: &str| text.parse::<i64>().ok().filter(|number| *number >= -1);
    for (key, value) in reader.entries("ulimits", node) {
        if key.name.is_empty()
            || key.name.len() > 32
            || !key.name.chars().all(|c| c.is_ascii_lowercase())
        {
            reader.refuse_value(key.at, Why::BadName, "ulimits", &key.name);
            continue;
        }
        let (mut soft, mut hard) = (None, None);
        if matches!(value.body, Body::Map(_)) {
            for (side, _, value) in reader.known_entries("ulimits", value, &["soft", "hard"], &[]) {
                let found = reader.checked("ulimits", value, Why::BadNumber, number);
                if side == "soft" {
                    soft = found;
                } else {
                    hard = found;
                }
            }
            if soft.is_none() || hard.is_none() {
                reader.wrong_shape(value.at, "ulimits", "soft, hard");
                continue;
            }
        } else {
            soft = reader.checked("ulimits", value, Why::BadNumber, number);
            hard = soft;
        }
        let (Some(soft), Some(hard)) = (soft, hard) else {
            continue;
        };
        if hard != -1 && (soft == -1 || soft > hard) {
            reader.refuse_value(value.at, Why::BadNumber, "ulimits", &soft.to_string());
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

pub(crate) fn check_together(reader: &mut Reader<'_>, services: &[Service]) {
    mounts::settle_files(reader, services);
    reader.unique_names(
        "container_name",
        services.iter().map(|service| {
            let line = service.lines.get("container_name").copied();
            (&service.container, line.unwrap_or(service.line))
        }),
    );
    let mut taken: HashMap<(u16, Protocol), Vec<&Port>> = HashMap::new();
    let everywhere =
        |address: &Option<IpAddr>| address.is_none_or(|address| address.is_unspecified());
    for port in services.iter().flat_map(|service| &service.ports) {
        let Some(published) = port.published else {
            continue;
        };
        let others = taken.entry((published, port.protocol)).or_default();
        if let Some(first) = others.iter().find(|other| {
            other.address == port.address || everywhere(&other.address) || everywhere(&port.address)
        }) {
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
        others.push(port);
    }
}
