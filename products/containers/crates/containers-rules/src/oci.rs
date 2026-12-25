use std::sync::LazyLock;

use serde_json::Value;

use crate::inspect::{Kept, Node, Row, Rule, UNKNOWN, row, tree, walk};
use crate::kind::{
    Answer, Bounds, Facts, Reason, annotation, bare, capability, is_apparmor, is_mount_option,
    items, list, sysctl, text, unlisted_mount,
};
use crate::taint::HostPath;

const FILE: &str = "oci";
const UNSEEN: &str = "containers.violation.unseen";

const FIELDS: &[Row] = &[
    row(
        "",
        Rule::Safe,
        Kept::No,
        &["domainname", "hostname", "ociVersion"],
    ),
    row("annotations", Rule::Checked, Kept::No, &["*"]),
    row(
        "",
        Rule::Forbidden("containers.violation.hook"),
        Kept::No,
        &["hooks"],
    ),
    row("root", Rule::Safe, Kept::No, &["path", "readonly"]),
    row(
        "process",
        Rule::Safe,
        Kept::No,
        &[
            "args",
            "cwd",
            "env",
            "noNewPrivileges",
            "oomScoreAdj",
            "terminal",
        ],
    ),
    row(
        "process",
        Rule::Checked,
        Kept::No,
        &["apparmorProfile", "selinuxLabel"],
    ),
    row(
        "process/consoleSize",
        Rule::Safe,
        Kept::No,
        &["height", "width"],
    ),
    row(
        "process/user",
        Rule::Safe,
        Kept::No,
        &["additionalGids", "gid", "uid", "umask"],
    ),
    row(
        "process/capabilities",
        Rule::Checked,
        Kept::No,
        &[
            "ambient",
            "bounding",
            "effective",
            "inheritable",
            "permitted",
        ],
    ),
    row(
        "process/rlimits/#",
        Rule::Safe,
        Kept::No,
        &["hard", "soft", "type"],
    ),
    row(
        "mounts/#",
        Rule::Checked,
        Kept::No,
        &["destination", "options", "source", "type"],
    ),
    row("mounts/#/uidMappings/#", Rule::Checked, Kept::No, MAPPING),
    row("mounts/#/gidMappings/#", Rule::Checked, Kept::No, MAPPING),
    row(
        "linux",
        Rule::Checked,
        Kept::No,
        &[
            "cgroupsPath",
            "maskedPaths",
            "readonlyPaths",
            "rootfsPropagation",
        ],
    ),
    row("linux", Rule::Safe, Kept::No, &["mountLabel"]),
    row("linux/uidMappings/#", Rule::Checked, Kept::No, MAPPING),
    row("linux/gidMappings/#", Rule::Checked, Kept::No, MAPPING),
    row("linux/sysctl", Rule::Checked, Kept::No, &["*"]),
    row(
        "linux/namespaces/#",
        Rule::Checked,
        Kept::No,
        &["path", "type"],
    ),
    row(
        "linux/devices/#",
        Rule::Checked,
        Kept::No,
        &["fileMode", "gid", "major", "minor", "path", "type", "uid"],
    ),
    row(
        "linux/seccomp",
        Rule::Safe,
        Kept::No,
        &["architectures", "defaultErrnoRet"],
    ),
    row("linux/seccomp", Rule::Checked, Kept::No, &["defaultAction"]),
    row(
        "linux/seccomp/syscalls/#",
        Rule::Checked,
        Kept::No,
        &["action", "errnoRet", "names"],
    ),
    row(
        "linux/seccomp/syscalls/#/args/#",
        Rule::Safe,
        Kept::No,
        &["index", "op", "value", "valueTwo"],
    ),
    row(
        "linux/resources/devices/#",
        Rule::Checked,
        Kept::No,
        &["access", "allow", "major", "minor", "type"],
    ),
    row(
        "linux/resources",
        Rule::Forbidden("containers.violation.cgroups"),
        Kept::No,
        &["unified"],
    ),
    row(
        "linux/resources/cpu",
        Rule::Safe,
        Kept::No,
        &[
            "burst",
            "cpus",
            "idle",
            "mems",
            "period",
            "quota",
            "realtimePeriod",
            "realtimeRuntime",
            "shares",
        ],
    ),
    row(
        "linux/resources/memory",
        Rule::Safe,
        Kept::No,
        &[
            "checkBeforeUpdate",
            "disableOOMKiller",
            "kernel",
            "kernelTCP",
            "limit",
            "reservation",
            "swap",
            "swappiness",
            "useHierarchy",
        ],
    ),
    row("linux/resources/pids", Rule::Safe, Kept::No, &["limit"]),
    row(
        "linux/resources/blockIO",
        Rule::Safe,
        Kept::No,
        &["leafWeight", "weight"],
    ),
    row(
        "linux/resources/blockIO/weightDevice/#",
        Rule::Safe,
        Kept::No,
        &["leafWeight", "major", "minor", "weight"],
    ),
    row(
        "linux/resources/blockIO/throttleReadBpsDevice/#",
        Rule::Safe,
        Kept::No,
        THROTTLE,
    ),
    row(
        "linux/resources/blockIO/throttleReadIOPSDevice/#",
        Rule::Safe,
        Kept::No,
        THROTTLE,
    ),
    row(
        "linux/resources/blockIO/throttleWriteBpsDevice/#",
        Rule::Safe,
        Kept::No,
        THROTTLE,
    ),
    row(
        "linux/resources/blockIO/throttleWriteIOPSDevice/#",
        Rule::Safe,
        Kept::No,
        THROTTLE,
    ),
    row(
        "linux/resources/hugepageLimits/#",
        Rule::Safe,
        Kept::No,
        &["limit", "pageSize"],
    ),
];

const MAPPING: &[&str] = &["containerID", "hostID", "size"];

const THROTTLE: &[&str] = &["major", "minor", "rate"];

const MASKED: &[&str] = &[
    "/proc/acpi",
    "/proc/kcore",
    "/proc/keys",
    "/proc/latency_stats",
    "/proc/sched_debug",
    "/proc/scsi",
    "/proc/timer_list",
    "/proc/timer_stats",
    "/sys/devices/virtual/powercap",
    "/sys/firmware",
    "/sys/fs/selinux",
];

const READ_ONLY: &[&str] = &[
    "/proc/asound",
    "/proc/bus",
    "/proc/fs",
    "/proc/irq",
    "/proc/sys",
    "/proc/sysrq-trigger",
];

const SPACES: &[(&str, &str)] = &[
    ("cgroup", "containers.violation.host_cgroup"),
    ("ipc", "containers.violation.host_ipc"),
    ("mount", "containers.violation.namespace"),
    ("network", "containers.violation.host_network"),
    ("pid", "containers.violation.host_pid"),
    ("uts", "containers.violation.host_uts"),
];

const REFUSING_ACTIONS: &[&str] = &[
    "SCMP_ACT_ERRNO",
    "SCMP_ACT_KILL",
    "SCMP_ACT_KILL_PROCESS",
    "SCMP_ACT_KILL_THREAD",
    "SCMP_ACT_TRAP",
];

const NEVER_ALLOWED_CALLS: &[&str] = &[
    "acct",
    "add_key",
    "bpf",
    "clock_settime",
    "delete_module",
    "finit_module",
    "init_module",
    "ioperm",
    "iopl",
    "kexec_file_load",
    "kexec_load",
    "open_by_handle_at",
    "perf_event_open",
    "quotactl",
    "quotactl_fd",
    "request_key",
    "settimeofday",
    "swapoff",
    "swapon",
    "userfaultfd",
];

const SHARED_PROPAGATION: &[&str] = &[
    "rshared",
    "rslave",
    "runbindable",
    "shared",
    "slave",
    "unbindable",
];

const FILESYSTEM_OPTIONS: &[&str] = &[
    "newinstance",
    "private",
    "rprivate",
    "strictatime",
    "tmpcopyup",
];

const FILESYSTEM_VALUES: &[&str] = &["gid=", "mode=", "nr_inodes=", "ptmxmode=", "size=", "uid="];

const INIT: &[&str] = &["/dev/init", "/run/podman-init"];

static TREE: LazyLock<Node> = LazyLock::new(|| tree(&[FIELDS]));

pub(crate) fn unseen(field: &str) -> Reason {
    let field = match field {
        "" => FILE.to_owned(),
        field => format!("{FILE}.{field}"),
    };
    Reason::new(UNSEEN).with("field", field)
}

pub(crate) fn survey(answer: &Answer<'_>, config: &Value, bounds: &Bounds) -> Vec<Reason> {
    let mut reasons = Vec::new();
    walk(&TREE, config, &mut vec![FILE.to_owned()], &mut reasons);
    for reason in &mut reasons {
        if reason.key == UNKNOWN {
            reason.key = UNSEEN;
        }
    }
    let config = Config { answer, config };
    config.owner(&mut reasons);
    config.capabilities(bounds, &mut reasons);
    config.labels(&mut reasons);
    config.annotations(&mut reasons);
    config.devices(&mut reasons);
    config.spaces(&mut reasons);
    config.seccomp(&mut reasons);
    config.paths(&mut reasons);
    config.kernel(&mut reasons);
    config.mounts(&mut reasons);
    reasons
}

pub(crate) fn separates(config: &Value, facts: &Facts) -> bool {
    ["/linux/uidMappings", "/linux/gidMappings"]
        .iter()
        .all(|pointer| {
            let entries = items(config.pointer(pointer).unwrap_or(&Value::Null));
            !entries.is_empty()
                && entries.iter().all(|entry| {
                    let number = |name| entry.get(name).and_then(Value::as_u64);
                    let ends = number("hostID")
                        .zip(number("size").and_then(|size| size.checked_sub(1)))
                        .and_then(|(from, more)| Some((from, from.checked_add(more)?)));
                    ends.is_some_and(|(from, to)| facts.separates(from, to))
                })
        })
}

struct Config<'a> {
    answer: &'a Answer<'a>,
    config: &'a Value,
}

impl<'a> Config<'a> {
    fn at(&self, pointer: &str) -> &'a Value {
        self.config.pointer(pointer).unwrap_or(&Value::Null)
    }

    fn list(&self, pointer: &str, reasons: &mut Vec<Reason>) -> Vec<&'a str> {
        list(self.at(pointer)).unwrap_or_else(|| {
            reasons.push(unseen(&dotted(pointer)));
            Vec::new()
        })
    }

    fn owner(&self, reasons: &mut Vec<Reason>) {
        let id = self.answer.text("/Id").unwrap_or_default();
        let path = self.at("/linux/cgroupsPath").as_str().unwrap_or_default();
        if id.is_empty() || !path.contains(id) {
            reasons.push(unseen("linux.cgroupsPath"));
        }
    }

    fn capabilities(&self, bounds: &Bounds, reasons: &mut Vec<Reason>) {
        let Some(sets) = self.at("/process/capabilities").as_object() else {
            return reasons.push(unseen("process.capabilities"));
        };
        for set in sets.keys() {
            let names = self.list(&format!("/process/capabilities/{set}"), reasons);
            reasons.extend(
                names
                    .into_iter()
                    .map(bare)
                    .filter(|name| !self.answer.may_hold(name, bounds))
                    .map(capability),
            );
        }
    }

    fn labels(&self, reasons: &mut Vec<Reason>) {
        match text(self.at("/process/apparmorProfile")) {
            Some(profile)
                if self.answer.text("/AppArmorProfile") == Some(profile)
                    && (profile.is_empty() || is_apparmor(self.answer.engine, profile)) => {}
            profile => reasons.push(
                Reason::new("containers.violation.apparmor")
                    .with("profile", profile.unwrap_or_default()),
            ),
        }
        let labelled = !crate::inspect::is_empty(self.at("/linux/mountLabel"));
        match text(self.at("/process/selinuxLabel")) {
            Some("") if !labelled => {}
            Some(label) if label.split(':').nth(2) == Some("container_t") => {}
            label => reasons.push(
                Reason::new("containers.violation.security_option")
                    .with("value", format!("label={}", label.unwrap_or_default())),
            ),
        }
    }

    fn annotations(&self, reasons: &mut Vec<Reason>) {
        for (name, value) in self.at("/annotations").as_object().into_iter().flatten() {
            match value.as_str() {
                Some(value) => reasons.extend(annotation(self.answer.engine, name, value)),
                None => reasons.push(unseen(&format!("annotations.{name}"))),
            }
        }
    }

    fn devices(&self, reasons: &mut Vec<Reason>) {
        for device in items(self.at("/linux/devices")) {
            let path = device.get("path").and_then(Value::as_str);
            reasons.push(
                Reason::new("containers.violation.device").with("path", path.unwrap_or_default()),
            );
        }
        let rules = items(self.at("/linux/resources/devices"));
        let refused = |rule: &Value| rule.get("allow").and_then(Value::as_bool) == Some(false);
        let everything = |rule: &Value| {
            refused(rule)
                && rule.get("access").and_then(Value::as_str) == Some("rwm")
                && matches!(
                    rule.get("type").and_then(Value::as_str),
                    None | Some("" | "a")
                )
                && ["major", "minor"].iter().all(|name| {
                    rule.get(name)
                        .is_none_or(|value| value.is_null() || value.as_i64() == Some(-1))
                })
        };
        for rule in rules.iter().filter(|rule| !refused(rule)) {
            reasons.push(
                Reason::new("containers.violation.device_rule").with("value", rule.to_string()),
            );
        }
        if !self.has_users() && !rules.first().is_some_and(everything) {
            reasons.push(Reason::new("containers.violation.device_rule").with("value", ""));
        }
    }

    fn has_users(&self) -> bool {
        items(self.at("/linux/namespaces"))
            .iter()
            .any(|space| space.get("type").and_then(Value::as_str) == Some("user"))
    }

    fn spaces(&self, reasons: &mut Vec<Reason>) {
        let spaces = items(self.at("/linux/namespaces"));
        let kind = |space: &'a Value| space.get("type").and_then(Value::as_str);
        for (name, key) in SPACES {
            if !spaces.iter().any(|space| kind(space) == Some(name)) {
                reasons.push(match *name {
                    "mount" => Reason::new(key).with("space", *name).with("value", "host"),
                    _ => Reason::new(key),
                });
            }
        }
        for space in spaces {
            let name = kind(space).unwrap_or_default();
            if name != "user" && !SPACES.iter().any(|(known, _)| *known == name) {
                reasons.push(unseen(&format!("linux.namespaces.{name}")));
            }
            match text(space.get("path").unwrap_or(&Value::Null)) {
                Some("") => {}
                Some(path) if name == "network" && is_made_by_podman(path) => {}
                path => reasons.push(
                    Reason::new("containers.violation.namespace")
                        .with("space", name)
                        .with("value", path.unwrap_or_default()),
                ),
            }
        }
    }

    fn seccomp(&self, reasons: &mut Vec<Reason>) {
        let refuses =
            |action: Option<&str>| action.is_some_and(|action| REFUSING_ACTIONS.contains(&action));
        let calls = items(self.at("/linux/seccomp/syscalls"));
        if !refuses(self.at("/linux/seccomp/defaultAction").as_str()) || calls.is_empty() {
            return reasons
                .push(Reason::new("containers.violation.seccomp").with("profile", "unconfined"));
        }
        for call in calls {
            if refuses(call.get("action").and_then(Value::as_str)) {
                continue;
            }
            let Some(names) = list(call.get("names").unwrap_or(&Value::Null)) else {
                reasons.push(unseen("linux.seccomp.syscalls"));
                continue;
            };
            reasons.extend(
                names
                    .into_iter()
                    .filter(|name| NEVER_ALLOWED_CALLS.contains(name))
                    .map(|name| {
                        Reason::new("containers.violation.seccomp")
                            .with("profile", "custom")
                            .with("call", name)
                    }),
            );
        }
    }

    fn paths(&self, reasons: &mut Vec<Reason>) {
        let masked = self.list("/linux/maskedPaths", reasons);
        let read_only = self.list("/linux/readonlyPaths", reasons);
        let open = MASKED.iter().filter(|path| !masked.contains(path)).chain(
            READ_ONLY
                .iter()
                .filter(|path| !read_only.contains(path) && !masked.contains(path)),
        );
        reasons.extend(open.map(|path| unmasked(path)));
    }

    fn kernel(&self, reasons: &mut Vec<Reason>) {
        for (name, value) in self.at("/linux/sysctl").as_object().into_iter().flatten() {
            if value.as_str().is_none() {
                reasons.push(unseen(&format!("linux.sysctl.{name}")));
            }
            reasons.extend(sysctl(name));
        }
        match text(self.at("/linux/rootfsPropagation")) {
            Some("" | "private" | "rprivate") => {}
            value => reasons.push(propagation("/", value.unwrap_or_default())),
        }
    }

    fn mounts(&self, reasons: &mut Vec<Reason>) {
        let folders = self.engine_folders();
        for (index, mount) in items(self.at("/mounts")).iter().enumerate() {
            let field = |name: &str| text(mount.get(name).unwrap_or(&Value::Null));
            let options = list(mount.get("options").unwrap_or(&Value::Null));
            let (Some(kind), Some(target), Some(source), Some(options)) = (
                field("type"),
                field("destination"),
                field("source"),
                options,
            ) else {
                reasons.push(unseen(&format!("mounts.{index}")));
                continue;
            };
            let read_only = options.contains(&"ro") && !options.contains(&"rw");
            match (kind, target) {
                ("proc", "/proc") | ("devpts", "/dev/pts") | ("mqueue", "/dev/mqueue") => {}
                ("tmpfs", _) => {}
                ("sysfs", "/sys") | ("cgroup" | "cgroup2", "/sys/fs/cgroup") => {
                    if !read_only {
                        reasons.push(unmasked(target));
                    }
                }
                ("bind", _) => {
                    let known = self.answer.lists_mount(source, target)
                        || (INIT.contains(&target) && read_only)
                        || HostPath::parse(source).is_some_and(|source| {
                            folders.iter().any(|folder| source.is_within(folder))
                        });
                    if !known {
                        reasons.push(unlisted_mount(source));
                    }
                }
                _ => reasons.push(
                    Reason::new("containers.violation.mount_type")
                        .with("value", kind)
                        .with("target", target),
                ),
            }
            for option in options {
                if SHARED_PROPAGATION.contains(&option) {
                    reasons.push(propagation(target, option));
                } else if !is_mount_option(option)
                    && !FILESYSTEM_OPTIONS.contains(&option)
                    && !FILESYSTEM_VALUES
                        .iter()
                        .any(|name| option.starts_with(name))
                {
                    reasons.push(
                        Reason::new("containers.violation.mount_option")
                            .with("target", target)
                            .with("value", option),
                    );
                }
            }
            for map in ["uidMappings", "gidMappings"] {
                let wanted = mount.get(map).unwrap_or(&Value::Null);
                if !crate::inspect::is_empty(wanted) && wanted != self.at(&format!("/linux/{map}"))
                {
                    reasons.push(unseen(&format!("mounts.{index}.{map}")));
                }
            }
        }
    }

    fn engine_folders(&self) -> Vec<HostPath> {
        let id = self.answer.text("/Id").unwrap_or_default();
        let folder = |pointer: &str| self.answer.text(pointer).and_then(HostPath::parse);
        [
            folder("/StaticDir"),
            folder("/PidFile").and_then(HostPath::parent),
            folder("/ConmonPidFile").and_then(HostPath::parent),
        ]
        .into_iter()
        .flatten()
        .filter(|folder| {
            !id.is_empty() && folder.ends_with(&["overlay-containers", id, "userdata"])
        })
        .collect()
    }
}

fn dotted(pointer: &str) -> String {
    pointer.trim_start_matches('/').replace('/', ".")
}

fn unmasked(path: &str) -> Reason {
    Reason::new("containers.violation.unmasked").with("path", path)
}

fn propagation(target: &str, value: &str) -> Reason {
    Reason::new("containers.violation.propagation")
        .with("target", target)
        .with("value", value)
}

fn is_made_by_podman(path: &str) -> bool {
    path.strip_prefix("/run/netns/netns-")
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}
