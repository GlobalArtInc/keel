use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::inspect::{self, Engine, Fingerprint, unknown};
use crate::oci;
use crate::taint::{HostPath, Uses};

pub(crate) const NO_NETWORK: &str = "none";

pub(crate) const SERVER_NETWORK: &str = "host";

const DOCKER_NETWORKS: &[&str] = &["bridge", NO_NETWORK, SERVER_NETWORK];

pub(crate) const SLICE: &str = "keel-containers.slice";

const SAFE_NETWORK_OPTIONS: &[&str] = &[
    "com.docker.network.bridge.default_bridge",
    "com.docker.network.bridge.enable_icc",
    "com.docker.network.bridge.enable_ip_masquerade",
    "com.docker.network.bridge.host_binding_ipv4",
    "com.docker.network.container_iface_prefix",
    "com.docker.network.driver.mtu",
    "com.docker.network.enable_ipv4",
    "com.docker.network.enable_ipv6",
    "isolate",
    "metric",
    "mtu",
    "no_default_route",
];

const SAFE_NETWORK_VALUES: &[(&str, &str)] = &[
    ("com.docker.network.bridge.name", "docker0"),
    ("mode", "managed"),
];

const LOCAL_TIME: &[&str] = &["/etc/localtime", "/etc/timezone"];

const ENGINE_SOCKETS: &[&str] = &["containerd.sock", "crio.sock", "docker.sock", "podman.sock"];

const MASKED: &[&str] = &[
    "/proc/acpi",
    "/proc/asound",
    "/proc/kcore",
    "/proc/keys",
    "/proc/latency_stats",
    "/proc/sched_debug",
    "/proc/scsi",
    "/proc/timer_list",
    "/proc/timer_stats",
    "/sys/firmware",
];

const READ_ONLY: &[&str] = &[
    "/proc/bus",
    "/proc/fs",
    "/proc/irq",
    "/proc/sys",
    "/proc/sysrq-trigger",
];

const OWN_CAPABILITIES: &[&str] = &[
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

const DOCKER_CAPABILITIES: &[&str] = &["AUDIT_WRITE", "MKNOD", "NET_RAW", "SETFCAP"];

const PODMAN_CAPABILITIES: &[&str] = &["SETFCAP"];

const SAFE_ANNOTATIONS: &[&str] = &[
    "io.podman.annotations.autoremove",
    "io.podman.annotations.autoremove-image",
    "io.podman.annotations.cid-file",
    "io.podman.annotations.cpuset",
    "io.podman.annotations.init",
    "io.podman.annotations.memory-nodes",
    "io.podman.annotations.pids-limit",
    "io.podman.annotations.publish-all",
    "io.podman.annotations.ulimit",
    "io.podman.annotations.userns",
    "io.podman.annotations.volumes-from",
    "org.systemd.property.KillSignal",
    "org.systemd.property.TimeoutStopUSec",
];

const PODMAN_OWN_ANNOTATIONS: &[&str] = &[
    "io.container.manager",
    "io.podman.annotations.init",
    "org.opencontainers.image.stopSignal",
    "org.systemd.property.KillSignal",
    "org.systemd.property.TimeoutStopUSec",
];

const UNSEEN_OPTIONS: &[&str] = &[
    "--device",
    "--device-cgroup-rule",
    "--gpus",
    "--hooks-dir",
    "--module",
    "--runtime-flag",
];

const MOUNT_OPTIONS: &[&str] = &[
    "bind", "copy", "idmap", "noatime", "nocopy", "nodev", "noexec", "nosuid", "rbind", "relatime",
    "ro", "rw", "z", "Z",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Own,
    Foreign,
    Violator,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Reason {
    pub key: &'static str,
    pub params: BTreeMap<&'static str, String>,
}

impl Reason {
    pub(crate) fn new(key: &'static str) -> Self {
        Self {
            key,
            params: BTreeMap::new(),
        }
    }

    pub(crate) fn with(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.params.insert(name, value.into());
        self
    }

    fn weight(&self) -> u8 {
        match self.key {
            "containers.violation.engine_socket" => 0,
            "containers.violation.privileged" => 1,
            "containers.violation.incomplete"
            | "containers.violation.unknown"
            | "containers.violation.unseen" => 3,
            _ => 2,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Verdict {
    pub kind: Kind,
    pub reasons: Vec<Reason>,
    pub shared_ids: bool,
    pub drifted: bool,
    pub refresh: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub id: String,
    pub version: String,
    pub files: BTreeSet<String>,
    pub described: BTreeMap<String, Value>,
    pub networks: Vec<JoinedNetwork>,
    pub expected: Fingerprint,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JoinedNetwork {
    pub id: String,
    pub name: String,
    pub address: Value,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IdRange {
    pub from: u32,
    pub to: u32,
}

impl IdRange {
    fn holds(&self, from: u64, to: u64) -> bool {
        from <= to && u64::from(self.from) <= from && to <= u64::from(self.to)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Volume {
    pub driver: String,
    pub has_options: bool,
    pub device: Option<String>,
    pub mountpoint: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Network {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub interface: String,
    pub options: BTreeMap<String, String>,
    pub internal: bool,
}

impl Network {
    fn tie(&self) -> Option<(&str, &str)> {
        let is_made_by_podman = self.interface.strip_prefix("podman").is_some_and(is_number);
        if !self.interface.is_empty() && !is_made_by_podman {
            return Some(("interface", &self.interface));
        }
        self.options
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .find(|option| {
                !SAFE_NETWORK_OPTIONS.contains(&option.0) && !SAFE_NETWORK_VALUES.contains(option)
            })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bounds {
    pub stacks: HostPath,
    pub folders: Vec<HostPath>,
    pub trusted_networks: BTreeSet<String>,
    pub capabilities: BTreeSet<String>,
    pub accept_shared_ids: bool,
    pub storage: Vec<HostPath>,
}

impl Bounds {
    pub(crate) fn is_above_roots(&self, folder: &HostPath) -> bool {
        self.roots().all(|root| !folder.is_within(root))
            && self.roots().any(|root| root.is_within(folder))
    }

    pub(crate) fn is_storage(&self, folder: &HostPath) -> bool {
        self.storage.iter().any(|storage| folder.is_within(storage))
    }

    pub(crate) fn covers_volume(&self, folder: &HostPath, name: &str) -> bool {
        self.storage.iter().any(|storage| {
            folder.is_within(storage)
                && HostPath::parse(&format!("{storage}/volumes/{name}"))
                    .is_none_or(|place| folder.overlaps(&place))
        })
    }

    fn allows_folder(&self, folder: &HostPath) -> bool {
        self.folders.contains(folder) || folder.depth_below(&self.stacks) == Some(2)
    }

    fn allows_capability(&self, name: &str) -> bool {
        self.capabilities
            .iter()
            .any(|allowed| bare(allowed) == name)
    }

    pub(crate) fn roots(&self) -> impl Iterator<Item = &HostPath> {
        std::iter::once(&self.stacks).chain(&self.folders)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Facts {
    pub bounds: Bounds,
    pub volumes: BTreeMap<String, Volume>,
    pub networks: Vec<Network>,
    pub real_paths: BTreeMap<String, String>,
    pub remapped: Option<IdRange>,
    pub separate_ids: Vec<IdRange>,
    pub version: String,
    pub oci: Option<Value>,
}

impl Facts {
    fn network(&self, name: &str) -> Option<&Network> {
        if let Some(network) = self.networks.iter().find(|network| network.id == name) {
            return Some(network);
        }
        let mut named = self.networks.iter().filter(|network| network.name == name);
        named.next().filter(|_| named.next().is_none())
    }

    fn is_same_network(&self, left: &str, right: &str) -> bool {
        left == right
            || self
                .network(left)
                .zip(self.network(right))
                .is_some_and(|(left, right)| left.id == right.id)
    }

    pub(crate) fn separates(&self, from: u64, to: u64) -> bool {
        self.separate_ids.iter().any(|range| range.holds(from, to))
    }
}

pub fn classify(
    engine: Engine,
    inspect: &Value,
    record: Option<&Record>,
    facts: &Facts,
) -> Verdict {
    let answer = Answer { engine, inspect };
    let record = record.filter(|record| answer.text("/Id") == Some(record.id.as_str()));
    let unchanged = record.is_some_and(|record| answer.is_as_recorded(record, facts));
    let mut settings = answer.settings(facts);
    if !unchanged {
        settings.extend(answer.unseen_config(facts));
    }
    let mut surroundings = answer.surroundings(record, unchanged, facts);
    if unchanged {
        surroundings.extend(answer.beyond_own(facts));
    }
    let kind = match (unchanged, settings.is_empty(), surroundings.is_empty()) {
        (true, true, _) => Kind::Own,
        (false, true, true) => Kind::Foreign,
        _ => Kind::Violator,
    };
    settings.append(&mut surroundings);
    Verdict {
        kind,
        reasons: arranged(settings),
        shared_ids: answer.shares_ids(facts),
        drifted: record.is_some() && kind != Kind::Own,
        refresh: kind == Kind::Own && record.is_some_and(|record| record.version != facts.version),
    }
}

pub fn confirm(
    engine: Engine,
    inspect: &Value,
    files: BTreeSet<String>,
    described: &BTreeMap<String, Value>,
    facts: &Facts,
) -> Result<Record, Vec<Reason>> {
    let answer = Answer { engine, inspect };
    let record = answer.record(files, described, facts);
    let mut reasons = answer.beyond(&record, facts);
    reasons.extend(answer.unseen_config(facts));
    if reasons.is_empty() {
        Ok(record)
    } else {
        Err(arranged(reasons))
    }
}

pub fn confirm_before_init(
    engine: Engine,
    inspect: &Value,
    files: BTreeSet<String>,
    described: &BTreeMap<String, Value>,
    facts: &Facts,
) -> Result<(), Vec<Reason>> {
    let answer = Answer { engine, inspect };
    let record = answer.record(files, described, facts);
    let reasons = answer.beyond(&record, facts);
    if reasons.is_empty() {
        Ok(())
    } else {
        Err(arranged(reasons))
    }
}

pub(crate) fn planned(networks: &BTreeSet<String>, facts: &Facts) -> Vec<Reason> {
    let networks = networks.iter();
    arranged(
        networks
            .filter_map(|name| network(name, true, facts))
            .collect(),
    )
}

fn arranged(mut reasons: Vec<Reason>) -> Vec<Reason> {
    reasons.sort_by(|left, right| (left.weight(), left).cmp(&(right.weight(), right)));
    reasons.dedup();
    reasons
}

fn changed(pointer: &str) -> Reason {
    Reason::new("containers.violation.changed")
        .with("field", pointer.trim_start_matches('/').replace('/', "."))
}

#[derive(Clone, Copy)]
struct Space {
    pointer: &'static str,
    name: &'static str,
    key: &'static str,
    allowed: &'static [&'static str],
}

const fn space(
    pointer: &'static str,
    name: &'static str,
    key: &'static str,
    allowed: &'static [&'static str],
) -> Space {
    Space {
        pointer,
        name,
        key,
        allowed,
    }
}

const NETWORKS: &str = "/NetworkSettings/Networks";

const ANNOTATIONS: [&str; 2] = ["/Config/Annotations", "/HostConfig/Annotations"];

const RESTART_POLICY: &str = "/HostConfig/RestartPolicy/Name";

const SHORT_ID: usize = 12;

const DOCKER_SPACES: &[Space] = &[
    space(
        "/HostConfig/IpcMode",
        "ipc",
        "containers.violation.host_ipc",
        &["", "none", "private", "shareable"],
    ),
    space(
        "/HostConfig/PidMode",
        "pid",
        "containers.violation.host_pid",
        &[""],
    ),
    space(
        "/HostConfig/UTSMode",
        "uts",
        "containers.violation.host_uts",
        &[""],
    ),
    space(
        "/HostConfig/CgroupnsMode",
        "cgroup",
        "containers.violation.host_cgroup",
        &["private"],
    ),
];

const PODMAN_SPACES: &[Space] = &[
    space(
        "/HostConfig/IpcMode",
        "ipc",
        "containers.violation.host_ipc",
        &["none", "private", "shareable"],
    ),
    space(
        "/HostConfig/PidMode",
        "pid",
        "containers.violation.host_pid",
        &["private"],
    ),
    space(
        "/HostConfig/UTSMode",
        "uts",
        "containers.violation.host_uts",
        &["private"],
    ),
    space(
        "/HostConfig/CgroupMode",
        "cgroup",
        "containers.violation.host_cgroup",
        &["private"],
    ),
];

const DOCKER_NETWORK: Space = space(
    "/HostConfig/NetworkMode",
    "network",
    "containers.violation.host_network",
    &["bridge", "default", "none"],
);

const PODMAN_NETWORK: Space = space(
    "/HostConfig/NetworkMode",
    "network",
    "containers.violation.host_network",
    &["bridge", "none"],
);

const DOCKER_USERS: Space = space(
    "/HostConfig/UsernsMode",
    "user",
    "containers.violation.host_users",
    &[""],
);

const PODMAN_USERS: Space = space(
    "/HostConfig/UsernsMode",
    "user",
    "containers.violation.host_users",
    &["", "private"],
);

struct Attachment<'a> {
    name: &'a str,
    id: &'a str,
    address: &'a Value,
    aliases: Option<Vec<&'a str>>,
}

impl<'a> Attachment<'a> {
    fn surest(&self) -> &'a str {
        if self.id.is_empty() {
            self.name
        } else {
            self.id
        }
    }

    fn address(&self) -> Value {
        match inspect::is_empty(self.address) {
            true => Value::Null,
            false => self.address.clone(),
        }
    }
}

struct Mount<'a> {
    kind: &'a str,
    name: &'a str,
    source: &'a str,
    target: &'a str,
    driver: &'a str,
    writable: bool,
    propagation: &'a str,
    options: Vec<&'a str>,
}

pub(crate) struct Answer<'a> {
    pub(crate) engine: Engine,
    pub(crate) inspect: &'a Value,
}

impl<'a> Answer<'a> {
    fn at(&self, pointer: &str) -> &'a Value {
        self.inspect.pointer(pointer).unwrap_or(&Value::Null)
    }

    pub(crate) fn text(&self, pointer: &str) -> Option<&'a str> {
        text(self.at(pointer))
    }

    fn list(&self, pointer: &str) -> Result<Vec<&'a str>, Reason> {
        list(self.at(pointer)).ok_or_else(|| unknown(dotted(pointer)))
    }

    fn pairs(&self, pointer: &str) -> Vec<(&'a str, &'a Value)> {
        self.at(pointer)
            .as_object()
            .map(|map| {
                map.iter()
                    .map(|(name, value)| (name.as_str(), value))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn record(
        &self,
        files: BTreeSet<String>,
        described: &BTreeMap<String, Value>,
        facts: &Facts,
    ) -> Record {
        Record {
            id: self.text("/Id").unwrap_or_default().to_owned(),
            version: facts.version.clone(),
            files,
            described: described.clone(),
            networks: self.joined_networks(facts),
            expected: Fingerprint::of(self.engine, self.inspect),
        }
    }

    fn beyond(&self, record: &Record, facts: &Facts) -> Vec<Reason> {
        let mut reasons = self.settings(facts);
        reasons.extend(self.surroundings(Some(record), true, facts));
        reasons.extend(self.beyond_own(facts));
        reasons.extend(self.unasked_annotations());
        if self.shares_ids(facts) && !facts.bounds.accept_shared_ids {
            reasons.push(Reason::new("containers.violation.shared_ids"));
        }
        if !self.is_left_stopped() {
            reasons.push(changed(RESTART_POLICY));
        }
        reasons.extend(self.differences(&record.described, facts));
        reasons
    }

    fn unseen_config(&self, facts: &Facts) -> Option<Reason> {
        let is_seen =
            facts.oci.is_some() && !matches!(self.text("/OCIConfigPath"), None | Some(""));
        (self.engine == Engine::PodmanLibpod && !is_seen).then(|| oci::unseen(""))
    }

    fn settings(&self, facts: &Facts) -> Vec<Reason> {
        let mut reasons = inspect::survey(self.engine, self.inspect);
        if !self.text("/Id").is_some_and(is_full_id) {
            reasons.push(unknown("Id"));
        }
        self.spaces(facts, &mut reasons);
        self.capabilities(facts, &mut reasons);
        self.security(&mut reasons);
        self.groups(&mut reasons);
        self.annotations(&mut reasons);
        self.devices(&mut reasons);
        self.mounts(&mut reasons);
        self.requests(&mut reasons);
        match self.engine {
            Engine::Docker => self.docker_only(&mut reasons),
            Engine::PodmanLibpod => {
                self.podman_only(&mut reasons);
                if let Some(config) = &facts.oci {
                    reasons.extend(oci::survey(self, config, &facts.bounds));
                }
            }
        }
        reasons
    }

    fn space(&self, space: Space, reasons: &mut Vec<Reason>) {
        match self.text(space.pointer) {
            Some(mode) if space.allowed.contains(&mode) => {}
            Some("host") => reasons.push(Reason::new(space.key)),
            Some(mode) => reasons.push(match mode.strip_prefix("container:") {
                Some(container) => Reason::new("containers.violation.joined")
                    .with("space", space.name)
                    .with("container", container),
                None => Reason::new("containers.violation.namespace")
                    .with("space", space.name)
                    .with("value", mode),
            }),
            None => reasons.push(unknown(dotted(space.pointer))),
        }
    }

    fn spaces(&self, facts: &Facts, reasons: &mut Vec<Reason>) {
        let spaces = match self.engine {
            Engine::Docker => DOCKER_SPACES,
            Engine::PodmanLibpod => PODMAN_SPACES,
        };
        for each in spaces {
            self.space(*each, reasons);
        }
        let mode = self.text(DOCKER_NETWORK.pointer);
        match self.engine {
            Engine::Docker => {
                if !mode.is_some_and(is_network_name) {
                    self.space(DOCKER_NETWORK, reasons);
                }
                let users = self.text(DOCKER_USERS.pointer);
                if users != Some("host") || facts.remapped.is_some() {
                    self.space(DOCKER_USERS, reasons);
                }
            }
            Engine::PodmanLibpod => {
                self.space(PODMAN_NETWORK, reasons);
                self.space(PODMAN_USERS, reasons);
            }
        }
    }

    fn added_capabilities(&self) -> Result<BTreeSet<String>, Reason> {
        let pointers: &[&str] = match self.engine {
            Engine::Docker => &["/HostConfig/CapAdd"],
            Engine::PodmanLibpod => &["/HostConfig/CapAdd", "/BoundingCaps", "/EffectiveCaps"],
        };
        let mut names = BTreeSet::new();
        for pointer in pointers {
            names.extend(self.list(pointer)?.into_iter().map(bare));
        }
        Ok(names)
    }

    fn capabilities(&self, facts: &Facts, reasons: &mut Vec<Reason>) {
        match self.added_capabilities() {
            Ok(names) => reasons.extend(
                names
                    .into_iter()
                    .filter(|name| !self.may_hold(name, &facts.bounds))
                    .map(capability),
            ),
            Err(reason) => reasons.push(reason),
        }
        reasons.extend(self.list("/HostConfig/CapDrop").err());
    }

    pub(crate) fn may_hold(&self, capability: &str, bounds: &Bounds) -> bool {
        OWN_CAPABILITIES.contains(&capability)
            || usual_capabilities(self.engine).contains(&capability)
            || bounds.allows_capability(capability)
    }

    fn beyond_own(&self, facts: &Facts) -> Vec<Reason> {
        let mut reasons = self.never_asked();
        match (self.added_capabilities(), self.list("/HostConfig/CapDrop")) {
            (Ok(mut names), Ok(dropped)) => {
                let dropped: BTreeSet<String> = dropped.into_iter().map(bare).collect();
                if self.engine == Engine::Docker && !dropped.contains("ALL") {
                    names.extend(
                        usual_capabilities(self.engine)
                            .iter()
                            .filter(|name| !dropped.contains(**name))
                            .map(|name| (*name).to_owned()),
                    );
                }
                names.retain(|name| {
                    !OWN_CAPABILITIES.contains(&name.as_str())
                        && !facts.bounds.allows_capability(name)
                });
                reasons.extend(names.into_iter().map(capability));
            }
            (Err(reason), _) | (_, Err(reason)) => reasons.push(reason),
        }
        reasons
    }

    fn never_asked(&self) -> Vec<Reason> {
        let is_ours = |pointer: &str| {
            let value = self.at(pointer);
            inspect::is_empty(value)
                || (pointer == "/HostConfig/CgroupParent" && value.as_str() == Some(SLICE))
        };
        [
            "/HostConfig/CgroupParent",
            "/HostConfig/GroupAdd",
            "/HostConfig/OomScoreAdj",
        ]
        .into_iter()
        .filter(|pointer| !is_ours(pointer))
        .map(changed)
        .collect()
    }

    fn security(&self, reasons: &mut Vec<Reason>) {
        match self.list("/HostConfig/SecurityOpt") {
            Ok(options) => reasons.extend(
                options
                    .into_iter()
                    .filter_map(|option| security_option(self.engine, option)),
            ),
            Err(reason) => reasons.push(reason),
        }
        match self.text("/AppArmorProfile") {
            Some(profile) if profile.is_empty() || is_apparmor(self.engine, profile) => {}
            Some(profile) => reasons
                .push(Reason::new("containers.violation.apparmor").with("profile", brief(profile))),
            None => reasons.push(unknown("AppArmorProfile")),
        }
    }

    fn groups(&self, reasons: &mut Vec<Reason>) {
        match self.list("/HostConfig/GroupAdd") {
            Ok(groups) => reasons.extend(
                groups
                    .into_iter()
                    .filter(|group| is_root_group(group))
                    .map(|group| Reason::new("containers.violation.group").with("group", group)),
            ),
            Err(reason) => reasons.push(reason),
        }
    }

    fn unasked_annotations(&self) -> Vec<Reason> {
        let set_by_engine: &[&str] = match self.engine {
            Engine::Docker => &[],
            Engine::PodmanLibpod => PODMAN_OWN_ANNOTATIONS,
        };
        ANNOTATIONS
            .iter()
            .flat_map(|pointer| self.pairs(pointer))
            .filter(|(name, _)| !set_by_engine.contains(name))
            .map(|(name, _)| Reason::new("containers.violation.annotation").with("name", name))
            .collect()
    }

    fn annotations(&self, reasons: &mut Vec<Reason>) {
        for pointer in ANNOTATIONS {
            for (name, value) in self.pairs(pointer) {
                let Some(value) = value.as_str() else {
                    reasons.push(unknown(format!("{}.{name}", dotted(pointer))));
                    continue;
                };
                reasons.extend(annotation(self.engine, name, value));
            }
        }
    }

    fn devices(&self, reasons: &mut Vec<Reason>) {
        for device in items(self.at("/HostConfig/Devices")) {
            if inspect::is_empty(device) {
                continue;
            }
            let path = device.get("PathOnHost").and_then(Value::as_str);
            reasons.push(
                Reason::new("containers.violation.device").with("path", path.unwrap_or_default()),
            );
        }
    }

    fn listed_mounts(&self) -> Result<Vec<Mount<'a>>, Reason> {
        items(self.at("/Mounts"))
            .iter()
            .enumerate()
            .map(|(index, mount)| {
                self.mount(mount)
                    .ok_or_else(|| unknown(format!("Mounts.{index}")))
            })
            .collect()
    }

    fn mount(&self, mount: &'a Value) -> Option<Mount<'a>> {
        mount.as_object()?;
        let field = |name: &str| text(mount.get(name).unwrap_or(&Value::Null));
        let mode = field("Mode")?
            .split(',')
            .filter(|option| !option.is_empty());
        let mut options = list(mount.get("Options").unwrap_or(&Value::Null))?;
        options.extend(mode);
        Some(Mount {
            kind: field("Type")?,
            name: field("Name")?,
            source: field("Source")?,
            target: field("Destination")?,
            driver: field("Driver")?,
            writable: mount.get("RW")?.as_bool()?,
            propagation: field("Propagation")?,
            options,
        })
    }

    fn mounts(&self, reasons: &mut Vec<Reason>) {
        let mounts = match self.listed_mounts() {
            Ok(mounts) => mounts,
            Err(reason) => return reasons.push(reason),
        };
        for mount in &mounts {
            let known = match mount.kind {
                "bind" => !mount.source.is_empty(),
                "volume" => !mount.name.is_empty(),
                "tmpfs" => mount.source.is_empty() && mount.name.is_empty(),
                _ => false,
            };
            if !known {
                reasons.push(
                    Reason::new("containers.violation.mount_type")
                        .with("value", mount.kind)
                        .with("target", mount.target),
                );
            }
            if mount.kind == "bind" && is_engine_socket(mount.source) {
                reasons.push(
                    Reason::new("containers.violation.engine_socket").with("path", mount.source),
                );
            }
            if mount.kind == "volume" && mount.driver != "local" {
                reasons.push(volume_driver(mount.name, mount.driver));
            }
            if !matches!(mount.propagation, "" | "private" | "rprivate") {
                reasons.push(
                    Reason::new("containers.violation.propagation")
                        .with("target", mount.target)
                        .with("value", mount.propagation),
                );
            }
            if !HostPath::parse(mount.target).is_some_and(|target| target.is_mount_target()) {
                reasons.push(
                    Reason::new("containers.violation.mount_target").with("target", mount.target),
                );
            }
            for option in &mount.options {
                if !is_mount_option(option) {
                    reasons.push(
                        Reason::new("containers.violation.mount_option")
                            .with("target", mount.target)
                            .with("value", *option),
                    );
                }
            }
        }
    }

    pub(crate) fn lists_mount(&self, source: &str, target: &str) -> bool {
        self.listed_mounts().is_ok_and(|mounts| {
            mounts.iter().any(|mount| {
                is_same_path(mount.target, target) && is_same_path(mount.source, source)
            })
        })
    }

    fn requests(&self, reasons: &mut Vec<Reason>) {
        let Ok(mounts) = self.listed_mounts() else {
            return;
        };
        let matches = |source: &str, target: &str| {
            mounts.iter().any(|mount| {
                is_same_path(mount.target, target)
                    && (source.is_empty()
                        || mount.name == source
                        || is_same_path(mount.source, source))
            })
        };
        match self.list("/HostConfig/Binds") {
            Ok(binds) => {
                for bind in binds {
                    let mut parts = bind.split(':');
                    let source = parts.next().unwrap_or_default();
                    let target = parts.next().unwrap_or_default();
                    if source.is_empty() || target.is_empty() || !matches(source, target) {
                        reasons.push(unlisted_mount(bind));
                    }
                }
            }
            Err(reason) => reasons.push(reason),
        }
        for request in items(self.at("/HostConfig/Mounts")) {
            let field = |name: &str| text(request.get(name).unwrap_or(&Value::Null));
            match (field("Source"), field("Target")) {
                (Some(""), Some(_)) if field("Type") == Some("tmpfs") => {}
                (Some(source), Some(target)) if matches(source, target) => {}
                (_, target) => reasons.push(unlisted_mount(target.unwrap_or_default())),
            }
        }
    }

    fn docker_only(&self, reasons: &mut Vec<Reason>) {
        for (pointer, wanted) in [
            ("/HostConfig/MaskedPaths", MASKED),
            ("/HostConfig/ReadonlyPaths", READ_ONLY),
        ] {
            match self.list(pointer) {
                Ok(paths) => reasons.extend(
                    wanted
                        .iter()
                        .filter(|path| !paths.contains(path))
                        .map(|path| {
                            Reason::new("containers.violation.unmasked").with("path", *path)
                        }),
                ),
                Err(reason) => reasons.push(reason),
            }
        }
        for (name, value) in self.pairs("/HostConfig/Sysctls") {
            if value.as_str().is_none() {
                reasons.push(unknown(format!("HostConfig.Sysctls.{name}")));
            }
            reasons.extend(sysctl(name));
        }
    }

    fn podman_only(&self, reasons: &mut Vec<Reason>) {
        match self.list("/Dependencies") {
            Ok(containers) => {
                let joined: Vec<&str> = self.joins();
                reasons.extend(
                    containers
                        .into_iter()
                        .filter(|container| !joined.contains(container))
                        .map(|container| {
                            Reason::new("containers.violation.requires")
                                .with("container", container)
                        }),
                );
            }
            Err(reason) => reasons.push(reason),
        }
        self.log_path(reasons);
        self.notify_socket(reasons);
        match self.text("/Config/Timezone") {
            Some(zone) if !zone.contains("..") && !zone.starts_with('/') => {}
            _ => reasons.push(unknown("Config.Timezone")),
        }
        match self.list("/Config/CreateCommand") {
            Ok(command) => created_with(&command, reasons),
            Err(reason) => reasons.push(reason),
        }
        for field in ["UidMap", "GidMap"] {
            if self
                .list(&format!("/HostConfig/IDMappings/{field}"))
                .is_err()
            {
                reasons.push(unknown(format!("HostConfig.IDMappings.{field}")));
            }
        }
    }

    fn log_path(&self, reasons: &mut Vec<Reason>) {
        let usual = self
            .text("/StaticDir")
            .map(|folder| format!("{folder}/ctr.log"));
        match self.text("/HostConfig/LogConfig/Path") {
            Some("") => {}
            Some(path) if usual.as_deref() == Some(path) => {}
            path => reasons.push(
                Reason::new("containers.violation.log_path").with("path", path.unwrap_or_default()),
            ),
        }
    }

    fn notify_socket(&self, reasons: &mut Vec<Reason>) {
        let mode = self.text("/Config/sdNotifyMode");
        let socket = self.text("/Config/sdNotifySocket");
        let known = matches!(
            mode,
            Some("" | "conmon" | "container" | "healthy" | "ignore")
        );
        if !known {
            reasons.push(unknown("Config.sdNotifyMode"));
        }
        if socket != Some("") && !matches!(mode, Some("conmon" | "ignore")) {
            reasons.push(
                Reason::new("containers.violation.notify_socket")
                    .with("path", socket.unwrap_or_default()),
            );
        }
    }

    fn surroundings(&self, record: Option<&Record>, own: bool, facts: &Facts) -> Vec<Reason> {
        let mut reasons = Vec::new();
        for mount in self.listed_mounts().unwrap_or_default() {
            match mount.kind {
                "volume" => reasons.extend(volume(mount.name, facts)),
                "bind" => reasons.extend(folder(&mount, record, facts)),
                _ => {}
            }
        }
        for name in self.network_names() {
            reasons.extend(network(name, own, facts));
        }
        reasons
    }

    fn attachments(&self) -> Vec<Attachment<'a>> {
        self.pairs(NETWORKS)
            .into_iter()
            .map(|(name, network)| {
                let field = |name: &str| network.get(name).unwrap_or(&Value::Null);
                let is_built_in = self.engine == Engine::Docker && DOCKER_NETWORKS.contains(&name);
                Attachment {
                    name,
                    id: match is_built_in {
                        true => "",
                        false => text(field("NetworkID")).unwrap_or_default(),
                    },
                    address: field("IPAMConfig"),
                    aliases: list(field("Aliases")),
                }
            })
            .collect()
    }

    fn first_network(&self) -> Option<&'a str> {
        let mode = self.text(DOCKER_NETWORK.pointer);
        match (self.engine, mode) {
            (Engine::Docker, Some("default")) => Some("bridge"),
            (Engine::Docker, Some(mode)) if is_network_name(mode) => Some(mode),
            _ => None,
        }
    }

    fn network_names(&self) -> BTreeSet<&'a str> {
        self.attachments()
            .iter()
            .flat_map(|attachment| [attachment.name, attachment.id])
            .filter(|name| !name.is_empty())
            .chain(self.first_network())
            .collect()
    }

    fn unseen_network(&self) -> Option<String> {
        let mode = self.text(DOCKER_NETWORK.pointer).unwrap_or_default();
        let is_told = !self.attachments().is_empty()
            || self.first_network().is_some()
            || mode.starts_with("container:")
            || [NO_NETWORK, SERVER_NETWORK].contains(&mode);
        (!is_told).then(|| match mode {
            "" => dotted(NETWORKS),
            mode => format!("HostConfig.NetworkMode={mode}"),
        })
    }

    fn joined_networks(&self, facts: &Facts) -> Vec<JoinedNetwork> {
        let mut joined: Vec<JoinedNetwork> = Vec::new();
        for attachment in self.attachments() {
            let (id, name) = match facts.network(attachment.surest()) {
                Some(network) => (network.id.as_str(), network.name.as_str()),
                None if attachment.surest() == NO_NETWORK => (NO_NETWORK, NO_NETWORK),
                None => continue,
            };
            joined.push(JoinedNetwork {
                id: id.to_owned(),
                name: name.to_owned(),
                address: attachment.address(),
            });
        }
        joined
    }

    fn is_as_recorded(&self, record: &Record, facts: &Facts) -> bool {
        let attachments = self.attachments();
        let is_known = |attachment: &Attachment<'_>, network: &JoinedNetwork| {
            let named = |name: &str| name == network.id || name == network.name;
            (attachment.id.is_empty() || named(attachment.id))
                && named(attachment.name)
                && attachment.address() == network.address
        };
        let same_networks = attachments.len() == record.networks.len()
            && attachments
                .iter()
                .all(|one| record.networks.iter().any(|network| is_known(one, network)))
            && record
                .networks
                .iter()
                .all(|network| attachments.iter().any(|one| is_known(one, network)));
        let same_settings = if record.version == facts.version {
            record.expected == Fingerprint::of(self.engine, self.inspect)
        } else {
            !record.described.is_empty() && self.differences(&record.described, facts).is_empty()
        };
        same_networks && same_settings && self.is_left_stopped()
    }

    fn is_left_stopped(&self) -> bool {
        matches!(self.text(RESTART_POLICY), Some("" | "no"))
    }

    fn differences(&self, described: &BTreeMap<String, Value>, facts: &Facts) -> Vec<Reason> {
        described
            .iter()
            .filter(|(pointer, wanted)| match pointer.as_str() {
                NETWORKS => !self.is_joined_as(wanted, facts),
                pointer if pointer == DOCKER_NETWORK.pointer => !text(wanted)
                    .zip(self.text(pointer))
                    .is_some_and(|(wanted, found)| match self.engine {
                        Engine::Docker => facts.is_same_network(wanted, found),
                        Engine::PodmanLibpod => wanted == found,
                    }),
                pointer => !inspect::is_as_described(self.engine, pointer, wanted, self.inspect),
            })
            .map(|(pointer, _)| changed(pointer))
            .collect()
    }

    fn is_joined_as(&self, wanted: &Value, facts: &Facts) -> bool {
        let wanted: Vec<(&String, &Value)> = match wanted {
            Value::Null => Vec::new(),
            Value::Object(wanted) => wanted
                .iter()
                .filter(|(name, _)| *name != NO_NETWORK)
                .collect(),
            _ => return false,
        };
        let given_by_engine = |alias: &str| {
            let id = self.text("/Id").unwrap_or_default();
            id.get(..SHORT_ID) == Some(alias)
                || self.text("/Config/Hostname") == Some(alias)
                || self.text("/Name").map(|name| name.trim_start_matches('/')) == Some(alias)
        };
        let mut attachments = self.attachments();
        attachments.retain(|one| one.name != NO_NETWORK);
        attachments.len() == wanted.len()
            && wanted.iter().all(|(name, options)| {
                attachments
                    .iter()
                    .filter(|one| facts.is_same_network(name, one.surest()))
                    .any(|one| {
                        let (Some(options), Some(found)) = (options.as_object(), &one.aliases)
                        else {
                            return false;
                        };
                        let Some(aliases) = list(options.get("Aliases").unwrap_or(&Value::Null))
                        else {
                            return false;
                        };
                        options.keys().all(|option| option == "Aliases")
                            && aliases.iter().all(|alias| found.contains(alias))
                            && found
                                .iter()
                                .all(|alias| aliases.contains(alias) || given_by_engine(alias))
                    })
            })
    }

    fn joins(&self) -> Vec<&'a str> {
        let spaces = match self.engine {
            Engine::Docker => DOCKER_SPACES,
            Engine::PodmanLibpod => PODMAN_SPACES,
        };
        spaces
            .iter()
            .chain([&DOCKER_NETWORK, &DOCKER_USERS])
            .filter_map(|space| self.text(space.pointer)?.strip_prefix("container:"))
            .collect()
    }

    pub(crate) fn uses(&self, facts: &Facts) -> Uses {
        let attachments = self.attachments();
        let is_told = |name: &str| {
            attachments.iter().any(|one| {
                let other = |network: &Network| network.id != one.id && network.name != one.id;
                one.name == name && !one.id.is_empty() && !facts.network(name).is_some_and(other)
            })
        };
        let networks = attachments.iter().map(Attachment::surest).chain(
            attachments
                .iter()
                .map(|one| one.name)
                .chain(self.first_network())
                .filter(|name| !is_told(name)),
        );
        let mut uses = Uses {
            networks: networks.map(str::to_owned).collect(),
            joins: self.joins().into_iter().map(str::to_owned).collect(),
            ..Uses::default()
        };
        uses.networks.extend(self.unseen_network());
        if let Ok(containers) = self.list("/Dependencies") {
            uses.joins.extend(containers.into_iter().map(str::to_owned));
        }
        let mounts = self.at("/Mounts");
        if !mounts.is_array() {
            uses.unresolved.insert("Mounts".to_owned());
        }
        for (index, mount) in items(mounts).iter().enumerate() {
            let place = || format!("Mounts.{index}");
            let readable = self.mount(mount);
            if readable.is_none() {
                uses.unresolved.insert(place());
            }
            let field = |name: &str| mount.get(name).and_then(Value::as_str);
            let writable = mount.get("RW").and_then(Value::as_bool) != Some(false);
            let name = field("Name").unwrap_or_default();
            let path = if name.is_empty() {
                field("Source").filter(|source| !source.is_empty())
            } else {
                uses.volumes.insert(name.to_owned());
                let Some(volume) = facts.volumes.get(name) else {
                    uses.unresolved.insert(name.to_owned());
                    continue;
                };
                let Some(device) = volume.device.as_deref() else {
                    continue;
                };
                Some(device)
            };
            let Some(path) = path else {
                if readable.is_some_and(|mount| mount.kind != "tmpfs") {
                    uses.unresolved.insert(place());
                }
                continue;
            };
            uses.add_path(path, writable, facts);
        }
        let Ok(command) = self.list("/Config/CreateCommand") else {
            uses.unresolved.insert("Config.CreateCommand".to_owned());
            return uses;
        };
        for Overlay { source, written } in command.into_iter().filter_map(overlaid) {
            let is_volume = source.starts_with(|first: char| first.is_ascii_alphanumeric());
            if !is_volume {
                uses.add_path(source, false, facts);
            }
            for path in written {
                uses.add_path(path, true, facts);
            }
        }
        uses
    }

    fn shares_ids(&self, facts: &Facts) -> bool {
        match self.engine {
            Engine::Docker => {
                !(self.text(DOCKER_USERS.pointer) == Some("")
                    && facts
                        .remapped
                        .is_some_and(|ids| facts.separates(ids.from.into(), ids.to.into())))
            }
            Engine::PodmanLibpod => {
                !(self.text(PODMAN_USERS.pointer) == Some("private")
                    && ["UidMap", "GidMap"].iter().all(|map| {
                        self.list(&format!("/HostConfig/IDMappings/{map}"))
                            .is_ok_and(|entries| {
                                !entries.is_empty()
                                    && entries.iter().all(|entry| {
                                        host_ids(entry)
                                            .is_some_and(|(from, to)| facts.separates(from, to))
                                    })
                            })
                    })
                    && facts
                        .oci
                        .as_ref()
                        .is_none_or(|config| oci::separates(config, facts)))
            }
        }
    }
}

pub(crate) fn is_mount_option(option: &str) -> bool {
    MOUNT_OPTIONS.contains(&option)
}

fn usual_capabilities(engine: Engine) -> &'static [&'static str] {
    match engine {
        Engine::Docker => DOCKER_CAPABILITIES,
        Engine::PodmanLibpod => PODMAN_CAPABILITIES,
    }
}

pub(crate) fn text(value: &Value) -> Option<&str> {
    match value {
        Value::Null => Some(""),
        Value::String(text) => Some(text),
        _ => None,
    }
}

pub(crate) fn list(value: &Value) -> Option<Vec<&str>> {
    match value {
        Value::Null => Some(Vec::new()),
        Value::Array(items) => items.iter().map(Value::as_str).collect(),
        _ => None,
    }
}

pub(crate) fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn dotted(pointer: &str) -> String {
    pointer.trim_start_matches('/').replace('/', ".")
}

pub(crate) fn bare(name: &str) -> String {
    let name = name.to_ascii_uppercase();
    name.strip_prefix("CAP_").unwrap_or(&name).to_owned()
}

fn brief(value: &str) -> String {
    const LONGEST: usize = 128;
    if value.starts_with('{') || value.len() > LONGEST {
        "custom".to_owned()
    } else {
        value.to_owned()
    }
}

pub(crate) fn capability(name: String) -> Reason {
    Reason::new("containers.violation.capability").with("capability", name)
}

fn volume_driver(volume: &str, driver: &str) -> Reason {
    Reason::new("containers.violation.volume_driver")
        .with("volume", volume)
        .with("driver", driver)
}

pub(crate) fn unlisted_mount(request: &str) -> Reason {
    Reason::new("containers.violation.unlisted_mount").with("value", request)
}

pub(crate) fn is_full_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_network_name(mode: &str) -> bool {
    !matches!(mode, "" | "default" | "host") && !mode.contains(':')
}

fn is_engine_socket(source: &str) -> bool {
    let name = source.rsplit('/').find(|part| !part.is_empty());
    name.is_some_and(|name| ENGINE_SOCKETS.contains(&name))
}

fn is_same_path(left: &str, right: &str) -> bool {
    HostPath::parse(left).is_some_and(|left| HostPath::parse(right) == Some(left))
}

pub(crate) fn is_apparmor(engine: Engine, profile: &str) -> bool {
    match engine {
        Engine::Docker => profile == "docker-default",
        Engine::PodmanLibpod => {
            profile
                .strip_prefix("containers-default-")
                .is_some_and(|version| {
                    !version.is_empty()
                        && version
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || byte == b'.')
                })
        }
    }
}

fn security_option(engine: Engine, option: &str) -> Option<Reason> {
    let (name, value) = option.split_once(['=', ':']).unwrap_or((option, "true"));
    let key = match (name, value) {
        ("no-new-privileges", "true" | "false") => return None,
        ("seccomp", "builtin") if engine == Engine::Docker => return None,
        ("apparmor", profile) if is_apparmor(engine, profile) => return None,
        ("seccomp", _) => "containers.violation.seccomp",
        ("apparmor", _) => "containers.violation.apparmor",
        ("mask" | "unmask" | "systempaths", _) => {
            return Some(Reason::new("containers.violation.unmasked").with("path", brief(value)));
        }
        _ => {
            return Some(
                Reason::new("containers.violation.security_option").with("value", brief(option)),
            );
        }
    };
    Some(Reason::new(key).with("profile", brief(value)))
}

pub(crate) fn annotation(engine: Engine, name: &str, value: &str) -> Option<Reason> {
    if name.starts_with("org.opencontainers.image.") {
        return None;
    }
    if engine == Engine::PodmanLibpod {
        if SAFE_ANNOTATIONS.contains(&name) || (name, value) == ("io.container.manager", "libpod") {
            return None;
        }
        match name.strip_prefix("io.podman.annotations.") {
            Some("privileged") if value == "FALSE" => return None,
            Some("privileged") => return Some(Reason::new("containers.violation.privileged")),
            Some(option @ ("apparmor" | "label" | "seccomp")) => {
                return security_option(engine, &format!("{option}={value}"));
            }
            _ => {}
        }
    }
    Some(Reason::new("containers.violation.annotation").with("name", name))
}

pub(crate) fn sysctl(name: &str) -> Option<Reason> {
    let inside = name.starts_with("net.")
        || name.starts_with("fs.mqueue.")
        || name.starts_with("kernel.msg")
        || name.starts_with("kernel.shm")
        || name == "kernel.sem";
    (!inside).then(|| Reason::new("containers.violation.sysctl").with("name", name))
}

struct Overlay<'a> {
    source: &'a str,
    written: Vec<&'a str>,
}

fn overlaid(argument: &str) -> Option<Overlay<'_>> {
    let mut parts = argument.split(':');
    let first = parts.next()?;
    let options: Vec<&str> = parts.skip(1).flat_map(|part| part.split(',')).collect();
    if !options.contains(&"O") {
        return None;
    }
    let value = match first.strip_prefix('-') {
        Some(long) if long.starts_with('-') => long.split_once('='),
        Some(short) => short.split_once('v'),
        None => Some(("", first)),
    };
    let source = value.map_or(argument, |(_, source)| source.trim_start_matches('='));
    let written = options
        .into_iter()
        .filter_map(|option| {
            option
                .strip_prefix("upperdir=")
                .or_else(|| option.strip_prefix("workdir="))
        })
        .collect();
    Some(Overlay { source, written })
}

fn is_root_group(group: &str) -> bool {
    group == "root" || group.parse::<i64>() == Ok(0)
}

fn created_with(command: &[&str], reasons: &mut Vec<Reason>) {
    for (index, argument) in command.iter().enumerate() {
        if overlaid(argument).is_some() {
            reasons.push(
                Reason::new("containers.violation.created_with").with("option", "--volume :O"),
            );
        }
        let (option, value) = match argument.split_once('=') {
            Some((option, value)) => (option, value),
            None => (
                *argument,
                command.get(index + 1).copied().unwrap_or_default(),
            ),
        };
        match option {
            "--security-opt" => reasons.extend(security_option(Engine::PodmanLibpod, value)),
            "--sysctl" => reasons.extend(sysctl(value.split('=').next().unwrap_or_default())),
            _ if UNSEEN_OPTIONS.contains(&option) => reasons
                .push(Reason::new("containers.violation.created_with").with("option", option)),
            _ => {}
        }
    }
}

fn volume(name: &str, facts: &Facts) -> Option<Reason> {
    match facts.volumes.get(name) {
        None => Some(Reason::new("containers.violation.volume_unknown").with("volume", name)),
        Some(volume) if volume.driver != "local" => Some(volume_driver(name, &volume.driver)),
        Some(volume) if volume.has_options => {
            Some(Reason::new("containers.violation.volume_options").with("volume", name))
        }
        Some(_) => None,
    }
}

fn folder(mount: &Mount<'_>, record: Option<&Record>, facts: &Facts) -> Option<Reason> {
    let source = mount.source;
    if is_engine_socket(source) {
        return None;
    }
    if !mount.writable
        && (LOCAL_TIME.contains(&source)
            || record.is_some_and(|record| record.files.contains(source)))
    {
        return None;
    }
    let allowed = HostPath::parse(source).filter(|folder| facts.bounds.allows_folder(folder));
    let Some(folder) = allowed else {
        return Some(Reason::new("containers.violation.folder").with("path", source));
    };
    match facts.real_paths.get(source) {
        Some(real) if HostPath::parse(real).as_ref() == Some(&folder) => None,
        real => Some(
            Reason::new("containers.violation.folder_link")
                .with("path", source)
                .with("target", real.cloned().unwrap_or_default()),
        ),
    }
}

fn network(name: &str, own: bool, facts: &Facts) -> Option<Reason> {
    let mut found = facts
        .networks
        .iter()
        .filter(|network| network.name == name || network.id == name)
        .peekable();
    if found.peek().is_none() {
        return match name {
            NO_NETWORK => None,
            SERVER_NETWORK => Some(Reason::new("containers.violation.host_network")),
            _ => Some(Reason::new("containers.violation.network_unknown").with("network", name)),
        };
    }
    found.find_map(|network| {
        let trusted = own && facts.bounds.trusted_networks.contains(&network.name);
        let about = |key| Reason::new(key).with("network", network.name.as_str());
        match network.driver.as_str() {
            "host" => Some(Reason::new("containers.violation.host_network")),
            "null" => None,
            _ if trusted => None,
            "bridge" if own => network.tie().map(|(setting, value)| {
                about("containers.violation.network_setting")
                    .with("setting", setting)
                    .with("value", value)
            }),
            "bridge" => None,
            driver => Some(about("containers.violation.network_driver").with("driver", driver)),
        }
    })
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn host_ids(entry: &str) -> Option<(u64, u64)> {
    let mut parts = entry.split(':');
    parts.next()?.parse::<u64>().ok()?;
    let from = parts.next()?.parse::<u64>().ok()?;
    let size = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() || size == 0 {
        return None;
    }
    Some((from, from.checked_add(size - 1)?))
}

impl fmt::Display for Kind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Own => "own",
            Self::Foreign => "foreign",
            Self::Violator => "violator",
        })
    }
}
