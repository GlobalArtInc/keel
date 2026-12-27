use std::collections::BTreeMap;

use keel_containers_rules::body::SLICE;
use keel_containers_rules::images::label_is_open;
use keel_containers_rules::inspect::Engine;
use keel_containers_rules::names::{Name, NetworkId};
use keel_containers_rules::policy::{ContainerIds, Policy};
use keel_containers_rules::ports::Published;
use keel_containers_rules::spec::Spec;
use serde::Serialize;
use serde_json::{Map, Value, json};

const NANO_CPUS_PER_MILLI: u64 = 1_000_000;
const NETWORK_MODE: &str = "/HostConfig/NetworkMode";

pub(crate) struct Asked<'a> {
    pub(crate) engine: Engine,
    pub(crate) spec: &'a Spec,
    pub(crate) policy: &'a Policy,
    pub(crate) body: &'a Value,
    pub(crate) image_user: &'a str,
    pub(crate) image_labels: &'a BTreeMap<String, String>,
    pub(crate) ids: Option<ContainerIds>,
    pub(crate) ports: &'a [Published],
    pub(crate) networks: &'a BTreeMap<Name, NetworkId>,
    pub(crate) files: &'a [(String, String)],
}

type Described = BTreeMap<String, Value>;

impl Asked<'_> {
    pub(crate) fn described(&self) -> Described {
        let mut described = Described::new();
        let mut put = |pointer: &str, value: Value| {
            described.insert(pointer.to_owned(), value);
        };
        let spec = self.spec;
        put("/Config/Env", self.variables());
        put("/Config/Labels", self.labels());
        put("/HostConfig/ReadonlyRootfs", json!(spec.read_only));
        put("/HostConfig/Init", json!(spec.init));
        put("/HostConfig/SecurityOpt", json!(["no-new-privileges"]));
        put("/HostConfig/CgroupParent", json!(SLICE));
        put("/HostConfig/PortBindings", self.ports());
        put("/Mounts", self.mounts());
        put("/NetworkSettings/Networks", self.networks());
        let capabilities = spec.granted_capabilities(self.image_user);
        match self.engine {
            Engine::Docker => {
                put("/HostConfig/CapAdd", json!(capabilities));
                put("/HostConfig/CapDrop", json!(["ALL"]));
                put("/HostConfig/PidsLimit", self.asked("/HostConfig/PidsLimit"));
                put(NETWORK_MODE, self.asked(NETWORK_MODE));
            }
            Engine::PodmanLibpod => {
                put("/BoundingCaps", json!(capabilities));
                put(
                    "/HostConfig/PidsLimit",
                    self.asked("/resource_limits/pids/limit"),
                );
                put(NETWORK_MODE, self.asked("/netns/nsmode"));
                if let Some(ids) = self.ids {
                    let map = json!([format!("0:{}:{}", ids.first(), ids.count())]);
                    put("/HostConfig/IDMappings/UidMap", map.clone());
                    put("/HostConfig/IDMappings/GidMap", map);
                }
            }
        }
        for (pointer, value) in [
            ("/Config/Entrypoint", list(&spec.entrypoint)),
            ("/Config/Cmd", list(&spec.command)),
            ("/Config/User", some(&spec.user)),
            ("/Config/WorkingDir", some(&spec.working_dir)),
            ("/Config/Hostname", some(&spec.hostname)),
            ("/Config/StopTimeout", some(&spec.stop_grace_period)),
            ("/Config/Healthcheck", self.health()),
            ("/HostConfig/Memory", some(&spec.memory)),
            ("/HostConfig/ShmSize", some(&spec.shm_size)),
            (
                "/HostConfig/NanoCpus",
                some(
                    &spec
                        .cpu_millis
                        .map(|millis| u64::from(millis) * NANO_CPUS_PER_MILLI),
                ),
            ),
        ] {
            if let Some(value) = value {
                put(pointer, value);
            }
        }
        described
    }

    fn asked(&self, pointer: &str) -> Value {
        self.body.pointer(pointer).cloned().unwrap_or_default()
    }

    fn variables(&self) -> Value {
        let variables = self.spec.variables.iter();
        variables
            .map(|variable| match variable.secret {
                true => variable.name.to_string(),
                false => format!("{}={}", variable.name, variable.value.as_str()),
            })
            .collect()
    }

    fn labels(&self) -> Value {
        let mut labels: Map<String, Value> = self
            .image_labels
            .iter()
            .map(|(name, value)| {
                let kept = label_is_open(name, self.policy);
                (name.clone(), json!(if kept { value.as_str() } else { "" }))
            })
            .collect();
        for label in &self.spec.labels {
            labels.insert(label.name.to_string(), json!(label.value));
        }
        Value::Object(labels)
    }

    fn health(&self) -> Option<Value> {
        let health = self.spec.health.as_ref().filter(|health| !health.is_off());
        health.map(|_| {
            self.asked(match self.engine {
                Engine::Docker => "/Healthcheck",
                Engine::PodmanLibpod => "/healthconfig",
            })
        })
    }

    fn ports(&self) -> Value {
        let mut bindings: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for port in self.ports {
            let name = format!("{}/{}", port.container_port, port.protocol.as_str());
            bindings.entry(name).or_default().push(json!({
                "HostIp": port.address,
                "HostPort": port.server_port.to_string(),
            }));
        }
        json!(bindings)
    }

    fn mounts(&self) -> Value {
        let spec = self.spec;
        let volumes = spec.volumes.iter().map(|volume| {
            json!({
                "Type": "volume",
                "Name": volume.name,
                "Destination": volume.target,
                "RW": !volume.read_only,
            })
        });
        let folders = spec.folders.iter().map(|folder| {
            json!({
                "Type": "bind",
                "Source": self.policy.folder(&folder.source),
                "Destination": folder.target,
                "RW": !folder.read_only,
            })
        });
        let files = self.files.iter().map(|(source, target)| {
            json!({ "Type": "bind", "Source": source, "Destination": target, "RW": false })
        });
        let is_listed = self.engine == Engine::Docker;
        let tmpfs = spec
            .tmpfs
            .iter()
            .filter(|_| is_listed)
            .map(|tmpfs| json!({ "Type": "tmpfs", "Destination": tmpfs.target, "RW": true }));
        volumes.chain(folders).chain(files).chain(tmpfs).collect()
    }

    fn networks(&self) -> Value {
        let joined = self.spec.networks.iter().filter_map(|network| {
            let id = self.networks.get(&network.name)?;
            Some((id.to_string(), json!({ "Aliases": network.aliases })))
        });
        Value::Object(joined.collect())
    }
}

fn some<T: Serialize>(value: &Option<T>) -> Option<Value> {
    value.as_ref().map(|value| json!(value))
}

fn list<T: Serialize>(words: &[T]) -> Option<Value> {
    (!words.is_empty()).then(|| json!(words))
}
