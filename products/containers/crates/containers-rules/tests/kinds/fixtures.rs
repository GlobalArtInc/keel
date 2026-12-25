use std::collections::BTreeSet;
use std::path::Path;

use keel_containers_rules::kind::{Kind, classify, confirm};
use proptest::prelude::*;
use proptest::sample::Index;
use serde_json::{Value, json};

use super::{snapshot, violations};

const FOLDERS: &[&str] = &["docker", "docker-29", "podman-compat", "podman-libpod"];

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
    "/ImageManifestDescriptor/annotations",
    "/NetworkSettings/Networks",
    "/NetworkSettings/Ports",
    "/annotations",
    "/linux/sysctl",
];

fn snapshots() -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut found = Vec::new();
    for folder in FOLDERS {
        for entry in std::fs::read_dir(root.join(folder)).expect("a folder of snapshots") {
            let name = entry.expect("a snapshot").file_name();
            let name = name.to_str().expect("a plain name");
            match name.strip_suffix(".json") {
                Some(name) if !name.ends_with(".config") => found.push(format!("{folder}/{name}")),
                _ => {}
            }
        }
    }
    found.sort();
    found
}

#[test]
fn a_snapshot_is_what_its_name_says() {
    for name in snapshots() {
        let one = snapshot(&name);
        let file = name.rsplit('/').next().expect("a file name");
        let kind = file.split('-').next().expect("a kind");
        let record = (kind == "own").then(|| {
            confirm(
                one.engine,
                &one.inspect,
                BTreeSet::new(),
                &Default::default(),
                &one.facts,
            )
            .unwrap_or_else(|reasons| panic!("{name}: {reasons:#?}"))
        });
        let verdict = classify(one.engine, &one.inspect, record.as_ref(), &one.facts);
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
        ("podman-libpod/violator-api-device-rule", "device_rule"),
        ("podman-libpod/violator-api-profile", "seccomp"),
        ("podman-libpod/violator-api-seccomp", "seccomp"),
        ("podman-libpod/violator-api-unmask", "unmasked"),
        ("podman-libpod/violator-device", "created_with"),
        ("podman-libpod/violator-device-rule", "created_with"),
        ("podman-libpod/violator-engine-socket", "engine_socket"),
        ("podman-libpod/violator-folder-etc", "folder"),
        ("podman-libpod/violator-hooks", "hook"),
        ("podman-libpod/violator-host-cgroup", "host_cgroup"),
        ("podman-libpod/violator-host-ipc", "host_ipc"),
        ("podman-libpod/violator-host-network", "host_network"),
        ("podman-libpod/violator-host-pid", "host_pid"),
        ("podman-libpod/violator-host-uts", "host_uts"),
        ("podman-libpod/violator-joined-network", "joined"),
        ("podman-libpod/violator-label", "security_option"),
        ("podman-libpod/violator-net-admin", "capability"),
        ("podman-libpod/violator-never-started", "unseen"),
        ("podman-libpod/violator-overlay", "created_with"),
        ("podman-libpod/violator-pod", "pod"),
        ("podman-libpod/violator-privileged", "privileged"),
        ("podman-libpod/violator-seccomp", "seccomp"),
        ("podman-libpod/violator-shared-folder", "propagation"),
        ("podman-libpod/violator-unmasked", "unmasked"),
    ] {
        let verdict = snapshot(name).classify();
        assert!(
            violations(&verdict).contains(&wanted),
            "{name}: {:#?}",
            verdict.reasons,
        );
    }
}

#[test]
fn the_answers_of_a_real_server_are_read() {
    let reasons = |name: &str| {
        let verdict = snapshot(name).classify();
        violations(&verdict).join(" ")
    };
    assert_eq!(reasons("docker-29/foreign-simple"), "");
    for (name, wanted) in [
        ("container-net", "joined"),
        ("device", "device"),
        ("engine-socket", "engine_socket"),
        ("etc-mount", "folder"),
        ("extra-cap", "capability"),
        ("no-seccomp", "seccomp"),
        ("server-net", "host_network"),
        ("volume-opts", "volume_options"),
    ] {
        assert_eq!(reasons(&format!("docker-29/violator-{name}")), wanted);
        let found = reasons(&format!("podman-5.4/violator-{name}"));
        let found = found.trim_start_matches("created_with ");
        assert_eq!(found, format!("{wanted} unseen"));
    }
    for name in ["docker-29", "podman-5.4"].map(|engine| format!("{engine}/violator-server-pid")) {
        assert!(reasons(&name).starts_with("host_pid "), "{name}");
    }
    for engine in ["docker-29", "podman-5.4"] {
        let found = reasons(&format!("{engine}/violator-privileged"));
        assert!(found.starts_with("privileged ") && !found.contains("unknown"));
    }
    for name in ["port", "simple", "userns"] {
        let name = format!("podman-5.4/foreign-{name}");
        assert_eq!(reasons(&name), "unseen", "{name} came without its config");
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
        in_config in any::<bool>(),
    ) {
        let names: Vec<_> = snapshots()
            .into_iter()
            .filter(|name| name.contains("/foreign-"))
            .collect();
        let file = &names[file.index(names.len())];
        let mut one = snapshot(file);
        prop_assert_ne!(one.classify().kind, Kind::Violator);
        let (target, key) = match &mut one.facts.oci {
            Some(config) if in_config => (config, "unseen"),
            _ => (&mut one.inspect, "unknown"),
        };
        let mut places = Vec::new();
        objects(target, String::new(), &mut places);
        let pointer = &places[place.index(places.len())];
        target
            .pointer_mut(pointer)
            .and_then(Value::as_object_mut)
            .expect("an object")
            .insert(name.clone(), value);
        let verdict = one.classify();
        prop_assert_eq!(verdict.kind, Kind::Violator, "{} in {} of {}", name, pointer, file);
        let key = format!("containers.violation.{key}");
        let named = verdict
            .reasons
            .iter()
            .any(|reason| reason.key == key && reason.params["field"].ends_with(&name));
        prop_assert!(named, "{} in {} of {}", name, pointer, file);
    }
}
