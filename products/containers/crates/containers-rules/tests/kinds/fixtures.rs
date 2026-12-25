use std::collections::BTreeSet;
use std::path::Path;

use keel_containers_rules::inspect::Engine;
use keel_containers_rules::kind::{Kind, classify, confirm};
use proptest::prelude::*;
use proptest::sample::Index;
use serde_json::{Value, json};

use super::{facts, read};

const FOLDERS: &[(&str, Engine)] = &[
    ("docker", Engine::Docker),
    ("podman-compat", Engine::Docker),
    ("podman-libpod", Engine::PodmanLibpod),
];

const NAMED_BY_PEOPLE: &[&str] = &[
    "/Config/Annotations",
    "/Config/ExposedPorts",
    "/Config/Labels",
    "/Config/Volumes",
    "/GraphDriver/Data",
    "/HostConfig/Annotations",
    "/HostConfig/LogConfig/Config",
    "/HostConfig/PortBindings",
    "/HostConfig/Sysctls",
    "/HostConfig/Tmpfs",
    "/NetworkSettings/Networks",
    "/NetworkSettings/Ports",
];

fn snapshots() -> Vec<(String, Engine)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut found = Vec::new();
    for (folder, engine) in FOLDERS {
        for entry in std::fs::read_dir(root.join(folder)).expect("a folder of snapshots") {
            let name = entry.expect("a snapshot").file_name();
            let name = name.to_str().expect("a plain name");
            if name.ends_with(".json") {
                found.push((format!("{folder}/{name}"), *engine));
            }
        }
    }
    found.sort_by(|left, right| left.0.cmp(&right.0));
    found
}

#[test]
fn a_snapshot_is_what_its_name_says() {
    for (name, engine) in snapshots() {
        let inspect = read(&name);
        let facts = facts(&inspect);
        let file = name.rsplit('/').next().expect("a file name");
        let kind = file.split('-').next().expect("a kind");
        let record = (kind == "own").then(|| {
            confirm(
                engine,
                &inspect,
                BTreeSet::new(),
                &Default::default(),
                &facts,
            )
            .unwrap_or_else(|reasons| panic!("{name}: {reasons:#?}"))
        });
        let verdict = classify(engine, &inspect, record.as_ref(), &facts);
        assert_eq!(verdict.kind.to_string(), kind, "{name}: {verdict:#?}");
        assert_eq!(
            verdict.reasons.is_empty(),
            verdict.kind != Kind::Violator,
            "{name}",
        );
    }
}

#[test]
fn a_violator_is_named_for_what_it_did() {
    for (name, wanted) in [
        ("docker/violator-engine-socket", "engine_socket"),
        ("docker/violator-privileged", "privileged"),
        ("podman-compat/violator-engine-socket", "engine_socket"),
        ("podman-compat/violator-folder-etc", "folder"),
        ("podman-compat/violator-host-network", "host_network"),
        ("podman-compat/violator-host-pid", "host_pid"),
        ("podman-compat/violator-joined-network", "joined"),
        ("podman-compat/violator-net-admin", "capability"),
        ("podman-compat/violator-privileged", "privileged"),
        ("podman-compat/violator-seccomp", "seccomp"),
        ("podman-libpod/violator-annotation", "annotation"),
        ("podman-libpod/violator-device", "created_with"),
        ("podman-libpod/violator-engine-socket", "engine_socket"),
        ("podman-libpod/violator-folder-etc", "folder"),
        ("podman-libpod/violator-host-cgroup", "host_cgroup"),
        ("podman-libpod/violator-host-ipc", "host_ipc"),
        ("podman-libpod/violator-host-network", "host_network"),
        ("podman-libpod/violator-host-pid", "host_pid"),
        ("podman-libpod/violator-host-uts", "host_uts"),
        ("podman-libpod/violator-joined-network", "joined"),
        ("podman-libpod/violator-label", "security_option"),
        ("podman-libpod/violator-net-admin", "capability"),
        ("podman-libpod/violator-pod", "pod"),
        ("podman-libpod/violator-privileged", "privileged"),
        ("podman-libpod/violator-seccomp", "seccomp"),
        ("podman-libpod/violator-unmasked", "unmasked"),
    ] {
        let engine = if name.starts_with("podman-libpod") {
            Engine::PodmanLibpod
        } else {
            Engine::Docker
        };
        let inspect = read(&format!("{name}.json"));
        let mut verdict = classify(engine, &inspect, None, &facts(&inspect));
        if name.starts_with("podman-libpod") && !name.ends_with("pod") {
            verdict.reasons.truncate(1);
        }
        let wanted = format!("containers.violation.{wanted}");
        assert!(
            verdict.reasons.iter().any(|reason| reason.key == wanted),
            "{name}: {:#?}",
            verdict.reasons,
        );
    }
}

fn objects(value: &Value, pointer: String, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (name, inner) in map {
                let name = name.replace('~', "~0").replace('/', "~1");
                objects(inner, format!("{pointer}/{name}"), found);
            }
            if !NAMED_BY_PEOPLE.contains(&pointer.as_str()) {
                found.push(pointer);
            }
        }
        Value::Array(items) => {
            for (index, inner) in items.iter().enumerate() {
                objects(inner, format!("{pointer}/{index}"), found);
            }
        }
        _ => {}
    }
}

fn something() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(json!(true)),
        (1..i64::MAX).prop_map(|number| json!(number)),
        "[a-z/:=,.]{1,12}".prop_map(|text| json!(text)),
        "[a-z]{0,4}".prop_map(|text| json!([text])),
        "[a-z]{0,4}".prop_map(|text| json!({ "Name": text })),
        Just(json!([null])),
    ]
}

proptest! {
    #[test]
    fn an_unknown_setting_anywhere_makes_a_violator(
        file in any::<Index>(),
        place in any::<Index>(),
        name in "[A-Za-z][A-Za-z /*#]{0,8}Zq",
        value in something(),
    ) {
        let snapshots: Vec<_> = snapshots()
            .into_iter()
            .filter(|(name, _)| !name.contains("violator"))
            .collect();
        let (file, engine) = &snapshots[file.index(snapshots.len())];
        let mut inspect = read(file);
        let facts = facts(&inspect);
        prop_assert_ne!(classify(*engine, &inspect, None, &facts).kind, Kind::Violator);
        let mut places = Vec::new();
        objects(&inspect, String::new(), &mut places);
        let pointer = &places[place.index(places.len())];
        inspect
            .pointer_mut(pointer)
            .and_then(Value::as_object_mut)
            .expect("an object")
            .insert(name.clone(), value);
        let verdict = classify(*engine, &inspect, None, &facts);
        prop_assert_eq!(verdict.kind, Kind::Violator, "{} in {}", name, pointer);
        let named = verdict.reasons.iter().any(|reason| {
            reason.key == "containers.violation.unknown"
                && reason.params["field"].ends_with(&name)
        });
        prop_assert!(named, "{} in {}", name, pointer);
    }
}
