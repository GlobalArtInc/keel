use std::collections::{BTreeMap, BTreeSet};

use keel_containers_rules::inspect::Engine;
use keel_containers_rules::kind::{Kind, Record, classify, confirm};
use serde_json::{Value, json};

use super::{facts, read};

const ENGINE: Engine = Engine::PodmanLibpod;

fn created() -> (Value, Record) {
    let inspect = read("podman-libpod/own-created.json");
    let record = confirm(
        ENGINE,
        &inspect,
        BTreeSet::new(),
        &BTreeMap::new(),
        &facts(&inspect),
    );
    (inspect, record.expect("a container Keel made"))
}

#[test]
fn a_container_stays_ours_when_it_starts() {
    let (_, record) = created();
    let running = read("podman-libpod/own-running.json");
    let verdict = classify(ENGINE, &running, Some(&record), &facts(&running));
    assert_eq!(verdict.kind, Kind::Own, "{verdict:#?}");
    assert!(!verdict.drifted && !verdict.shared_ids);

    let written = serde_json::to_string(&record).expect("a record is written");
    assert!(
        !written.contains("A=b"),
        "values of variables stay out of the record"
    );
    let kept: Record = serde_json::from_str(&written).expect("a record is read");
    assert_eq!(kept, record);
}

#[test]
fn a_container_changed_by_hand_is_not_ours() {
    let (_, record) = created();
    for (pointer, value, kind) in [
        ("/HostConfig/Memory", json!(134_217_728), Kind::Foreign),
        (
            "/HostConfig/RestartPolicy/Name",
            json!("on-failure"),
            Kind::Foreign,
        ),
        (
            "/HostConfig/RestartPolicy/Name",
            json!("always"),
            Kind::Foreign,
        ),
        (
            "/HostConfig/RestartPolicy/Name",
            json!("unless-stopped"),
            Kind::Foreign,
        ),
        ("/HostConfig/Privileged", json!(true), Kind::Violator),
        ("/NetworkSettings/Networks/podman", json!({}), Kind::Foreign),
    ] {
        let mut inspect = read("podman-libpod/own-running.json");
        let (parent, name) = pointer.rsplit_once('/').expect("a pointer");
        inspect
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .expect("an object")
            .insert(name.to_owned(), value);
        let verdict = classify(ENGINE, &inspect, Some(&record), &facts(&inspect));
        assert_eq!(verdict.kind, kind, "{pointer}: {verdict:#?}");
        assert!(verdict.drifted, "{pointer}");
    }
    let mut other = record.clone();
    other.id = "0".repeat(64);
    let running = read("podman-libpod/own-running.json");
    let verdict = classify(ENGINE, &running, Some(&other), &facts(&running));
    assert_eq!((verdict.kind, verdict.drifted), (Kind::Foreign, false));
}

#[test]
fn a_restart_policy_of_the_engine_is_never_ours() {
    let (mut inspect, _) = created();
    let known = facts(&inspect);
    for policy in ["on-failure", "always", "unless-stopped"] {
        inspect["HostConfig"]["RestartPolicy"]["Name"] = json!(policy);
        let refused = confirm(ENGINE, &inspect, BTreeSet::new(), &BTreeMap::new(), &known);
        assert_eq!(
            refused.expect_err(policy)[0].key,
            "containers.violation.changed"
        );
    }
}

#[test]
fn a_new_container_is_compared_with_its_description() {
    let (inspect, _) = created();
    let known = facts(&inspect);
    let confirm = |pointer: &str, value: Value| {
        let described = BTreeMap::from([(pointer.to_owned(), value)]);
        confirm(ENGINE, &inspect, BTreeSet::new(), &described, &known)
    };
    assert!(confirm("/HostConfig/Memory", json!(67_108_864)).is_ok());
    assert!(confirm("/Config/Labels", json!({})).is_ok());
    assert!(confirm("/Config/Cmd", json!(["sleep", "3600"])).is_ok());
    for (pointer, value) in [
        ("/Config/Labels", json!({ "a": "b" })),
        ("/Config/Cmd", json!(["3600", "sleep"])),
        ("/HostConfig/Nothing", json!(1)),
    ] {
        let reasons = confirm(pointer, value).expect_err(pointer);
        assert_eq!(reasons[0].key, "containers.violation.changed");
        assert_eq!(reasons[0].params["field"], pointer[1..].replace('/', "."));
    }
}

#[test]
fn a_narrower_policy_leaves_a_container_ours_with_a_reason() {
    let (mut inspect, _) = created();
    inspect["Mounts"] = json!([
        {
            "Type": "bind", "Source": "/opt/app/data", "Destination": "/data", "Driver": "",
            "Mode": "", "Options": ["rbind"], "RW": true, "Propagation": "rprivate",
        },
        {
            "Type": "bind", "Source": "/var/lib/keel-containers/files/1/ab", "Destination": "/etc/a",
            "Driver": "", "Mode": "", "Options": ["rbind"], "RW": false, "Propagation": "rprivate",
        },
    ]);
    inspect["HostConfig"]["Binds"] = json!(null);
    inspect["BoundingCaps"] = json!(["CAP_CHOWN", "CAP_SETFCAP"]);
    let mut known = facts(&inspect);
    known.bounds.capabilities = ["SETFCAP".to_owned()].into();
    let files: BTreeSet<_> = ["/var/lib/keel-containers/files/1/ab".to_owned()].into();
    let record = confirm(ENGINE, &inspect, files, &BTreeMap::new(), &known)
        .expect("allowed by the wider policy");

    known.bounds.capabilities.clear();
    known.bounds.folders.clear();
    let verdict = classify(ENGINE, &inspect, Some(&record), &known);
    let keys: Vec<_> = verdict.reasons.iter().map(|reason| reason.key).collect();
    assert_eq!(verdict.kind, Kind::Own);
    assert_eq!(
        keys,
        [
            "containers.violation.capability",
            "containers.violation.folder"
        ],
    );
    let verdict = classify(ENGINE, &inspect, None, &known);
    assert_eq!(
        verdict.kind,
        Kind::Violator,
        "the files of Keel are not for others"
    );
}
