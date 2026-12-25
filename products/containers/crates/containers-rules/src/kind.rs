use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::inspect::{self, Engine, Fingerprint, unknown};
use crate::taint::{HostPath, Uses};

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
            "containers.violation.unknown" | "containers.violation.incomplete" => 3,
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
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub id: String,
    pub files: BTreeSet<String>,
    pub expected: Fingerprint,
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
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bounds {
    pub stacks: HostPath,
    pub folders: Vec<HostPath>,
    pub trusted_networks: BTreeSet<String>,
    pub capabilities: BTreeSet<String>,
    pub accept_shared_ids: bool,
}

impl Bounds {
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
}

impl Facts {
    fn separates(&self, from: u64, to: u64) -> bool {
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
    let unchanged = record.is_some_and(|record| {
        record.expected == Fingerprint::of(engine, inspect)
            && matches!(
                answer.text("/HostConfig/RestartPolicy/Name"),
                Some("" | "no")
            )
    });
    let mut settings = answer.settings(facts);
    let mut surroundings = answer.surroundings(record, facts);
    if unchanged {
        surroundings.extend(answer.beyond_own(facts));
    }
    let kind = match (unchanged, settings.is_empty(), surroundings.is_empty()) {
        (true, true, _) => Kind::Own,
        (false, true, true) => Kind::Foreign,
        _ => Kind::Violator,
    };
    settings.append(&mut surroundings);
    settings.sort_by(|left, right| (left.weight(), left).cmp(&(right.weight(), right)));
    settings.dedup();
    Verdict {
        kind,
        reasons: settings,
        shared_ids: answer.shares_ids(facts),
        drifted: record.is_some() && kind != Kind::Own,
    }
}

pub fn confirm(
    engine: Engine,
    inspect: &Value,
    files: BTreeSet<String>,
    described: &BTreeMap<String, Value>,
    facts: &Facts,
) -> Result<Record, Vec<Reason>> {
    let record = Record {
        id: Answer { engine, inspect }
            .text("/Id")
            .unwrap_or_default()
            .to_owned(),
        files,
        expected: Fingerprint::of(engine, inspect),
    };
    let verdict = classify(engine, inspect, Some(&record), facts);
    let mut reasons = verdict.reasons;
    if verdict.shared_ids && !facts.bounds.accept_shared_ids {
        reasons.push(Reason::new("containers.violation.shared_ids"));
    }
    if verdict.kind != Kind::Own && reasons.is_empty() {
        reasons.push(changed("/HostConfig/RestartPolicy/Name"));
    }
    for (pointer, wanted) in described {
        let found = inspect.pointer(pointer).unwrap_or(&Value::Null);
        if !inspect::is_same(engine, pointer, wanted, found) {
            reasons.push(changed(pointer));
        }
    }
    if reasons.is_empty() {
        Ok(record)
    } else {
        Err(reasons)
    }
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

    fn settings(&self, facts: &Facts) -> Vec<Reason> {
        let mut reasons = inspect::survey(self.engine, self.inspect);
        if !self.text("/Id").is_some_and(is_full_id) {
            reasons.push(unknown("Id"));
        }
        self.spaces(facts, &mut reasons);
        self.capabilities(facts, &mut reasons);
        self.security(&mut reasons);
        self.annotations(&mut reasons);
        self.devices(&mut reasons);
        self.mounts(&mut reasons);
        self.requests(&mut reasons);
        match self.engine {
            Engine::Docker => self.docker_only(&mut reasons),
            Engine::PodmanLibpod => self.podman_only(&mut reasons),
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
        let usual = usual_capabilities(self.engine);
        match self.added_capabilities() {
            Ok(names) => reasons.extend(
                names
                    .into_iter()
                    .filter(|name| {
                        !OWN_CAPABILITIES.contains(&name.as_str())
                            && !usual.contains(&name.as_str())
                            && !facts.bounds.allows_capability(name)
                    })
                    .map(capability),
            ),
            Err(reason) => reasons.push(reason),
        }
        reasons.extend(self.list("/HostConfig/CapDrop").err());
    }

    fn beyond_own(&self, facts: &Facts) -> Vec<Reason> {
        let mut names = match (self.added_capabilities(), self.list("/HostConfig/CapDrop")) {
            (Ok(names), Ok(dropped)) => {
                let dropped: BTreeSet<String> = dropped.into_iter().map(bare).collect();
                let mut names = names;
                if self.engine == Engine::Docker && !dropped.contains("ALL") {
                    names.extend(
                        usual_capabilities(self.engine)
                            .iter()
                            .filter(|name| !dropped.contains(**name))
                            .map(|name| (*name).to_owned()),
                    );
                }
                names
            }
            (Err(reason), _) | (_, Err(reason)) => return vec![reason],
        };
        names.retain(|name| {
            !OWN_CAPABILITIES.contains(&name.as_str()) && !facts.bounds.allows_capability(name)
        });
        names.into_iter().map(capability).collect()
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

    fn annotations(&self, reasons: &mut Vec<Reason>) {
        for pointer in ["/Config/Annotations", "/HostConfig/Annotations"] {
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
                if !MOUNT_OPTIONS.contains(option) && !option.starts_with("idmap=") {
                    reasons.push(
                        Reason::new("containers.violation.mount_option")
                            .with("target", mount.target)
                            .with("value", *option),
                    );
                }
            }
        }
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

    fn surroundings(&self, record: Option<&Record>, facts: &Facts) -> Vec<Reason> {
        let mut reasons = Vec::new();
        for mount in self.listed_mounts().unwrap_or_default() {
            match mount.kind {
                "volume" => reasons.extend(volume(mount.name, facts)),
                "bind" => reasons.extend(folder(&mount, record, facts)),
                _ => {}
            }
        }
        for name in self.network_names() {
            reasons.extend(network(name, facts));
        }
        reasons
    }

    fn network_names(&self) -> BTreeSet<&'a str> {
        let mut names: BTreeSet<&str> = self
            .pairs("/NetworkSettings/Networks")
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        if self.engine == Engine::Docker {
            match self.text(DOCKER_NETWORK.pointer) {
                Some("default") => {
                    names.insert("bridge");
                }
                Some(mode) if is_network_name(mode) => {
                    names.insert(mode);
                }
                _ => {}
            }
        }
        names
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
        let mut uses = Uses {
            networks: self
                .network_names()
                .into_iter()
                .map(str::to_owned)
                .collect(),
            joins: self.joins().into_iter().map(str::to_owned).collect(),
            ..Uses::default()
        };
        if let Ok(containers) = self.list("/Dependencies") {
            uses.joins.extend(containers.into_iter().map(str::to_owned));
        }
        for mount in items(self.at("/Mounts")) {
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
                volume.device.as_deref()
            };
            let Some(path) = path else {
                continue;
            };
            match facts.real_paths.get(path).map(|real| HostPath::parse(real)) {
                Some(Some(real)) => uses.add_folder(real, writable, &facts.volumes),
                Some(None) | None => {
                    uses.unresolved.insert(path.to_owned());
                }
            }
            if let Some(folder) = HostPath::parse(path) {
                uses.add_folder(folder, writable, &facts.volumes);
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
                    }))
            }
        }
    }
}

fn usual_capabilities(engine: Engine) -> &'static [&'static str] {
    match engine {
        Engine::Docker => DOCKER_CAPABILITIES,
        Engine::PodmanLibpod => PODMAN_CAPABILITIES,
    }
}

fn text(value: &Value) -> Option<&str> {
    match value {
        Value::Null => Some(""),
        Value::String(text) => Some(text),
        _ => None,
    }
}

fn list(value: &Value) -> Option<Vec<&str>> {
    match value {
        Value::Null => Some(Vec::new()),
        Value::Array(items) => items.iter().map(Value::as_str).collect(),
        _ => None,
    }
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn dotted(pointer: &str) -> String {
    pointer.trim_start_matches('/').replace('/', ".")
}

fn bare(name: &str) -> String {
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

fn capability(name: String) -> Reason {
    Reason::new("containers.violation.capability").with("capability", name)
}

fn volume_driver(volume: &str, driver: &str) -> Reason {
    Reason::new("containers.violation.volume_driver")
        .with("volume", volume)
        .with("driver", driver)
}

fn unlisted_mount(request: &str) -> Reason {
    Reason::new("containers.violation.unlisted_mount").with("value", request)
}

fn is_full_id(id: &str) -> bool {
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

fn is_apparmor(engine: Engine, profile: &str) -> bool {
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

fn annotation(engine: Engine, name: &str, value: &str) -> Option<Reason> {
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

fn sysctl(name: &str) -> Option<Reason> {
    let inside = name.starts_with("net.")
        || name.starts_with("fs.mqueue.")
        || name.starts_with("kernel.msg")
        || name.starts_with("kernel.shm")
        || name == "kernel.sem";
    (!inside).then(|| Reason::new("containers.violation.sysctl").with("name", name))
}

fn created_with(command: &[&str], reasons: &mut Vec<Reason>) {
    for (index, argument) in command.iter().enumerate() {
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

fn network(name: &str, facts: &Facts) -> Option<Reason> {
    let mut found = facts
        .networks
        .iter()
        .filter(|network| network.name == name || network.id == name)
        .peekable();
    if found.peek().is_none() {
        return Some(match name {
            "host" => Reason::new("containers.violation.host_network"),
            _ => Reason::new("containers.violation.network_unknown").with("network", name),
        });
    }
    let foreign = found.find(|network| !matches!(network.driver.as_str(), "bridge" | "null"))?;
    if foreign.driver == "host" {
        return Some(Reason::new("containers.violation.host_network"));
    }
    Some(
        Reason::new("containers.violation.network_driver")
            .with("network", name)
            .with("driver", foreign.driver.as_str()),
    )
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
