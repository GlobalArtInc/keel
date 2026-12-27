use std::collections::BTreeMap;
use std::net::IpAddr;
use std::num::NonZeroU16;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel_containers_compose::{
    self as compose, Content, Mount, NetworkMode, Service, Source, Stack,
};
use keel_containers_rules::names::{
    AdoptedName, CapabilityName, ContainerPath, Digest, FileName, Folder, Hostname, ImageRef,
    LabelName, Name, RunAs, Text, VariableName,
};
use keel_containers_rules::policy::{Policy, SITE_USERS};
use keel_containers_rules::ports::{Port, Protocol, is_address_of_a_server, is_closed};
use keel_containers_rules::refusal::Refusal;
use keel_containers_rules::spec::{
    FileMount, FolderMount, Health, Image, Label, Network, Restart, Spec, Tmpfs, Ulimit,
    UlimitName, Variable, VolumeMount,
};

use crate::check::ERROR_READER;
use crate::refusal::{
    FILE_NAME, PORT_AUTO, PORT_CLOSED, PORT_OUTSIDE, Refused, SECRET_PLACE, SERVER_FOLDER,
    SERVICE_LARGE, TOO_SMALL, USER_NAME, VALUE,
};
use crate::stored::HeldFile;

const ERROR_NAME: &str = "containers.stack.error.name";
const OUT_OF_RANGE: &str = "containers.refusal.out_of_range";
const LABEL_CLOSED: &str = "containers.refusal.label_closed";
const CLOSED_LABELS: [&str; 2] = ["io.containers.", "PODMAN_SYSTEMD_UNIT"];
const TOLD_HERE: [&str; 3] = [
    "containers.refusal.port_address",
    "containers.refusal.port_closed",
    "containers.refusal.port_without_panel",
];
const OF_WHAT_IS_LEFT: [&str; 3] = [
    "containers.refusal.health_test",
    "containers.refusal.ports_without_network",
    "containers.refusal.repeated",
];
const MOST_MEMORY: &str = "8388607TiB";
const EVERY_RIGHT: [&str; 5] = [
    "cap:AUDIT_WRITE",
    "cap:IPC_LOCK",
    "cap:NET_RAW",
    "cap:SETFCAP",
    "cap:SYS_NICE",
];
const KIB: usize = 1024;
const SERVICE_LIMIT: usize = 900 * KIB;
const FILE_FRAME: usize = 64;
const ABOVE_CLOSED: u32 = 8000;
const VOLUMES: &str = "volumes";
const NETWORKS: &str = "networks";
const MOUNTED: [&str; 3] = [VOLUMES, "configs", "secrets"];
const LIMITS: [UlimitName; 6] = [
    UlimitName::Nofile,
    UlimitName::Nproc,
    UlimitName::Core,
    UlimitName::Memlock,
    UlimitName::Stack,
    UlimitName::Fsize,
];

pub(crate) struct Whole<'a> {
    pub(crate) name: &'a str,
    pub(crate) services: &'a [Service],
    pub(crate) volumes: &'a [compose::Volume],
    pub(crate) networks: &'a [compose::Network],
    pub(crate) contents: Option<&'a [Content]>,
    pub(crate) files: &'a [HeldFile],
}

pub(crate) struct Shelved {
    pub(crate) content: String,
    pub(crate) secret: bool,
    is_in_text: bool,
    sha256: String,
    size: usize,
}

pub(crate) struct Described {
    pub(crate) service: AdoptedName,
    pub(crate) spec: Spec,
    pub(crate) variables: Vec<Variable>,
    pub(crate) mark: String,
}

#[derive(Default)]
pub(crate) struct Translated {
    pub(crate) services: Vec<Described>,
    pub(crate) volumes: Vec<Name>,
    pub(crate) networks: Vec<Name>,
    pub(crate) files: BTreeMap<String, Shelved>,
    pub(crate) refusals: Vec<Refused>,
}

struct Translator<'a> {
    stack: &'a AdoptedName,
    service: &'a Service,
    files: &'a BTreeMap<String, Shelved>,
    policy: &'a Policy,
    is_whole: bool,
    has_clash: bool,
    refusals: Vec<Refused>,
}

#[derive(Default)]
struct Mounts {
    volumes: Vec<VolumeMount>,
    folders: Vec<FolderMount>,
    files: Vec<FileMount>,
    secrets: Vec<FileMount>,
}

impl<'a> Whole<'a> {
    pub(crate) fn of(name: &'a str, stack: &'a Stack, files: &'a [HeldFile]) -> Self {
        Self {
            name,
            services: &stack.services,
            volumes: &stack.volumes,
            networks: &stack.networks,
            contents: Some(&stack.contents),
            files,
        }
    }

    pub(crate) fn part(name: &'a str, services: &'a [Service], files: &'a [HeldFile]) -> Self {
        Self {
            name,
            services,
            volumes: &[],
            networks: &[],
            contents: None,
            files,
        }
    }

    fn content(&self, source: &Source) -> Option<(&'a str, bool)> {
        match source {
            Source::File { name, secret, .. } => {
                let held = self.files.iter().find(|file| file.name == *name)?;
                let content = std::str::from_utf8(&held.content).ok()?;
                Some((content, *secret))
            }
            Source::Content { section, key } => {
                let mut contents = self.contents?.iter();
                let content = contents.find(|one| one.section == *section && one.key == *key)?;
                Some((content.value.expose(), content.value.is_secret()))
            }
            Source::Volume { .. } | Source::Folder { .. } | Source::ServerFolder { .. } => None,
        }
    }

    fn shelved(&self, refusals: &mut Vec<Refused>) -> Result<BTreeMap<String, Shelved>> {
        let mut shelf: BTreeMap<String, Shelved> = BTreeMap::new();
        for mount in self.services.iter().flat_map(|service| &service.mounts) {
            let (Some(name), Some((content, secret))) =
                (file_name(&mount.source), self.content(&mount.source))
            else {
                continue;
            };
            let is_in_text = matches!(mount.source, Source::Content { .. });
            match shelf.get(&name) {
                Some(kept) if kept.is_in_text != is_in_text => {
                    refusals.push(Refused::own(mount.line, FILE_NAME, [("name", name)]));
                }
                Some(_) => {}
                None => {
                    let file = Shelved {
                        content: content.to_owned(),
                        secret,
                        is_in_text,
                        sha256: Digest::of(content.as_bytes()).hex().to_owned(),
                        size: serde_json::to_string(content)?.len(),
                    };
                    shelf.insert(name, file);
                }
            }
        }
        Ok(shelf)
    }
}

pub(crate) fn translated(whole: &Whole<'_>) -> Result<Translated> {
    let stack = AdoptedName::new(whole.name)
        .map_err(|_| KeelError::validation(ERROR_NAME).field("name"))?;
    let policy = widest_policy()?;
    let mut refusals = Vec::new();
    let files = whole.shelved(&mut refusals)?;
    let has_clash = !refusals.is_empty();
    let mut services = Vec::new();
    for service in whole.services {
        let mut translator = Translator {
            stack: &stack,
            service,
            files: &files,
            policy: &policy,
            is_whole: whole.contents.is_some(),
            has_clash,
            refusals: Vec::new(),
        };
        services.extend(translator.described()?);
        refusals.append(&mut translator.refusals);
    }
    let mut named = |field: &'static str, name: &str, line: usize| {
        let name = Name::new(name).ok();
        if name.is_none() {
            refusals.push(unfit(line, field));
        }
        name
    };
    let volumes = whole.volumes.iter();
    let volumes = volumes.filter_map(|one| named(VOLUMES, &one.name, one.line));
    let volumes = volumes.collect();
    let networks = whole.networks.iter();
    let networks = networks.filter_map(|one| named(NETWORKS, &one.name, one.line));
    let networks = networks.collect();
    Ok(Translated {
        services,
        volumes,
        networks,
        files,
        refusals,
    })
}

fn widest_policy() -> Result<Policy> {
    let section = json!({
        SITE_USERS: { "from": 1, "to": 1 },
        "memory_max": MOST_MEMORY,
        "allow": EVERY_RIGHT,
    });
    Policy::parse(&section).map_err(|error| KeelError::internal(ERROR_READER).source(error))
}

fn written_as(field: &str) -> &str {
    match field {
        "capabilities" => "cap_add",
        "cpu_millis" => "cpus",
        "folders" => VOLUMES,
        "health" => "healthcheck",
        "memory" => "mem_limit",
        "processes" => "pids_limit",
        "variables" => "environment",
        same => same,
    }
}

fn unfit(line: usize, field: &str) -> Refused {
    Refused::own(line, VALUE, [("field", field.to_owned())])
}

pub(crate) fn restart_of(restart: compose::Restart) -> Restart {
    match restart {
        compose::Restart::No => Restart::No,
        compose::Restart::Always => Restart::Always,
        compose::Restart::OnFailure => Restart::OnFailure,
    }
}

fn file_name(source: &Source) -> Option<String> {
    match source {
        Source::File { name, .. } => Some(name.clone()),
        Source::Content { section, key } => Some(format!("{}.{key}", section.as_str())),
        Source::Volume { .. } | Source::Folder { .. } | Source::ServerFolder { .. } => None,
    }
}

fn reference(image: &compose::Image) -> String {
    let name = format!("{}/{}", image.registry, image.repository);
    match (&image.digest, &image.tag) {
        (Some(digest), _) => format!("{name}@{digest}"),
        (None, Some(tag)) => format!("{name}:{tag}"),
        (None, None) => name,
    }
}

impl<'a> Translator<'a> {
    fn described(&mut self) -> Result<Option<Described>> {
        let line = self.service.line;
        let service = self.fit_at(
            line,
            "services",
            AdoptedName::new(self.service.name.as_str()),
        );
        let variables = self.variables();
        let spec = self.spec();
        let (Some(service), Some(spec)) = (service, spec) else {
            return Ok(None);
        };
        let given = Spec {
            variables: variables.clone(),
            ..spec.clone()
        };
        self.rules(&given);
        let shelf = self.files;
        let files = spec.files.iter().chain(&spec.secrets);
        let files = files.filter_map(|mount| shelf.get_key_value(mount.name.as_str()));
        let mut files: Vec<(&String, &Shelved)> = files.collect();
        files.sort_by_key(|(name, _)| *name);
        files.dedup_by_key(|(name, _)| *name);
        let contents = files.iter();
        let contents = contents.map(|(name, file)| name.len() + file.size + FILE_FRAME);
        let size = serde_json::to_vec(&given)?.len() + contents.sum::<usize>();
        if size > SERVICE_LIMIT {
            self.refuse(
                line,
                SERVICE_LARGE,
                [
                    ("service", self.service.name.clone()),
                    ("limit", (SERVICE_LIMIT / KIB).to_string()),
                ],
            );
        }
        if !self.refusals.is_empty() {
            return Ok(None);
        }
        Ok(Some(Described {
            service,
            mark: mark_of(given, &files)?,
            spec,
            variables,
        }))
    }

    fn rules(&mut self, given: &Spec) {
        let is_partial = self.has_clash || !self.refusals.is_empty();
        let most = self.policy.memory_max().to_string();
        for refusal in given.check_before_resolving(self.policy) {
            let Refusal {
                key,
                field,
                mut params,
            } = refusal;
            let is_closed_everywhere = params
                .get("label")
                .is_some_and(|label| CLOSED_LABELS.iter().any(|one| label.starts_with(one)));
            if (key == LABEL_CLOSED && !is_closed_everywhere)
                || TOLD_HERE.contains(&key)
                || (is_partial && OF_WHAT_IS_LEFT.contains(&key))
            {
                continue;
            }
            let line = self.line_of_rule(&field);
            let is_open_above = key == OUT_OF_RANGE && params.get("max") == Some(&most);
            let key = if is_open_above {
                params.remove("max");
                TOO_SMALL
            } else {
                key
            };
            self.refuse(line, key, params);
        }
    }

    fn spec(&mut self) -> Option<Spec> {
        let service = self.service;
        let name = self.fit("container_name", Name::new(service.container.as_str()));
        let image = self.fit("image", ImageRef::new(reference(&service.image)));
        let entrypoint = self.words("entrypoint", service.entrypoint.as_deref());
        let command = self.words("command", service.command.as_deref());
        let mounts = self.mounts();
        let ports = self.ports();
        let networks = self.networks();
        let tmpfs = self.tmpfs();
        let user = self.user();
        let working_dir = service.working_dir.as_deref();
        let working_dir =
            working_dir.and_then(|path| self.fit("working_dir", ContainerPath::new(path)));
        let hostname = service.hostname.as_deref();
        let hostname = hostname.and_then(|name| self.fit("hostname", Hostname::new(name)));
        let health = self.health();
        let capabilities = self.capabilities("cap_add", &service.capabilities);
        let cap_drop = self.capabilities("cap_drop", &service.cap_drop);
        let ulimits = self.ulimits();
        let labels = self.labels();
        Some(Spec {
            name: name?,
            image: Image {
                reference: image?,
                digest: None,
            },
            entrypoint,
            command,
            variables: Vec::new(),
            secrets: mounts.secrets,
            files: mounts.files,
            volumes: mounts.volumes,
            folders: mounts.folders,
            tmpfs,
            ports,
            networks,
            memory: service.memory,
            cpu_millis: service.cpu_millis,
            processes: service.processes,
            user,
            working_dir,
            hostname,
            health,
            init: service.init,
            read_only: service.read_only,
            stop_grace_period: service.stop_grace_period,
            restart: restart_of(service.restart),
            capabilities,
            cap_drop,
            shm_size: service.shm_size,
            ulimits,
            labels,
        })
    }

    fn line(&self, field: &str) -> usize {
        let lines = &self.service.lines;
        lines.get(field).copied().unwrap_or(self.service.line)
    }

    fn line_of_rule(&self, field: &str) -> usize {
        let end = field.find(['.', '[']).unwrap_or(field.len());
        let field = &field[..end];
        if !["files", "secrets"].contains(&field) {
            return self.line(written_as(field));
        }
        let lines = &self.service.lines;
        let mut places = MOUNTED.iter();
        let line = places.find_map(|place| lines.get(place).copied());
        line.unwrap_or(self.service.line)
    }

    fn refuse(
        &mut self,
        line: usize,
        key: &'static str,
        params: impl IntoIterator<Item = (&'static str, String)>,
    ) {
        self.refusals.push(Refused::own(line, key, params));
    }

    fn fit<T, E>(&mut self, field: &'static str, made: Result<T, E>) -> Option<T> {
        self.fit_at(self.line(field), field, made)
    }

    fn fit_at<T, E>(&mut self, line: usize, field: &'static str, made: Result<T, E>) -> Option<T> {
        let made = made.ok();
        if made.is_none() {
            self.refusals.push(unfit(line, field));
        }
        made
    }

    fn words(&mut self, field: &'static str, words: Option<&[compose::Value]>) -> Vec<Text> {
        let words = words.unwrap_or_default();
        if words.iter().any(compose::Value::is_secret) {
            self.refuse_secret(self.line(field), field);
            return Vec::new();
        }
        let words = words.iter();
        words
            .filter_map(|word| self.fit(field, Text::new(word.expose())))
            .collect()
    }

    fn refuse_secret(&mut self, line: usize, field: &str) {
        self.refuse(line, SECRET_PLACE, [("field", field.to_owned())]);
    }

    fn variables(&mut self) -> Vec<Variable> {
        let field = "environment";
        let variables = self.service.variables.iter();
        variables
            .filter_map(|one| {
                let name = self.fit_at(one.line, field, VariableName::new(one.name.as_str()));
                let value = self.fit_at(one.line, field, Text::new(one.value.expose()));
                Some(Variable {
                    name: name?,
                    value: value?,
                    secret: one.value.is_secret(),
                })
            })
            .collect()
    }

    fn labels(&mut self) -> Vec<Label> {
        let field = "labels";
        let labels = self.service.labels.iter();
        labels
            .filter_map(|one| {
                if one.value.is_secret() {
                    self.refuse_secret(one.line, field);
                    return None;
                }
                let name = self.fit_at(one.line, field, LabelName::new(one.name.as_str()));
                let value = self.fit_at(one.line, field, Text::new(one.value.expose()));
                Some(Label {
                    name: name?,
                    value: value?,
                })
            })
            .collect()
    }

    fn health(&mut self) -> Option<Health> {
        let check = self.service.health.as_ref()?;
        Some(Health {
            test: self.words("healthcheck", Some(&check.test)),
            interval: check.interval,
            timeout: check.timeout,
            start_period: check.start_period,
            start_interval: check.start_interval,
            retries: check.retries,
        })
    }

    fn user(&mut self) -> Option<RunAs> {
        let user = self.service.user.as_deref()?;
        let is_number = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
        if user.split(':').all(is_number) {
            return self.fit("user", RunAs::new(user));
        }
        let line = self.line("user");
        self.refuse(line, USER_NAME, [("value", user.to_owned())]);
        None
    }

    fn capabilities(&mut self, field: &'static str, names: &[String]) -> Vec<CapabilityName> {
        let names = names.iter();
        names
            .filter_map(|name| self.fit(field, CapabilityName::new(name.as_str())))
            .collect()
    }

    fn ulimits(&mut self) -> Vec<Ulimit> {
        let limits = self.service.ulimits.iter();
        limits
            .filter_map(|one| {
                let known = LIMITS.into_iter().find(|name| name.as_str() == one.name);
                Some(Ulimit {
                    name: self.fit("ulimits", known.ok_or(()))?,
                    soft: one.soft,
                    hard: one.hard,
                })
            })
            .collect()
    }

    fn tmpfs(&mut self) -> Vec<Tmpfs> {
        let tmpfs = self.service.tmpfs.iter();
        tmpfs
            .filter_map(|one| {
                let target = ContainerPath::new(one.target.as_str());
                Some(Tmpfs {
                    target: self.fit_at(one.line, "tmpfs", target)?,
                    size: one.size,
                })
            })
            .collect()
    }

    fn ports(&mut self) -> Vec<Port> {
        let service = self.service;
        if service.network_mode == Some(NetworkMode::None) && !service.ports.is_empty() {
            self.refusals.push(unfit(self.line("ports"), "ports"));
            return Vec::new();
        }
        let ports = service.ports.iter();
        ports.filter_map(|one| self.port(one)).collect()
    }

    fn port(&mut self, one: &compose::Port) -> Option<Port> {
        let Some(published) = one.published else {
            self.refuse(one.line, PORT_AUTO, [("port", one.target.to_string())]);
            return None;
        };
        if is_closed(published) {
            let instead = u32::from(published) + ABOVE_CLOSED;
            self.refuse(
                one.line,
                PORT_CLOSED,
                [
                    ("port", published.to_string()),
                    ("instead", instead.to_string()),
                ],
            );
        }
        let is_nowhere = |address: &IpAddr| !is_address_of_a_server(*address);
        if let Some(address) = one.address.filter(is_nowhere) {
            self.refuse(
                one.line,
                PORT_OUTSIDE,
                [
                    ("address", address.to_string()),
                    ("port", published.to_string()),
                ],
            );
        }
        let server_port = NonZeroU16::new(published).ok_or(());
        let container_port = NonZeroU16::new(one.target).ok_or(());
        Some(Port {
            address: one.address,
            server_port: self.fit_at(one.line, "ports", server_port)?,
            container_port: self.fit_at(one.line, "ports", container_port)?,
            protocol: match one.protocol {
                compose::Protocol::Tcp => Protocol::Tcp,
                compose::Protocol::Udp => Protocol::Udp,
            },
        })
    }

    fn networks(&mut self) -> Vec<Network> {
        let service = self.service;
        if service.network_mode == Some(NetworkMode::Bridge) {
            let field = "network_mode";
            self.refusals.push(unfit(self.line(field), field));
            return Vec::new();
        }
        let networks = service.networks.iter();
        networks
            .filter_map(|one| {
                let name = self.fit(NETWORKS, Name::new(one.name.as_str()));
                let aliases = one.aliases.iter();
                let aliases = aliases
                    .filter_map(|alias| self.fit(NETWORKS, Name::new(alias.as_str())))
                    .collect();
                Some(Network {
                    name: name?,
                    aliases,
                })
            })
            .collect()
    }

    fn mounts(&mut self) -> Mounts {
        let mut mounts = Mounts::default();
        for mount in &self.service.mounts {
            let field = match &mount.source {
                Source::Content { section, .. } => section.as_str(),
                _ => VOLUMES,
            };
            let target = ContainerPath::new(mount.target.as_str());
            if let Some(target) = self.fit_at(mount.line, field, target) {
                self.mount(mount, field, target, &mut mounts);
            }
        }
        mounts
    }

    fn mount(
        &mut self,
        mount: &Mount,
        field: &'static str,
        target: ContainerPath,
        mounts: &mut Mounts,
    ) {
        let read_only = mount.read_only;
        match &mount.source {
            Source::Volume { name, .. } => {
                let name = self.fit_at(mount.line, field, AdoptedName::new(name.as_str()));
                mounts.volumes.extend(name.map(|name| VolumeMount {
                    name,
                    target,
                    read_only,
                }));
            }
            Source::Folder { name } => {
                let folder = self.fit_at(mount.line, field, Name::new(name.as_str()));
                mounts.folders.extend(folder.map(|folder| FolderMount {
                    source: Folder {
                        stack: Some(self.stack.clone()),
                        folder,
                    },
                    target,
                    read_only,
                }));
            }
            Source::ServerFolder { path } => {
                self.refuse(mount.line, SERVER_FOLDER, [("path", path.clone())]);
            }
            Source::File { .. } | Source::Content { .. } => {
                let name = file_name(&mount.source).unwrap_or_default();
                let kept = self.files.get(&name);
                if kept.is_none() && !self.is_whole {
                    return;
                }
                let secret = kept.map(|kept| kept.secret);
                let name = secret.and_then(|_| FileName::new(name).ok()).ok_or(());
                let name = self.fit_at(mount.line, field, name);
                let list = if secret == Some(true) {
                    &mut mounts.secrets
                } else {
                    &mut mounts.files
                };
                list.extend(name.map(|name| FileMount { name, target }));
            }
        }
    }
}

fn mark_of(mut spec: Spec, files: &[(&String, &Shelved)]) -> Result<String> {
    spec.variables.sort_by(|a, b| a.name.cmp(&b.name));
    spec.labels.sort_by(|a, b| a.name.cmp(&b.name));
    spec.volumes.sort_by(|a, b| a.target.cmp(&b.target));
    spec.folders.sort_by(|a, b| a.target.cmp(&b.target));
    spec.files.sort_by(|a, b| a.target.cmp(&b.target));
    spec.secrets.sort_by(|a, b| a.target.cmp(&b.target));
    spec.tmpfs.sort_by(|a, b| a.target.cmp(&b.target));
    spec.networks.sort_by(|a, b| a.name.cmp(&b.name));
    for network in &mut spec.networks {
        network.aliases.sort();
    }
    spec.ports.sort_by_key(|port| {
        let inside = (port.container_port, port.protocol);
        (inside, port.server_port, port.address)
    });
    spec.capabilities.sort();
    spec.cap_drop.sort();
    spec.ulimits.sort_by_key(|limit| limit.name.as_str());
    let files = files.iter();
    let files: Vec<(&str, &str, bool)> = files
        .map(|(name, file)| (name.as_str(), file.sha256.as_str(), file.secret))
        .collect();
    let whole = serde_json::to_vec(&(spec, files))?;
    Ok(Digest::of(&whole).hex().to_owned())
}

#[cfg(test)]
mod tests {
    use keel_containers_compose::{Input, StoredFile, Variable as Given, read};

    use super::*;

    const SECRET: &str = "correct-horse-of-the-shop";
    const WHOLE: &str = "services:
  app:
    image: ghcr.io/acme/app:1.2
    entrypoint: ['/start']
    command: ['serve', '--all']
    environment:
      URL: https://shop.example.com
      KEY: ${KEY}
    ports: ['8081:80', '127.0.0.1:8082:81/udp']
    volumes:
      - data:/data:ro
      - ./media:/media
      - ./app.conf:/etc/app.conf:ro
      - ./token:/run/token:ro
      - type: tmpfs
        target: /cache
        tmpfs: { size: 16m }
    configs:
      - source: motd
        target: /etc/motd
    user: 1000:100
    working_dir: /srv
    hostname: shop.example.com
    init: true
    read_only: true
    stop_grace_period: 1m30s
    shm_size: 64m
    cpus: '0.5'
    mem_limit: 128m
    pids_limit: 200
    restart: on-failure
    cap_drop: [ALL]
    ulimits: { nproc: 512 }
    labels: { com.example.role: main }
    expose: [7000]
    healthcheck: { test: [CMD, probe], interval: 5s, retries: 3 }
volumes:
  data:
configs:
  motd:
    content: Welcome
";

    fn with(text: &str, look: impl FnOnce(Translated)) {
        let held = [("app.conf", "listen", false), ("token", SECRET, true)];
        let held = held.map(|(name, content, secret)| HeldFile {
            name: name.to_owned(),
            content: content.as_bytes().to_vec(),
            secret,
        });
        let files: Vec<StoredFile<'_>> = held
            .iter()
            .map(|file| StoredFile {
                name: &file.name,
                content: &file.content,
                sha256: "",
                secret: file.secret,
            })
            .collect();
        let long = "x".repeat(32 * KIB);
        let variables = [
            ("KEY", SECRET, true),
            ("LONG", long.as_str(), false),
            ("SHORT", "a", false),
        ];
        let variables = variables.map(|(name, value, secret)| Given {
            name: name.to_owned(),
            value: value.to_owned(),
            secret,
        });
        let stack = read(&Input {
            text,
            name: "shop",
            variables: &variables,
            files: &files,
            adopting: false,
        })
        .unwrap_or_else(|refusals| panic!("{text}: {refusals:?}"));
        look(translated(&Whole::of("shop", &stack, &held)).expect("a translation"));
    }

    fn service(rest: &str) -> String {
        format!("services:\n  app:\n    image: nginx:1\n{rest}")
    }

    fn marks(text: &str) -> Vec<String> {
        let mut marks = Vec::new();
        with(text, |found| {
            assert!(found.refusals.is_empty(), "{:?}", found.refusals);
            marks.extend(found.services.into_iter().map(|service| service.mark));
        });
        marks
    }

    #[test]
    fn a_service_becomes_a_description_and_its_values_stand_apart() {
        with(WHOLE, |found| {
            assert!(found.refusals.is_empty(), "{:?}", found.refusals);
            let app = &found.services[0];
            assert_eq!(app.service.as_str(), "app");
            let aliases = json!(["app"]);
            assert_eq!(
                serde_json::to_value(&app.spec).expect("a description"),
                json!({
                    "name": "shop-app",
                    "image": { "reference": "ghcr.io/acme/app:1.2" },
                    "entrypoint": ["/start"],
                    "command": ["serve", "--all"],
                    "files": [
                        { "name": "app.conf", "target": "/etc/app.conf" },
                        { "name": "configs.motd", "target": "/etc/motd" },
                    ],
                    "secrets": [{ "name": "token", "target": "/run/token" }],
                    "volumes": [{ "name": "shop_data", "target": "/data", "read_only": true }],
                    "folders": [{
                        "source": app.spec.folders[0].source, "target": "/media",
                        "read_only": false,
                    }],
                    "tmpfs": [{ "target": "/cache", "size": 16 * 1024 * 1024 }],
                    "ports": app.spec.ports,
                    "networks": [{ "name": "shop_default", "aliases": aliases }],
                    "memory": 128 * 1024 * 1024, "cpu_millis": 500, "processes": 200,
                    "user": "1000:100", "working_dir": "/srv", "hostname": "shop.example.com",
                    "health": { "test": ["CMD", "probe"], "interval": 5, "retries": 3 },
                    "init": true, "read_only": true, "stop_grace_period": 90,
                    "restart": "on-failure", "cap_drop": app.spec.cap_drop,
                    "shm_size": 64 * 1024 * 1024,
                    "ulimits": [{ "name": "nproc", "soft": 512, "hard": 512 }],
                    "labels": [{ "name": "com.example.role", "value": "main" }],
                })
            );
            assert_eq!(app.spec.cap_drop.len(), 10);
            let folder = &app.spec.folders[0].source;
            assert_eq!(folder.stack.as_ref().map(AdoptedName::as_str), Some("shop"));
            assert_eq!(folder.folder.as_str(), "media");
            let ports = app.spec.ports.iter();
            let ports: Vec<_> = ports
                .map(|port| {
                    let address = port.address.map(|address| address.to_string());
                    let numbers = (port.server_port.get(), port.container_port.get());
                    (address, numbers, port.protocol)
                })
                .collect();
            let here = Some("127.0.0.1".to_owned());
            assert_eq!(
                ports,
                [
                    (None, (8081, 80), Protocol::Tcp),
                    (here, (8082, 81), Protocol::Udp)
                ]
            );
            let variables = app.variables.iter();
            let variables: Vec<_> = variables
                .map(|one| (one.name.as_str(), one.secret))
                .collect();
            assert_eq!(variables, [("URL", false), ("KEY", true)]);
            let files = found.files.iter();
            let files: Vec<_> = files
                .map(|(name, file)| (name.as_str(), file.secret))
                .collect();
            assert_eq!(
                files,
                [
                    ("app.conf", false),
                    ("configs.motd", false),
                    ("token", true)
                ]
            );
            assert_eq!(found.volumes[0].as_str(), "shop_data");
            assert_eq!(found.networks[0].as_str(), "shop_default");
        });
    }

    #[test]
    fn what_a_server_would_not_take_is_refused_with_its_line() {
        for (rest, line, key, params) in [
            (
                "    volumes: ['/etc:/data']\n".to_owned(),
                4,
                SERVER_FOLDER,
                vec![("path", "/etc")],
            ),
            (
                "    ports: ['80']\n".to_owned(),
                4,
                PORT_AUTO,
                vec![("port", "80")],
            ),
            (
                "    ports: ['443:80']\n".to_owned(),
                4,
                PORT_CLOSED,
                vec![("instead", "8443"), ("port", "443")],
            ),
            (
                "    ports: ['0.0.0.0:8080:80']\n".to_owned(),
                4,
                PORT_OUTSIDE,
                vec![("address", "0.0.0.0"), ("port", "8080")],
            ),
            (
                "    healthcheck:\n      test: ['CMD', '${KEY}']\n".to_owned(),
                4,
                SECRET_PLACE,
                vec![("field", "healthcheck")],
            ),
            (
                "    command: ['run', '${KEY}']\n".to_owned(),
                4,
                SECRET_PLACE,
                vec![("field", "command")],
            ),
            (
                "    entrypoint: ['run', '${KEY}']\n".to_owned(),
                4,
                SECRET_PLACE,
                vec![("field", "entrypoint")],
            ),
            (
                "    labels:\n      a: ${KEY}\n".to_owned(),
                5,
                SECRET_PLACE,
                vec![("field", "labels")],
            ),
            (
                "    user: nginx\n".to_owned(),
                4,
                USER_NAME,
                vec![("value", "nginx")],
            ),
            (
                "    user: '70000'\n".to_owned(),
                4,
                VALUE,
                vec![("field", "user")],
            ),
            (
                "    network_mode: bridge\n".to_owned(),
                4,
                VALUE,
                vec![("field", "network_mode")],
            ),
            (
                "    cap_drop: [NET_RAW]\n".to_owned(),
                4,
                "containers.refusal.capability_not_given",
                vec![("capability", "NET_RAW")],
            ),
            (
                "    cap_add: [SYS_ADMIN]\n".to_owned(),
                4,
                "containers.refusal.capability_closed",
                vec![("capability", "SYS_ADMIN")],
            ),
            (
                "    mem_limit: 4m\n".to_owned(),
                4,
                TOO_SMALL,
                vec![("min", "6291456")],
            ),
            (
                "    labels: { io.containers.a: b }\n".to_owned(),
                4,
                LABEL_CLOSED,
                vec![("label", "io.containers.a")],
            ),
            (
                format!("    init: true\n    environment:\n{}", many("SHORT", 300)),
                5,
                "containers.refusal.too_many",
                vec![("max", "256")],
            ),
            (
                configs(70),
                4,
                "containers.refusal.too_many",
                vec![("max", "64")],
            ),
            (
                format!("    environment:\n{}", many("LONG", 29)),
                2,
                SERVICE_LARGE,
                vec![("limit", "900"), ("service", "app")],
            ),
        ] {
            let text = service(&rest);
            with(&text, |found| {
                assert!(found.services.is_empty(), "{key}");
                let params = params.iter();
                let params = params.map(|(name, value)| (*name, (*value).to_owned()));
                let wanted = Refused::own(line, key, params);
                assert_eq!(format!("{:?}", found.refusals), format!("[{wanted:?}]"));
                assert!(!format!("{:?}", found.refusals).contains(SECRET));
            });
        }
    }

    #[test]
    fn a_port_stands_on_one_exact_address_a_server_can_have() {
        let at = |address: &str| {
            let place = match address.contains(':') {
                true => format!("[{address}]"),
                false => address.to_owned(),
            };
            service(&format!("    ports: ['{place}:8080:80']\n"))
        };
        for address in [
            "::",
            "224.0.0.1",
            "169.254.7.7",
            "fe80::1",
            "::ffff:203.0.113.10",
        ] {
            with(&at(address), |found| {
                let params = [("address", address), ("port", "8080")];
                let params = params.map(|(name, value)| (name, value.to_owned()));
                let wanted = Refused::own(4, PORT_OUTSIDE, params);
                assert_eq!(format!("{:?}", found.refusals), format!("[{wanted:?}]"));
            });
        }
        for address in ["127.0.0.1", "203.0.113.10", "10.0.0.5", "2001:db8::10"] {
            with(&at(address), |found| {
                assert!(found.refusals.is_empty(), "{:?}", found.refusals);
                let stands = found.services[0].spec.ports[0].address;
                assert_eq!(stands.map(|one| one.to_string()).as_deref(), Some(address));
            });
        }
    }

    #[test]
    fn what_only_the_policy_of_a_server_decides_is_left_to_it() {
        for rest in [
            "    cap_add: [NET_RAW]\n",
            "    labels: { traefik.enable: 'true' }\n",
            "    mem_limit: 64g\n    shm_size: 32g\n",
        ] {
            with(&service(rest), |found| {
                assert!(found.refusals.is_empty(), "{:?}", found.refusals);
            });
        }
    }

    #[test]
    fn one_name_from_two_places_is_refused_whatever_they_hold() {
        let text = "services:
  app:
    image: nginx:1
    volumes: ['./app.conf:/etc/app.conf:ro']
    configs: [motd]
configs:
  motd:
    content: Welcome
";
        let text = text.replace(
            "['./app.conf",
            "['./configs.motd:/etc/motd:ro', './app.conf",
        );
        let told = |held: &str| {
            let held = [("app.conf", "listen", false), ("configs.motd", held, true)];
            let held = held.map(|(name, content, secret)| HeldFile {
                name: name.to_owned(),
                content: content.as_bytes().to_vec(),
                secret,
            });
            let files = held.each_ref().map(|file| StoredFile {
                name: &file.name,
                content: &file.content,
                sha256: "",
                secret: file.secret,
            });
            let stack = read(&Input {
                text: &text,
                name: "shop",
                variables: &[],
                files: &files,
                adopting: false,
            })
            .expect("a stack");
            let found = translated(&Whole::of("shop", &stack, &held)).expect("a translation");
            serde_json::to_string(&found.refusals).expect("the refusals")
        };
        let wanted = Refused::own(5, FILE_NAME, [("name", "configs.motd".to_owned())]);
        let wanted = serde_json::to_string(&[wanted]).expect("a refusal");
        assert_eq!(told("Welcome"), wanted);
        assert_eq!(told("Hello"), wanted);
    }

    #[test]
    fn one_file_serves_two_services() {
        let volumes = "    volumes: ['./app.conf:/etc/app.conf:ro']\n";
        let text = service(volumes) + "  other:\n    image: nginx:1\n" + volumes;
        with(&text, |found| {
            assert!(found.refusals.is_empty(), "{:?}", found.refusals);
            assert_eq!(found.services.len(), 2);
            assert_eq!(found.files.len(), 1);
        });
    }

    #[test]
    fn a_mark_follows_what_a_container_is_made_of() {
        let one = service("    environment: { A: '1', B: '2' }\n");
        let mark = marks(&one);
        assert_eq!(
            mark,
            marks(&service("    environment: { B: '2', A: '1' }\n"))
        );
        assert_eq!(
            mark,
            marks(&service(
                "    environment: { A: '1', B: '2' }\n    expose: [80]\n"
            ))
        );
        assert_ne!(mark, marks(&one.replace("'2'", "'3'")));
        let plain = service(&format!("    environment: {{ KEY: '{SECRET}' }}\n"));
        assert_ne!(
            marks(&plain),
            marks(&service("    environment: { KEY: '${KEY}' }\n"))
        );
    }

    fn configs(number: usize) -> String {
        let used = (0..number).map(|place| format!("{{ source: c{place}, target: /c/{place} }}"));
        let used: Vec<String> = used.collect();
        let given = (0..number).map(|place| format!("  c{place}: {{ content: a }}\n"));
        let given: String = given.collect();
        format!("    configs: [{}]\nconfigs:\n{given}", used.join(", "))
    }

    fn many(variable: &str, number: usize) -> String {
        let lines = (0..number).map(|place| format!("      V{place}: ${{{variable}}}\n"));
        lines.collect()
    }
}
