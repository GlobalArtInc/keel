mod fixtures;
mod gate;
mod oci;
mod own;
mod settings;
mod taint;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use keel_containers_rules::inspect::Engine;
use keel_containers_rules::kind::{Bounds, Facts, IdRange, Network, Verdict, Volume, classify};
use keel_containers_rules::taint::HostPath;
use serde_json::Value;

const SEPARATE: IdRange = IdRange {
    from: 700_000_000,
    to: 968_435_455,
};

const LINKS: &[(&str, Option<&str>)] = &[
    ("/srv/containers/linked/data", Some("/etc")),
    ("/srv/containers/lost/data", None),
    ("/var/run/docker.sock", Some("/run/docker.sock")),
];

const NETWORKS: &[(&str, &str, &str)] = &[
    (
        "docker",
        "1b7a4c0de9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e1f00f1e2d3c4b5a6978",
        "bridge",
    ),
    (
        "docker",
        "2c8b5d1efa09b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a11a2f3e4d5c6b7a89",
        "shop_default",
    ),
    (
        "docker-29",
        "660cb2ce65c07890f3c5cba97b06547fb5e7d3c57ab0d27ff9aff52dae436d39",
        "bridge",
    ),
    (
        "docker-29",
        "6eeb750ec645d196d3a863f1526cd4511c942963146151680c2465b0eb62a9ba",
        "host",
    ),
    (
        "podman-5.4",
        "2f259bab93aaaaa2542ba43ef33eb990d0999ee1b9924b557b7be53c0b7a1bb9",
        "podman",
    ),
    (
        "podman-compat",
        "704a5658672a1bf8046bd39b86dd1153c114a1569bd43c7d39ac0542a4a397af",
        "keel-test-net",
    ),
    (
        "podman-libpod",
        "2f259bab93aaaaa2542ba43ef33eb990d0999ee1b9924b557b7be53c0b7a1bb9",
        "podman",
    ),
    (
        "podman-libpod",
        "e8c784b0c7d82201bbf2ea148c10cc681b212654d3765c423c1ec28430c849c3",
        "keel-test-net",
    ),
];

fn path(text: &str) -> HostPath {
    HostPath::parse(text).expect("an absolute path")
}

struct Snapshot {
    engine: Engine,
    inspect: Value,
    facts: Facts,
}

impl Snapshot {
    fn classify(&self) -> Verdict {
        classify(self.engine, &self.inspect, None, &self.facts)
    }

    fn change(&mut self, pointer: &str, value: Value) {
        set(&mut self.inspect, pointer, value);
        let known = facts(&self.inspect);
        self.facts.real_paths = known.real_paths;
        self.facts.volumes = known.volumes;
    }
}

fn read(name: &str) -> Value {
    try_read(name).unwrap_or_else(|| panic!("no fixture {name}"))
}

fn try_read(name: &str) -> Option<Value> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.json"));
    let text = std::fs::read_to_string(&file).ok()?;
    Some(serde_json::from_str(&text).expect("a fixture holds JSON"))
}

fn snapshot(name: &str) -> Snapshot {
    let inspect = read(name);
    let mut facts = facts(&inspect);
    facts.oci = try_read(&format!("{name}.config"));
    let folder = name.split('/').next().expect("a folder");
    let known = NETWORKS.iter().filter(|(of, _, _)| *of == folder);
    facts.networks = known.map(|(_, id, name)| numbered(id, name)).collect();
    Snapshot {
        engine: match folder {
            "podman-5.4" | "podman-libpod" => Engine::PodmanLibpod,
            _ => Engine::Docker,
        },
        inspect,
        facts,
    }
}

fn bounds() -> Bounds {
    Bounds {
        stacks: path("/srv/containers"),
        folders: vec![path("/opt/app/data")],
        trusted_networks: BTreeSet::new(),
        capabilities: BTreeSet::new(),
        accept_shared_ids: false,
        storage: vec![path("/var/lib/docker"), path("/var/lib/containers/storage")],
    }
}

fn numbered(id: &str, name: &str) -> Network {
    Network {
        id: id.to_owned(),
        name: name.to_owned(),
        driver: match name {
            "host" => "host",
            "none" => "null",
            _ => "bridge",
        }
        .to_owned(),
        interface: String::new(),
        options: BTreeMap::new(),
        internal: false,
    }
}

fn network(name: &str) -> Network {
    numbered(&format!("{name}-id"), name)
}

fn facts(inspect: &Value) -> Facts {
    let mut volumes = BTreeMap::new();
    let mut real_paths = BTreeMap::new();
    for mount in inspect["Mounts"].as_array().into_iter().flatten() {
        let source = mount["Source"].as_str().unwrap_or_default().to_owned();
        match mount["Name"].as_str() {
            Some(name) => {
                volumes.insert(
                    name.to_owned(),
                    Volume {
                        driver: "local".to_owned(),
                        has_options: name == "stand_vopts",
                        device: (name == "stand_vopts").then(|| "/etc".to_owned()),
                        mountpoint: source,
                    },
                );
            }
            None => {
                let link = LINKS.iter().find(|(path, _)| *path == source);
                let real = link.map_or(Some(source.as_str()), |(_, real)| *real);
                if let Some(real) = real.map(str::to_owned) {
                    real_paths.insert(source, real);
                }
            }
        }
    }
    Facts {
        bounds: bounds(),
        volumes,
        networks: ["bridge", "host", "none", "n"].map(network).into(),
        real_paths,
        remapped: None,
        separate_ids: vec![SEPARATE],
        version: "1.0".to_owned(),
        oci: None,
    }
}

fn docker() -> Snapshot {
    snapshot("docker/foreign-plain")
}

fn podman() -> Snapshot {
    snapshot("podman-libpod/foreign-plain")
}

fn set(root: &mut Value, pointer: &str, value: Value) {
    let (parent, name) = pointer.rsplit_once('/').expect("a pointer");
    match root.pointer_mut(parent) {
        Some(Value::Object(parent)) => {
            parent.insert(name.replace("~1", "/"), value);
        }
        Some(Value::Array(parent)) => parent[name.parse::<usize>().expect("an index")] = value,
        _ => panic!("{parent} holds nothing"),
    }
}

fn remove(root: &mut Value, pointer: &str) {
    let (parent, name) = pointer.rsplit_once('/').expect("a pointer");
    root.pointer_mut(parent)
        .and_then(Value::as_object_mut)
        .unwrap_or_else(|| panic!("{parent} is an object"))
        .remove(name);
}

fn violations(verdict: &Verdict) -> Vec<&str> {
    let short = |key: &'static str| key.trim_start_matches("containers.violation.");
    verdict
        .reasons
        .iter()
        .map(|reason| short(reason.key))
        .collect()
}
