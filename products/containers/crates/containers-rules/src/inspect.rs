use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::kind::{Reason, SLICE, bare};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    Docker,
    PodmanLibpod,
}

#[derive(Clone, Copy)]
pub(crate) enum Rule {
    Safe,
    Is(&'static [&'static str], &'static str),
    Forbidden(&'static str),
    Checked,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Kept {
    No,
    Capabilities,
    Set,
    Ordered,
    Names,
}

pub(crate) struct Row {
    under: &'static str,
    rule: Rule,
    kept: Kept,
    names: &'static [&'static str],
}

pub(crate) const fn row(
    under: &'static str,
    rule: Rule,
    kept: Kept,
    names: &'static [&'static str],
) -> Row {
    Row {
        under,
        rule,
        kept,
        names,
    }
}

pub(crate) const UNKNOWN: &str = "containers.violation.unknown";
const INCOMPLETE: &str = "containers.violation.incomplete";

const SET_BY_ENGINE: &[&str] = &["HOME", "HOSTNAME", "TERM", "container"];

const NETWORK_ADDRESSES: &[&str] = &[
    "EndpointID",
    "Gateway",
    "GlobalIPv6Address",
    "GlobalIPv6PrefixLen",
    "IPAddress",
    "IPPrefixLen",
    "IPv6Gateway",
    "MacAddress",
];

const LIMITS: &[&str] = &[
    "BlkioWeight",
    "CpuCount",
    "CpuPercent",
    "CpuPeriod",
    "CpuQuota",
    "CpuRealtimePeriod",
    "CpuRealtimeRuntime",
    "CpuShares",
    "CpusetCpus",
    "CpusetMems",
    "IOMaximumBandwidth",
    "IOMaximumIOps",
    "KernelMemory",
    "Memory",
    "MemoryReservation",
    "MemorySwap",
    "MemorySwappiness",
    "NanoCpus",
    "OomKillDisable",
    "OomScoreAdj",
    "PidsLimit",
    "ShmSize",
];

const HEALTH_TIMES: &[&str] = &[
    "Interval",
    "Retries",
    "StartInterval",
    "StartPeriod",
    "Timeout",
];

const SHARED: &[Row] = &[
    row(
        "",
        Rule::Safe,
        Kept::No,
        &[
            "ExecIDs",
            "HostnamePath",
            "HostsPath",
            "MountLabel",
            "Name",
            "ProcessLabel",
            "ResolvConfPath",
            "RestartCount",
            "SizeRootFs",
            "SizeRw",
        ],
    ),
    row("", Rule::Safe, Kept::Set, &["Created", "Driver", "Image"]),
    row("", Rule::Safe, Kept::Ordered, &["Args", "Path"]),
    row("", Rule::Checked, Kept::Set, &["Id"]),
    row("", Rule::Checked, Kept::No, &["AppArmorProfile"]),
    row(
        "State",
        Rule::Safe,
        Kept::No,
        &[
            "Dead",
            "Error",
            "ExitCode",
            "FinishedAt",
            "OOMKilled",
            "Paused",
            "Pid",
            "Restarting",
            "Running",
            "StartedAt",
            "Status",
        ],
    ),
    row(
        "State/Health",
        Rule::Safe,
        Kept::No,
        &["FailingStreak", "Status"],
    ),
    row(
        "State/Health/Log/#",
        Rule::Safe,
        Kept::No,
        &["End", "ExitCode", "Output", "Start"],
    ),
    row("GraphDriver", Rule::Safe, Kept::No, &["Name"]),
    row("GraphDriver/Data", Rule::Safe, Kept::No, &["*"]),
    row(
        "Mounts/#",
        Rule::Checked,
        Kept::Set,
        &[
            "Destination",
            "Driver",
            "Mode",
            "Name",
            "Propagation",
            "RW",
            "Source",
            "Type",
        ],
    ),
    row("NetworkSettings", Rule::Safe, Kept::No, NETWORK_ADDRESSES),
    row(
        "NetworkSettings",
        Rule::Safe,
        Kept::No,
        &[
            "Bridge",
            "HairpinMode",
            "LinkLocalIPv6Address",
            "LinkLocalIPv6PrefixLen",
            "SandboxID",
            "SandboxKey",
        ],
    ),
    row(
        "NetworkSettings/SecondaryIPAddresses/#",
        Rule::Safe,
        Kept::No,
        &["Addr", "PrefixLen", "PrefixLength"],
    ),
    row(
        "NetworkSettings/SecondaryIPv6Addresses/#",
        Rule::Safe,
        Kept::No,
        &["Addr", "PrefixLen", "PrefixLength"],
    ),
    row(
        "NetworkSettings/Ports/*/#",
        Rule::Safe,
        Kept::No,
        &["HostIp", "HostPort"],
    ),
    row(
        "NetworkSettings/Networks/*",
        Rule::Safe,
        Kept::No,
        NETWORK_ADDRESSES,
    ),
    row(
        "NetworkSettings/Networks/*",
        Rule::Safe,
        Kept::No,
        &["Aliases", "Links", "NetworkID"],
    ),
    row(
        "NetworkSettings/Networks/*/DriverOpts",
        Rule::Forbidden("containers.violation.network_options"),
        Kept::No,
        &["*"],
    ),
    row(
        "Config",
        Rule::Safe,
        Kept::Set,
        &[
            "AttachStderr",
            "AttachStdin",
            "AttachStdout",
            "Domainname",
            "Hostname",
            "Image",
            "OpenStdin",
            "StdinOnce",
            "StopSignal",
            "StopTimeout",
            "Tty",
            "User",
            "WorkingDir",
        ],
    ),
    row(
        "Config",
        Rule::Safe,
        Kept::Ordered,
        &["Cmd", "Entrypoint", "OnBuild"],
    ),
    row("Config", Rule::Safe, Kept::Names, &["Env"]),
    row("Config/ExposedPorts", Rule::Safe, Kept::Set, &["*"]),
    row("Config/Labels", Rule::Safe, Kept::Set, &["*"]),
    row("Config/Volumes", Rule::Safe, Kept::Set, &["*"]),
    row("Config/Healthcheck", Rule::Safe, Kept::Set, HEALTH_TIMES),
    row("Config/Healthcheck", Rule::Safe, Kept::Ordered, &["Test"]),
    row("HostConfig", Rule::Safe, Kept::Set, LIMITS),
    row(
        "HostConfig",
        Rule::Safe,
        Kept::Set,
        &[
            "AutoRemove",
            "ConsoleSize",
            "ContainerIDFile",
            "Dns",
            "DnsOptions",
            "DnsSearch",
            "ExtraHosts",
            "Init",
            "Links",
            "PublishAllPorts",
            "ReadonlyRootfs",
            "VolumesFrom",
        ],
    ),
    row(
        "HostConfig",
        Rule::Checked,
        Kept::Set,
        &[
            "Binds",
            "IpcMode",
            "NetworkMode",
            "PidMode",
            "SecurityOpt",
            "UTSMode",
            "UsernsMode",
        ],
    ),
    row("HostConfig", Rule::Checked, Kept::Set, &["GroupAdd"]),
    row(
        "HostConfig",
        Rule::Is(
            &[
                "",
                "/docker",
                "docker",
                "machine.slice",
                "system.slice",
                SLICE,
            ],
            "containers.violation.cgroup_parent",
        ),
        Kept::Set,
        &["CgroupParent"],
    ),
    row(
        "HostConfig",
        Rule::Checked,
        Kept::Capabilities,
        &["CapAdd", "CapDrop"],
    ),
    row("HostConfig/Annotations", Rule::Checked, Kept::No, &["*"]),
    row(
        "HostConfig",
        Rule::Forbidden("containers.violation.privileged"),
        Kept::Set,
        &["Privileged"],
    ),
    row(
        "HostConfig",
        Rule::Forbidden("containers.violation.host_cgroup"),
        Kept::Set,
        &["Cgroup"],
    ),
    row(
        "HostConfig",
        Rule::Is(&["", "default"], "containers.violation.runtime"),
        Kept::Set,
        &["Isolation"],
    ),
    row(
        "HostConfig",
        Rule::Is(&["", "local"], "containers.violation.volume_driver"),
        Kept::Set,
        &["VolumeDriver"],
    ),
    row(
        "HostConfig/BlkioWeightDevice/#",
        Rule::Safe,
        Kept::Set,
        &["Path", "Weight"],
    ),
    row(
        "HostConfig/BlkioDeviceReadBps/#",
        Rule::Safe,
        Kept::Set,
        &["Path", "Rate"],
    ),
    row(
        "HostConfig/BlkioDeviceReadIOps/#",
        Rule::Safe,
        Kept::Set,
        &["Path", "Rate"],
    ),
    row(
        "HostConfig/BlkioDeviceWriteBps/#",
        Rule::Safe,
        Kept::Set,
        &["Path", "Rate"],
    ),
    row(
        "HostConfig/BlkioDeviceWriteIOps/#",
        Rule::Safe,
        Kept::Set,
        &["Path", "Rate"],
    ),
    row(
        "HostConfig/Devices/#",
        Rule::Checked,
        Kept::Set,
        &["CgroupPermissions", "PathInContainer", "PathOnHost"],
    ),
    row("HostConfig/LogConfig/Config", Rule::Safe, Kept::Set, &["*"]),
    row(
        "HostConfig/PortBindings/*/#",
        Rule::Safe,
        Kept::Set,
        &["HostIp", "HostPort"],
    ),
    row(
        "HostConfig/RestartPolicy",
        Rule::Safe,
        Kept::Set,
        &["MaximumRetryCount", "Name"],
    ),
    row("HostConfig/Tmpfs", Rule::Safe, Kept::Set, &["*"]),
    row(
        "HostConfig/Ulimits/#",
        Rule::Safe,
        Kept::No,
        &["Hard", "Name", "Soft"],
    ),
];

const DOCKER: &[Row] = &[
    row("", Rule::Safe, Kept::No, &["LogPath", "Platform"]),
    row("Storage/RootFS/Snapshot", Rule::Safe, Kept::No, &["Name"]),
    row("HostConfig", Rule::Safe, Kept::Set, &["Umask"]),
    row(
        "ImageManifestDescriptor",
        Rule::Safe,
        Kept::No,
        &[
            "artifactType",
            "data",
            "digest",
            "mediaType",
            "size",
            "urls",
        ],
    ),
    row(
        "ImageManifestDescriptor/annotations",
        Rule::Safe,
        Kept::No,
        &["*"],
    ),
    row(
        "ImageManifestDescriptor/platform",
        Rule::Safe,
        Kept::No,
        &["architecture", "os", "os.features", "os.version", "variant"],
    ),
    row(
        "NetworkSettings/Networks/*",
        Rule::Safe,
        Kept::No,
        &["DNSNames", "GwPriority"],
    ),
    row(
        "NetworkSettings/Networks/*/IPAMConfig",
        Rule::Safe,
        Kept::No,
        &["IPv4Address", "IPv6Address", "LinkLocalIPs"],
    ),
    row("Config", Rule::Safe, Kept::No, &["MacAddress"]),
    row(
        "Config",
        Rule::Safe,
        Kept::Set,
        &["ArgsEscaped", "NetworkDisabled"],
    ),
    row("Config", Rule::Safe, Kept::Ordered, &["Shell"]),
    row("HostConfig", Rule::Safe, Kept::Set, &["KernelMemoryTCP"]),
    row(
        "HostConfig",
        Rule::Checked,
        Kept::Set,
        &["CgroupnsMode", "MaskedPaths", "ReadonlyPaths"],
    ),
    row(
        "HostConfig",
        Rule::Is(
            &["", "io.containerd.runc.v2", "runc"],
            "containers.violation.runtime",
        ),
        Kept::Set,
        &["Runtime"],
    ),
    row(
        "HostConfig",
        Rule::Forbidden("containers.violation.device_rule"),
        Kept::Set,
        &["DeviceCgroupRules"],
    ),
    row(
        "HostConfig",
        Rule::Forbidden("containers.violation.device_request"),
        Kept::Set,
        &["DeviceRequests"],
    ),
    row("HostConfig/StorageOpt", Rule::Safe, Kept::Set, &["*"]),
    row("HostConfig/Sysctls", Rule::Checked, Kept::Set, &["*"]),
    row(
        "HostConfig/LogConfig",
        Rule::Is(
            &[
                "",
                "awslogs",
                "fluentd",
                "gcplogs",
                "gelf",
                "journald",
                "json-file",
                "local",
                "none",
                "splunk",
                "syslog",
            ],
            "containers.violation.log_driver",
        ),
        Kept::Set,
        &["Type"],
    ),
    row(
        "HostConfig/Mounts/#",
        Rule::Is(
            &["bind", "tmpfs", "volume"],
            "containers.violation.mount_type",
        ),
        Kept::Set,
        &["Type"],
    ),
    row(
        "HostConfig/Mounts/#",
        Rule::Checked,
        Kept::Set,
        &["Source", "Target"],
    ),
    row(
        "HostConfig/Mounts/#",
        Rule::Safe,
        Kept::Set,
        &["Consistency", "ReadOnly"],
    ),
    row(
        "HostConfig/Mounts/#/BindOptions",
        Rule::Is(
            &["", "private", "rprivate"],
            "containers.violation.propagation",
        ),
        Kept::Set,
        &["Propagation"],
    ),
    row(
        "HostConfig/Mounts/#/BindOptions",
        Rule::Safe,
        Kept::Set,
        &[
            "CreateMountpoint",
            "NonRecursive",
            "ReadOnlyForceRecursive",
            "ReadOnlyNonRecursive",
        ],
    ),
    row(
        "HostConfig/Mounts/#/VolumeOptions",
        Rule::Safe,
        Kept::Set,
        &["NoCopy"],
    ),
    row(
        "HostConfig/Mounts/#/VolumeOptions",
        Rule::Forbidden("containers.violation.subpath"),
        Kept::Set,
        &["Subpath"],
    ),
    row(
        "HostConfig/Mounts/#/VolumeOptions/Labels",
        Rule::Safe,
        Kept::Set,
        &["*"],
    ),
    row(
        "HostConfig/Mounts/#/VolumeOptions/DriverConfig",
        Rule::Is(&["", "local"], "containers.violation.volume_driver"),
        Kept::Set,
        &["Name"],
    ),
    row(
        "HostConfig/Mounts/#/VolumeOptions/DriverConfig/Options",
        Rule::Forbidden("containers.violation.volume_options"),
        Kept::No,
        &["*"],
    ),
    row(
        "HostConfig/Mounts/#/ImageOptions",
        Rule::Forbidden("containers.violation.subpath"),
        Kept::Set,
        &["Subpath"],
    ),
    row(
        "HostConfig/Mounts/#/TmpfsOptions",
        Rule::Safe,
        Kept::Set,
        &["Mode", "Options", "SizeBytes"],
    ),
];

const PODMAN: &[Row] = &[
    row(
        "",
        Rule::Safe,
        Kept::No,
        &["ConmonPidFile", "OCIConfigPath", "PidFile", "lockNumber"],
    ),
    row(
        "",
        Rule::Safe,
        Kept::Set,
        &[
            "ImageDigest",
            "ImageName",
            "KubeExitCodePropagation",
            "StaticDir",
            "UseImageHostname",
            "UseImageHosts",
        ],
    ),
    row(
        "",
        Rule::Checked,
        Kept::Capabilities,
        &["BoundingCaps", "EffectiveCaps"],
    ),
    row("", Rule::Checked, Kept::Set, &["Dependencies"]),
    row(
        "",
        Rule::Is(&["crun", "runc"], "containers.violation.runtime"),
        Kept::Set,
        &["OCIRuntime"],
    ),
    row(
        "",
        Rule::Forbidden("containers.violation.rootfs"),
        Kept::Set,
        &["Rootfs"],
    ),
    row(
        "",
        Rule::Forbidden("containers.violation.pod"),
        Kept::Set,
        &["IsInfra", "IsService", "Pod"],
    ),
    row(
        "State",
        Rule::Safe,
        Kept::No,
        &[
            "CgroupPath",
            "CheckpointLog",
            "CheckpointPath",
            "Checkpointed",
            "CheckpointedAt",
            "ConmonPid",
            "OciVersion",
            "RestoreLog",
            "Restored",
            "RestoredAt",
            "StoppedByUser",
        ],
    ),
    row("Mounts/#", Rule::Checked, Kept::Set, &["Options"]),
    row(
        "Mounts/#",
        Rule::Forbidden("containers.violation.subpath"),
        Kept::Set,
        &["SubPath"],
    ),
    row(
        "NetworkSettings",
        Rule::Safe,
        Kept::No,
        &["AdditionalMACAddresses"],
    ),
    row(
        "NetworkSettings/Networks/*",
        Rule::Safe,
        Kept::No,
        &["AdditionalMACAddresses"],
    ),
    row(
        "NetworkSettings/Networks/*/SecondaryIPAddresses/#",
        Rule::Safe,
        Kept::No,
        &["Addr", "PrefixLength"],
    ),
    row(
        "NetworkSettings/Networks/*/SecondaryIPv6Addresses/#",
        Rule::Safe,
        Kept::No,
        &["Addr", "PrefixLength"],
    ),
    row(
        "NetworkSettings/Networks/*/IPAMConfig",
        Rule::Safe,
        Kept::No,
        &["*"],
    ),
    row(
        "Config",
        Rule::Safe,
        Kept::Set,
        &[
            "HealthcheckMaxLogCount",
            "HealthcheckMaxLogSize",
            "HealthcheckOnFailureAction",
            "Passwd",
            "Timeout",
            "Umask",
        ],
    ),
    row("Config", Rule::Checked, Kept::No, &["CreateCommand"]),
    row("Config/Annotations", Rule::Checked, Kept::No, &["*"]),
    row(
        "Config",
        Rule::Checked,
        Kept::Set,
        &["Timezone", "sdNotifyMode", "sdNotifySocket"],
    ),
    row(
        "Config",
        Rule::Is(
            &["", "events_logger", "local"],
            "containers.violation.health_log",
        ),
        Kept::Set,
        &["HealthLogDestination"],
    ),
    row(
        "Config",
        Rule::Forbidden("containers.violation.systemd"),
        Kept::Set,
        &["SystemdMode"],
    ),
    row(
        "Config",
        Rule::Forbidden("containers.violation.chroot"),
        Kept::Set,
        &["ChrootDirs"],
    ),
    row(
        "Config/StartupHealthCheck",
        Rule::Safe,
        Kept::Set,
        HEALTH_TIMES,
    ),
    row(
        "Config/StartupHealthCheck",
        Rule::Safe,
        Kept::Set,
        &["Successes"],
    ),
    row(
        "Config/StartupHealthCheck",
        Rule::Safe,
        Kept::Ordered,
        &["Test"],
    ),
    row(
        "Config/Secrets/#",
        Rule::Safe,
        Kept::Set,
        &["GID", "ID", "Mode", "Name", "UID"],
    ),
    row(
        "HostConfig",
        Rule::Safe,
        Kept::Set,
        &["AutoRemoveImage", "CgroupManager", "DiskQuota"],
    ),
    row("HostConfig", Rule::Checked, Kept::Set, &["CgroupMode"]),
    row(
        "HostConfig",
        Rule::Is(&["oci"], "containers.violation.runtime"),
        Kept::Set,
        &["Runtime"],
    ),
    row(
        "HostConfig",
        Rule::Is(&["default"], "containers.violation.cgroups"),
        Kept::Set,
        &["Cgroups"],
    ),
    row(
        "HostConfig",
        Rule::Is(&["", "image", "none"], "containers.violation.hosts_file"),
        Kept::Set,
        &["HostsFile"],
    ),
    row(
        "HostConfig/CgroupConf",
        Rule::Forbidden("containers.violation.cgroups"),
        Kept::Set,
        &["*"],
    ),
    row(
        "HostConfig/IDMappings",
        Rule::Checked,
        Kept::Set,
        &["GidMap", "UidMap"],
    ),
    row(
        "HostConfig/LogConfig",
        Rule::Is(
            &[
                "",
                "journald",
                "json-file",
                "k8s-file",
                "none",
                "passthrough",
                "passthrough-tty",
            ],
            "containers.violation.log_driver",
        ),
        Kept::Set,
        &["Type"],
    ),
    row("HostConfig/LogConfig", Rule::Checked, Kept::Set, &["Path"]),
    row(
        "HostConfig/LogConfig",
        Rule::Safe,
        Kept::Set,
        &["Size", "Tag"],
    ),
];

const PRESENT: &[&str] = &[
    "/Config",
    "/HostConfig",
    "/HostConfig/Binds",
    "/HostConfig/CapAdd",
    "/HostConfig/CapDrop",
    "/HostConfig/Devices",
    "/HostConfig/IpcMode",
    "/HostConfig/NetworkMode",
    "/HostConfig/PidMode",
    "/HostConfig/Privileged",
    "/HostConfig/RestartPolicy/Name",
    "/HostConfig/SecurityOpt",
    "/HostConfig/UTSMode",
    "/HostConfig/UsernsMode",
    "/Mounts",
    "/NetworkSettings",
    "/State/Running",
];

const PRESENT_DOCKER: &[&str] = &[
    "/HostConfig/CgroupnsMode",
    "/HostConfig/DeviceCgroupRules",
    "/HostConfig/DeviceRequests",
    "/HostConfig/MaskedPaths",
    "/HostConfig/ReadonlyPaths",
    "/NetworkSettings/Networks",
];

const PRESENT_PODMAN: &[&str] = &[
    "/BoundingCaps",
    "/Dependencies",
    "/EffectiveCaps",
    "/HostConfig/CgroupMode",
    "/Pod",
    "/Rootfs",
];

#[derive(Default)]
pub(crate) struct Node {
    leaf: Option<(Rule, Kept)>,
    names: BTreeMap<&'static str, Node>,
    any: Option<Box<Node>>,
    item: Option<Box<Node>>,
}

impl Node {
    fn child(&mut self, segment: &'static str) -> &mut Node {
        match segment {
            "*" => self.any.get_or_insert_default(),
            "#" => self.item.get_or_insert_default(),
            name => self.names.entry(name).or_default(),
        }
    }

    fn field(&self, name: &str) -> Option<&Node> {
        self.names.get(name).or(self.any.as_deref())
    }

    fn is_kept(&self) -> bool {
        self.leaf.is_some_and(|(_, kept)| kept != Kept::No)
            || self
                .names
                .values()
                .chain(self.any.as_deref())
                .chain(self.item.as_deref())
                .any(Node::is_kept)
    }

    fn is_section(&self) -> bool {
        !self.names.is_empty()
    }
}

static DOCKER_FIELDS: LazyLock<Node> = LazyLock::new(|| tree(&[SHARED, DOCKER]));
static PODMAN_FIELDS: LazyLock<Node> = LazyLock::new(|| tree(&[SHARED, PODMAN]));

pub(crate) fn tree(tables: &[&[Row]]) -> Node {
    let mut root = Node::default();
    for row in tables.iter().flat_map(|table| table.iter()) {
        for name in row.names {
            let parent = row
                .under
                .split('/')
                .filter(|segment| !segment.is_empty())
                .fold(&mut root, Node::child);
            parent.child(name).leaf = Some((row.rule, row.kept));
        }
    }
    root
}

fn fields(engine: Engine) -> &'static Node {
    match engine {
        Engine::Docker => &DOCKER_FIELDS,
        Engine::PodmanLibpod => &PODMAN_FIELDS,
    }
}

pub(crate) fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(flag) => !flag,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
    }
}

fn is_plain(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.is_empty(),
        Value::Array(items) => items.iter().all(is_plain),
        _ => true,
    }
}

pub(crate) fn unknown(field: impl Into<String>) -> Reason {
    Reason::new(UNKNOWN).with("field", field)
}

pub(crate) fn survey(engine: Engine, inspect: &Value) -> Vec<Reason> {
    let mut reasons = Vec::new();
    let own: &[&str] = match engine {
        Engine::Docker => PRESENT_DOCKER,
        Engine::PodmanLibpod => PRESENT_PODMAN,
    };
    for pointer in PRESENT.iter().chain(own) {
        if inspect.pointer(pointer).is_none() {
            reasons.push(Reason::new(INCOMPLETE).with("field", dotted(pointer)));
        }
    }
    demand(fields(engine), inspect, &mut Vec::new(), &mut reasons);
    walk(fields(engine), inspect, &mut Vec::new(), &mut reasons);
    reasons
}

fn dotted(pointer: &str) -> String {
    pointer.trim_start_matches('/').replace('/', ".")
}

fn demand(node: &Node, value: &Value, path: &mut Vec<String>, reasons: &mut Vec<Reason>) {
    if let Some((Rule::Is(allowed, key), _)) = node.leaf
        && is_empty(value)
        && !allowed.contains(&"")
    {
        reasons.push(
            Reason::new(key)
                .with("field", path.join("."))
                .with("value", ""),
        );
    }
    for (name, child) in &node.names {
        path.push((*name).to_owned());
        demand(
            child,
            value.get(name).unwrap_or(&Value::Null),
            path,
            reasons,
        );
        path.pop();
    }
}

pub(crate) fn walk(node: &Node, value: &Value, path: &mut Vec<String>, reasons: &mut Vec<Reason>) {
    if is_empty(value) {
        return;
    }
    if let Some((rule, _)) = node.leaf {
        match rule {
            Rule::Checked => {}
            Rule::Safe if is_plain(value) => {}
            Rule::Safe => match value.as_object() {
                Some(map) => reasons.extend(
                    map.keys()
                        .map(|name| unknown(format!("{}.{name}", path.join(".")))),
                ),
                None => reasons.push(unknown(path.join("."))),
            },
            Rule::Forbidden(key) => reasons.push(Reason::new(key).with("field", path.join("."))),
            Rule::Is(allowed, key) => match value.as_str() {
                Some(text) if allowed.contains(&text) => {}
                Some(text) => reasons.push(
                    Reason::new(key)
                        .with("field", path.join("."))
                        .with("value", text),
                ),
                None => reasons.push(unknown(path.join("."))),
            },
        }
        return;
    }
    match value {
        Value::Object(map) if node.is_section() || node.any.is_some() => {
            for (name, inner) in map {
                path.push(name.clone());
                match node.field(name) {
                    Some(child) => walk(child, inner, path, reasons),
                    None if is_empty(inner) => {}
                    None => reasons.push(unknown(path.join("."))),
                }
                path.pop();
            }
        }
        Value::Array(items) => match &node.item {
            Some(child) => {
                for (index, inner) in items.iter().enumerate() {
                    path.push(index.to_string());
                    walk(child, inner, path, reasons);
                    path.pop();
                }
            }
            None => reasons.push(unknown(path.join("."))),
        },
        _ => reasons.push(unknown(path.join("."))),
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Fingerprint(BTreeMap<String, Value>);

impl Fingerprint {
    pub fn of(engine: Engine, inspect: &Value) -> Self {
        let mut kept = BTreeMap::new();
        collect(fields(engine), inspect, "", &mut kept);
        Self(kept)
    }
}

fn collect(node: &Node, value: &Value, prefix: &str, kept: &mut BTreeMap<String, Value>) {
    for (name, child) in &node.names {
        let Some(inner) = value.get(name) else {
            continue;
        };
        let path = if prefix.is_empty() {
            (*name).to_owned()
        } else {
            format!("{prefix}.{name}")
        };
        if prefix.is_empty() && child.is_section() {
            collect(child, inner, &path, kept);
        } else if let Some(canonical) = canonical(child, inner) {
            kept.insert(path, canonical);
        }
    }
}

fn canonical(node: &Node, value: &Value) -> Option<Value> {
    if is_empty(value) {
        return None;
    }
    if let Some((_, kept)) = node.leaf {
        return match kept {
            Kept::No => None,
            Kept::Ordered => Some(value.clone()),
            Kept::Set => Some(sorted(value)),
            Kept::Names => Some(names(value)),
            Kept::Capabilities => Some(capabilities(value)),
        };
    }
    match value {
        Value::Object(map) => {
            let mut ordered: Vec<(&String, &Value)> = map.iter().collect();
            ordered.sort_by_key(|(name, _)| *name);
            let mut kept = Map::new();
            for (name, inner) in ordered {
                let Some(child) = node.field(name) else {
                    continue;
                };
                match canonical(child, inner) {
                    Some(inner) => kept.insert(name.clone(), inner),
                    None if node.any.is_some() && child.is_kept() => {
                        kept.insert(name.clone(), Value::Null)
                    }
                    None => None,
                };
            }
            (!kept.is_empty()).then_some(Value::Object(kept))
        }
        Value::Array(items) => {
            let child = node.item.as_deref()?;
            let kept: Vec<Value> = items
                .iter()
                .filter_map(|item| canonical(child, item))
                .collect();
            (!kept.is_empty()).then(|| sorted(&Value::Array(kept)))
        }
        _ => None,
    }
}

fn sorted(value: &Value) -> Value {
    match value {
        Value::Array(items) => {
            let mut items = items.clone();
            items.sort_by_cached_key(Value::to_string);
            Value::Array(items)
        }
        other => other.clone(),
    }
}

fn names(value: &Value) -> Value {
    let entries = value.as_array().map(Vec::as_slice).unwrap_or_default();
    let names = entries
        .iter()
        .filter_map(Value::as_str)
        .map(|entry| entry.split_once('=').map_or(entry, |(name, _)| name))
        .filter(|name| !SET_BY_ENGINE.contains(name))
        .map(|name| Value::String(name.to_owned()));
    sorted(&Value::Array(names.collect()))
}

fn capabilities(value: &Value) -> Value {
    let entries = value.as_array().map(Vec::as_slice).unwrap_or_default();
    let names = entries.iter().map(|entry| match entry.as_str() {
        Some(name) => Value::String(bare(name)),
        None => entry.clone(),
    });
    sorted(&Value::Array(names.collect()))
}

pub(crate) fn is_as_described(
    engine: Engine,
    pointer: &str,
    wanted: &Value,
    inspect: &Value,
) -> bool {
    let field = pointer
        .split('/')
        .skip(1)
        .try_fold(fields(engine), |node, name| node.field(name));
    let found = inspect.pointer(pointer).unwrap_or(&Value::Null);
    field.is_some_and(|node| agrees(node, wanted, found))
}

fn agrees(node: &Node, wanted: &Value, found: &Value) -> bool {
    if is_empty(wanted) || is_empty(found) {
        let may_have_more = matches!(node.leaf, Some((_, Kept::Names)));
        return is_empty(wanted) && (may_have_more || is_empty(found));
    }
    if let Some((_, kept)) = node.leaf {
        return match kept {
            Kept::Ordered => wanted == found,
            Kept::Names => has_variables(wanted, found),
            Kept::Capabilities => capabilities(wanted) == capabilities(found),
            Kept::No | Kept::Set => sorted(wanted) == sorted(found),
        };
    }
    match (wanted, found) {
        (Value::Object(wanted), Value::Object(found)) => {
            let same_names = || {
                wanted.len() == found.len() && wanted.keys().all(|name| found.contains_key(name))
            };
            (node.any.is_none() || same_names())
                && wanted.iter().all(|(name, inner)| {
                    let found = found.get(name).unwrap_or(&Value::Null);
                    node.field(name)
                        .is_some_and(|child| agrees(child, inner, found))
                })
        }
        (Value::Array(wanted), Value::Array(found)) => {
            let Some(child) = node.item.as_deref() else {
                return false;
            };
            let mut left: Vec<&Value> = found.iter().collect();
            wanted.len() == found.len()
                && wanted.iter().all(|wanted| {
                    left.iter()
                        .position(|found| agrees(child, wanted, found))
                        .map(|index| left.swap_remove(index))
                        .is_some()
                })
        }
        _ => false,
    }
}

fn has_variables(wanted: &Value, found: &Value) -> bool {
    let (Some(wanted), Some(found)) = (wanted.as_array(), found.as_array()) else {
        return false;
    };
    let named = |entry: &Value, name: &str| {
        entry
            .as_str()
            .and_then(|entry| entry.split_once('='))
            .is_some_and(|(found, _)| found == name)
    };
    wanted.iter().all(|entry| match entry.as_str() {
        Some(text) if text.contains('=') => found.contains(entry),
        Some(name) => found.iter().any(|entry| named(entry, name)),
        None => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_is_described_once() {
        for tables in [[SHARED, DOCKER], [SHARED, PODMAN]] {
            let mut seen = std::collections::BTreeSet::new();
            for row in tables.iter().flat_map(|table| table.iter()) {
                for name in row.names {
                    let path = format!("{}/{name}", row.under);
                    assert!(seen.insert(path.clone()), "{path} is described twice");
                }
            }
            for path in &seen {
                assert!(
                    !seen
                        .iter()
                        .any(|other| other.starts_with(&format!("{path}/"))),
                    "{path} is both a value and a section",
                );
            }
        }
    }
}
