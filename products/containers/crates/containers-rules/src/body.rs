use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::images;
use crate::names::{
    AdoptedName, ContainerPath, Digest, FileName, FormatError, Name, NetworkId, OperationId, Text,
};
use crate::policy::{ContainerIds, Policy};
use crate::ports::Published;
use crate::refusal::Refusal;
use crate::spec::{Health, Network, Spec};

pub const SLICE: &str = "keel-containers.slice";
pub const FILES: &str = "/var/lib/keel-containers/files";

const DOCKER_LOG_SIZE: &str = "10m";
const DOCKER_LOG_FILES: &str = "3";
const PODMAN_LOG_BYTES: u64 = 30 << 20;
const NANO: u64 = 1_000_000_000;
const NANO_CPUS_PER_MILLI: u64 = 1_000_000;
const CPU_PERIOD: u64 = 100_000;
const CPU_QUOTA_PER_MILLI: u64 = CPU_PERIOD / 1000;
const HEALTH_INTERVAL: u32 = 30;
const HEALTH_TIMEOUT: u32 = 30;
const HEALTH_RETRIES: u32 = 3;
const OWNER_LIMIT: usize = 64;
const PROCESSES: u32 = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the container has no range of user numbers")]
pub struct NoIds;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredFile {
    name: FileName,
    path: String,
}

impl StoredFile {
    pub fn new(name: FileName, owner: &str, content: &Digest) -> Result<Self, FormatError> {
        let owner = owner_of(owner)?;
        Ok(Self {
            name,
            path: format!("{FILES}/{owner}/{}", content.hex()),
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }
}

fn owner_of(owner: &str) -> Result<&str, FormatError> {
    let holds = (1..=OWNER_LIMIT).contains(&owner.len())
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    if holds {
        Ok(owner)
    } else {
        Err(FormatError("an id of a container or a stack"))
    }
}

#[derive(Clone, Debug)]
pub struct Assigned {
    pub operation: OperationId,
    pub ids: Option<ContainerIds>,
    pub image: Digest,
    pub image_user: String,
    pub image_labels: Vec<String>,
    pub files: Vec<StoredFile>,
    pub networks: BTreeMap<Name, NetworkId>,
}

#[derive(Clone, Debug)]
pub struct Prepared {
    spec: Spec,
    engine_name: String,
    ids: Option<ContainerIds>,
    image: String,
    labels: BTreeMap<String, String>,
    capabilities: Vec<&'static str>,
    ports: Vec<Published>,
    mounts: Vec<Mount>,
    networks: Vec<JoinedNetwork>,
}

#[derive(Clone, Debug)]
struct JoinedNetwork {
    id: NetworkId,
    aliases: Vec<Name>,
}

#[derive(Clone, Debug)]
struct Mount {
    source: Source,
    target: ContainerPath,
    read_only: bool,
}

#[derive(Clone, Debug)]
enum Source {
    Volume(AdoptedName),
    Folder(String),
    File(String),
}

impl Prepared {
    pub fn new(spec: Spec, policy: &Policy, assigned: Assigned) -> Result<Self, Vec<Refusal>> {
        let mut refusals = spec.check_before_resolving(policy);
        let asked = spec.image.digest.clone().or(spec.image.reference.digest());
        if asked.is_some_and(|asked| asked != assigned.image) {
            refusals.push(Refusal::new(
                "containers.refusal.image_digest",
                "image.digest",
            ));
        }
        let mounts = mounts(&spec, policy, &assigned.files, &mut refusals);
        let networks = networks(&spec.networks, &assigned.networks, &mut refusals);
        if !refusals.is_empty() {
            return Err(refusals);
        }
        let mut labels: BTreeMap<String, String> = images::emptied(&assigned.image_labels, policy)
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        labels.extend(
            spec.labels
                .iter()
                .map(|label| (label.name.to_string(), label.value.as_str().to_owned())),
        );
        Ok(Self {
            engine_name: engine_name(&spec.name, &assigned.operation),
            ids: assigned.ids,
            image: spec.image.reference.pinned(&assigned.image),
            labels,
            capabilities: spec
                .granted_capabilities(&assigned.image_user)
                .into_iter()
                .collect(),
            ports: spec
                .ports
                .iter()
                .map(|port| port.published(policy))
                .collect(),
            mounts,
            networks,
            spec,
        })
    }

    pub fn spec(&self) -> &Spec {
        &self.spec
    }

    pub fn engine_name(&self) -> &str {
        &self.engine_name
    }

    pub fn ports(&self) -> &[Published] {
        &self.ports
    }
}

pub fn engine_name(name: &Name, operation: &OperationId) -> String {
    format!("{name}-{}", operation.as_str().to_ascii_lowercase())
}

pub fn docker(prepared: &Prepared) -> Value {
    let spec = &prepared.spec;
    let mut host = Map::new();
    put(&mut host, "Privileged", false);
    put(&mut host, "CapDrop", ["ALL"]);
    put(&mut host, "CapAdd", &prepared.capabilities);
    put(&mut host, "SecurityOpt", ["no-new-privileges"]);
    put(&mut host, "ReadonlyRootfs", spec.read_only);
    put(&mut host, "PidMode", "");
    put(&mut host, "UTSMode", "");
    put(&mut host, "UsernsMode", "");
    put(&mut host, "IpcMode", "private");
    put(&mut host, "CgroupnsMode", "private");
    put(&mut host, "CgroupParent", SLICE);
    put(&mut host, "RestartPolicy", json!({ "Name": "no" }));
    put(&mut host, "AutoRemove", false);
    put(&mut host, "PublishAllPorts", false);
    put(&mut host, "Init", spec.init);
    put(
        &mut host,
        "LogConfig",
        json!({
            "Type": "json-file",
            "Config": { "max-size": DOCKER_LOG_SIZE, "max-file": DOCKER_LOG_FILES },
        }),
    );
    put_some(&mut host, "Memory", spec.memory);
    put_some(
        &mut host,
        "NanoCpus",
        spec.cpu_millis
            .map(|millis| u64::from(millis) * NANO_CPUS_PER_MILLI),
    );
    put(&mut host, "PidsLimit", spec.processes.unwrap_or(PROCESSES));
    put_some(&mut host, "ShmSize", spec.shm_size);
    put(
        &mut host,
        "Ulimits",
        spec.ulimits
            .iter()
            .map(|one| json!({ "Name": one.name, "Soft": one.soft, "Hard": one.hard }))
            .collect::<Vec<_>>(),
    );
    put(&mut host, "Mounts", docker_mounts(prepared));
    put(&mut host, "PortBindings", docker_bindings(&prepared.ports));
    put(
        &mut host,
        "NetworkMode",
        prepared
            .networks
            .first()
            .map_or("none", |network| network.id.as_str()),
    );

    let mut body = Map::new();
    put(&mut body, "Image", &prepared.image);
    put_some(&mut body, "Hostname", spec.hostname.as_ref());
    put_some(&mut body, "User", spec.user.as_ref());
    put_some(&mut body, "WorkingDir", spec.working_dir.as_ref());
    put_list(&mut body, "Entrypoint", &spec.entrypoint);
    put_list(&mut body, "Cmd", &spec.command);
    put(
        &mut body,
        "Env",
        spec.variables
            .iter()
            .map(|variable| format!("{}={}", variable.name, variable.value.as_str()))
            .collect::<Vec<_>>(),
    );
    put(&mut body, "Labels", &prepared.labels);
    put(&mut body, "Tty", false);
    put(&mut body, "OpenStdin", false);
    put_some(&mut body, "StopTimeout", spec.stop_grace_period);
    put_some(&mut body, "Healthcheck", spec.health.as_ref().map(health));
    put(
        &mut body,
        "ExposedPorts",
        prepared
            .ports
            .iter()
            .map(|port| (container_port(port), json!({})))
            .collect::<BTreeMap<_, _>>(),
    );
    put(&mut body, "HostConfig", host);
    let endpoints: BTreeMap<_, _> = prepared
        .networks
        .iter()
        .map(|network| (&network.id, json!({ "Aliases": network.aliases })))
        .collect();
    put(
        &mut body,
        "NetworkingConfig",
        json!({ "EndpointsConfig": endpoints }),
    );
    Value::Object(body)
}

pub fn podman(prepared: &Prepared) -> Result<Value, NoIds> {
    let spec = &prepared.spec;
    let ids = prepared.ids.ok_or(NoIds)?;
    let private = json!({ "nsmode": "private" });
    let map = json!([{ "container_id": 0, "host_id": ids.first(), "size": ids.count() }]);

    let mut body = Map::new();
    put(&mut body, "name", &prepared.engine_name);
    put(&mut body, "image", &prepared.image);
    put_list(&mut body, "entrypoint", &spec.entrypoint);
    put_list(&mut body, "command", &spec.command);
    put(
        &mut body,
        "env",
        spec.variables
            .iter()
            .map(|variable| (&variable.name, &variable.value))
            .collect::<BTreeMap<_, _>>(),
    );
    put(&mut body, "env_host", false);
    put(&mut body, "httpproxy", false);
    put(&mut body, "labels", &prepared.labels);
    put(&mut body, "terminal", false);
    put(&mut body, "stdin", false);
    put(&mut body, "systemd", "false");
    put(&mut body, "remove", false);
    put(&mut body, "restart_policy", "no");
    put(&mut body, "init", spec.init);
    put_some(&mut body, "hostname", spec.hostname.as_ref());
    put_some(&mut body, "user", spec.user.as_ref());
    put_some(&mut body, "work_dir", spec.working_dir.as_ref());
    put_some(&mut body, "stop_timeout", spec.stop_grace_period);
    put_some(&mut body, "healthconfig", spec.health.as_ref().map(health));
    put(&mut body, "privileged", false);
    put(&mut body, "cap_drop", ["ALL"]);
    put(&mut body, "cap_add", &prepared.capabilities);
    put(&mut body, "no_new_privileges", true);
    put(&mut body, "read_only_filesystem", spec.read_only);
    put(&mut body, "read_write_tmpfs", false);
    put(&mut body, "userns", &private);
    put(
        &mut body,
        "idmappings",
        json!({
            "HostUIDMapping": false,
            "HostGIDMapping": false,
            "UIDMap": map,
            "GIDMap": map,
            "AutoUserNs": false,
        }),
    );
    put(&mut body, "pidns", &private);
    put(&mut body, "ipcns", &private);
    put(&mut body, "utsns", &private);
    put(&mut body, "cgroupns", &private);
    put(&mut body, "cgroup_parent", SLICE);
    put(
        &mut body,
        "log_configuration",
        json!({ "driver": "k8s-file", "size": PODMAN_LOG_BYTES }),
    );
    put(&mut body, "resource_limits", podman_limits(spec));
    put_some(&mut body, "shm_size", spec.shm_size);
    put(
        &mut body,
        "r_limits",
        spec.ulimits
            .iter()
            .map(|one| json!({ "type": one.name, "soft": one.soft, "hard": one.hard }))
            .collect::<Vec<_>>(),
    );
    put(&mut body, "image_volume_mode", "anonymous");
    let (volumes, mounts) = podman_mounts(prepared);
    put(&mut body, "volumes", volumes);
    put(&mut body, "mounts", mounts);
    put(&mut body, "publish_image_ports", false);
    put(
        &mut body,
        "portmappings",
        prepared
            .ports
            .iter()
            .map(|port| {
                json!({
                    "host_ip": port.address,
                    "host_port": port.server_port,
                    "container_port": port.container_port,
                    "protocol": port.protocol,
                    "range": 1,
                })
            })
            .collect::<Vec<_>>(),
    );
    let mode = if prepared.networks.is_empty() {
        "none"
    } else {
        "bridge"
    };
    put(&mut body, "netns", json!({ "nsmode": mode }));
    put(
        &mut body,
        "Networks",
        prepared
            .networks
            .iter()
            .map(|network| {
                let options = json!({ "aliases": network.aliases, "interface_name": "" });
                (&network.id, options)
            })
            .collect::<BTreeMap<_, _>>(),
    );
    Ok(Value::Object(body))
}

fn put(map: &mut Map<String, Value>, field: &str, value: impl Serialize) {
    map.insert(field.to_owned(), json!(value));
}

fn put_some(map: &mut Map<String, Value>, field: &str, value: Option<impl Serialize>) {
    if let Some(value) = value {
        put(map, field, value);
    }
}

fn put_list(map: &mut Map<String, Value>, field: &str, words: &[Text]) {
    if !words.is_empty() {
        put(map, field, words);
    }
}

fn mounts(
    spec: &Spec,
    policy: &Policy,
    files: &[StoredFile],
    refusals: &mut Vec<Refusal>,
) -> Vec<Mount> {
    let mut mounts = Vec::new();
    for volume in &spec.volumes {
        mounts.push(Mount {
            source: Source::Volume(volume.name.clone()),
            target: volume.target.clone(),
            read_only: volume.read_only,
        });
    }
    for folder in &spec.folders {
        if let Some(path) = policy.folder(&folder.source) {
            mounts.push(Mount {
                source: Source::Folder(path),
                target: folder.target.clone(),
                read_only: folder.read_only,
            });
        }
    }
    for (list, wanted) in [("files", &spec.files), ("secrets", &spec.secrets)] {
        for (place, file) in wanted.iter().enumerate() {
            match files.iter().find(|stored| stored.name == file.name) {
                Some(stored) => mounts.push(Mount {
                    source: Source::File(stored.path.clone()),
                    target: file.target.clone(),
                    read_only: true,
                }),
                None => refusals.push(
                    Refusal::new(
                        "containers.refusal.file_missing",
                        format!("{list}[{place}].name"),
                    )
                    .with("file", &file.name),
                ),
            }
        }
    }
    mounts
}

fn networks(
    wanted: &[Network],
    known: &BTreeMap<Name, NetworkId>,
    refusals: &mut Vec<Refusal>,
) -> Vec<JoinedNetwork> {
    let mut joined = Vec::new();
    for (place, network) in wanted.iter().enumerate() {
        match known.get(&network.name) {
            Some(id) => joined.push(JoinedNetwork {
                id: id.clone(),
                aliases: network.aliases.clone(),
            }),
            None => refusals.push(
                Refusal::new(
                    "containers.refusal.network_missing",
                    format!("networks[{place}].name"),
                )
                .with("network", &network.name),
            ),
        }
    }
    joined
}

fn docker_mounts(prepared: &Prepared) -> Vec<Value> {
    let mounts = prepared.mounts.iter().map(|mount| {
        let (kind, source, options) = match &mount.source {
            Source::Volume(name) => (
                "volume",
                name.as_str(),
                (
                    "VolumeOptions",
                    json!({ "DriverConfig": { "Name": "local" } }),
                ),
            ),
            Source::Folder(path) | Source::File(path) => (
                "bind",
                path.as_str(),
                (
                    "BindOptions",
                    json!({
                        "Propagation": "rprivate",
                        "NonRecursive": true,
                        "CreateMountpoint": false,
                    }),
                ),
            ),
        };
        json!({
            "Type": kind,
            "Source": source,
            "Target": mount.target,
            "ReadOnly": mount.read_only,
            options.0: options.1,
        })
    });
    let tmpfs = prepared.spec.tmpfs.iter().map(|tmpfs| {
        let mut mount = Map::new();
        put(&mut mount, "Type", "tmpfs");
        put(&mut mount, "Target", &tmpfs.target);
        put_some(
            &mut mount,
            "TmpfsOptions",
            tmpfs.size.map(|size| json!({ "SizeBytes": size })),
        );
        Value::Object(mount)
    });
    mounts.chain(tmpfs).collect()
}

fn docker_bindings(ports: &[Published]) -> BTreeMap<String, Vec<Value>> {
    let mut bindings: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for port in ports {
        bindings
            .entry(container_port(port))
            .or_default()
            .push(json!({
                "HostIp": port.address,
                "HostPort": port.server_port.to_string(),
            }));
    }
    bindings
}

fn container_port(port: &Published) -> String {
    format!("{}/{}", port.container_port, port.protocol.as_str())
}

fn podman_mounts(prepared: &Prepared) -> (Vec<Value>, Vec<Value>) {
    let mut volumes = Vec::new();
    let mut mounts = Vec::new();
    for mount in &prepared.mounts {
        let access = if mount.read_only { "ro" } else { "rw" };
        let mut options = vec![access, "bind", "rprivate", "nosuid", "nodev"];
        match &mount.source {
            Source::Volume(name) => {
                options.push("idmap");
                volumes.push(json!({ "Name": name, "Dest": mount.target, "Options": options }));
            }
            Source::Folder(path) => {
                options.push("idmap");
                mounts.push(bind(path, &mount.target, &options));
            }
            Source::File(path) => mounts.push(bind(path, &mount.target, &options)),
        }
    }
    for tmpfs in &prepared.spec.tmpfs {
        let mut options = ["rw", "rprivate", "nosuid", "nodev", "noexec"]
            .map(str::to_owned)
            .to_vec();
        options.extend(tmpfs.size.map(|size| format!("size={size}")));
        mounts.push(json!({
            "type": "tmpfs",
            "source": "tmpfs",
            "destination": tmpfs.target,
            "options": options,
        }));
    }
    (volumes, mounts)
}

fn bind(source: &str, target: &ContainerPath, options: &[&str]) -> Value {
    json!({ "type": "bind", "source": source, "destination": target, "options": options })
}

fn podman_limits(spec: &Spec) -> Value {
    let mut limits = Map::new();
    put_some(
        &mut limits,
        "memory",
        spec.memory.map(|limit| json!({ "limit": limit })),
    );
    put_some(
        &mut limits,
        "cpu",
        spec.cpu_millis.map(|millis| {
            json!({ "quota": u64::from(millis) * CPU_QUOTA_PER_MILLI, "period": CPU_PERIOD })
        }),
    );
    put(
        &mut limits,
        "pids",
        json!({ "limit": spec.processes.unwrap_or(PROCESSES) }),
    );
    Value::Object(limits)
}

fn health(health: &Health) -> Value {
    if health.is_off() {
        return json!({ "Test": ["NONE"] });
    }
    let nanos = |seconds: u32| u64::from(seconds) * NANO;
    let mut check = Map::new();
    put(&mut check, "Test", &health.test);
    put(
        &mut check,
        "Interval",
        nanos(health.interval.unwrap_or(HEALTH_INTERVAL)),
    );
    put(
        &mut check,
        "Timeout",
        nanos(health.timeout.unwrap_or(HEALTH_TIMEOUT)),
    );
    put(
        &mut check,
        "Retries",
        health.retries.unwrap_or(HEALTH_RETRIES),
    );
    put_some(&mut check, "StartPeriod", health.start_period.map(nanos));
    put_some(
        &mut check,
        "StartInterval",
        health.start_interval.map(nanos),
    );
    Value::Object(check)
}
