mod fixtures;
mod gate;
mod own;
mod settings;
mod taint;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use keel_containers_rules::inspect::Engine;
use keel_containers_rules::kind::{Bounds, Facts, IdRange, Network, Volume};
use keel_containers_rules::taint::HostPath;
use serde_json::Value;

const SEPARATE: IdRange = IdRange {
    from: 700_000_000,
    to: 968_435_455,
};

fn path(text: &str) -> HostPath {
    HostPath::parse(text).expect("an absolute path")
}

fn read(name: &str) -> Value {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    let text = std::fs::read_to_string(&file).expect("a fixture");
    serde_json::from_str(&text).expect("a fixture holds JSON")
}

fn bounds() -> Bounds {
    Bounds {
        stacks: path("/srv/containers"),
        folders: vec![path("/opt/app/data")],
        trusted_networks: BTreeSet::new(),
        capabilities: BTreeSet::new(),
        accept_shared_ids: false,
    }
}

fn network(name: &str) -> Network {
    Network {
        id: format!("{name}-id"),
        name: name.to_owned(),
        driver: match name {
            "host" => "host",
            "none" => "null",
            _ => "bridge",
        }
        .to_owned(),
    }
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
                        has_options: false,
                        device: None,
                        mountpoint: source,
                    },
                );
            }
            None => {
                real_paths.insert(source.clone(), source);
            }
        }
    }
    let mut names: BTreeSet<&str> = ["bridge", "host", "none", "podman"].into();
    if let Some(networks) = inspect["NetworkSettings"]["Networks"].as_object() {
        names.extend(networks.keys().map(String::as_str));
    }
    Facts {
        bounds: bounds(),
        volumes,
        networks: names.into_iter().map(network).collect(),
        real_paths,
        remapped: None,
        separate_ids: vec![SEPARATE],
    }
}

fn docker() -> (Engine, Value) {
    (Engine::Docker, read("docker/foreign-plain.json"))
}

fn podman() -> (Engine, Value) {
    (
        Engine::PodmanLibpod,
        read("podman-libpod/foreign-plain.json"),
    )
}
