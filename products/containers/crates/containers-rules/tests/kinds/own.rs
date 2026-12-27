use std::collections::{BTreeMap, BTreeSet};

use keel_containers_rules::kind::{
    Kind, Network, Reason, Record, classify, confirm, confirm_before_init,
};
use keel_containers_rules::taint::{Seen, Uses};
use serde_json::{Value, json};

use super::{Snapshot, docker, numbered, set, snapshot, violations};

type Described = BTreeMap<String, Value>;

fn record(one: &Snapshot, described: &Described) -> Result<Record, Vec<Reason>> {
    confirm(
        one.engine,
        &one.inspect,
        BTreeSet::new(),
        described,
        &one.facts,
    )
}

fn root(state: &str) -> Snapshot {
    snapshot(&format!("podman-libpod/own-root-{state}"))
}

fn network_id(one: &Snapshot) -> String {
    let networks = one.inspect["NetworkSettings"]["Networks"].as_object();
    let network = networks.and_then(|all| all.values().next()).expect("one");
    network["NetworkID"].as_str().expect("a number").to_owned()
}

fn described(one: &Snapshot) -> Described {
    [
        (
            "/Config/Env",
            json!(["MODE=production", "PASSWORD"]),
        ),
        (
            "/Config/Labels",
            json!({ "com.docker.compose.project": "shop" }),
        ),
        ("/Config/Cmd", json!(["sleep", "3600"])),
        ("/HostConfig/Memory", json!(536_870_912)),
        ("/HostConfig/ReadonlyRootfs", json!(true)),
        (
            "/HostConfig/PortBindings",
            json!({ "80/tcp": [{ "HostIp": "127.0.0.1", "HostPort": "18731" }] }),
        ),
        (
            "/BoundingCaps",
            json!([
                "CHOWN", "DAC_OVERRIDE", "FOWNER", "FSETID", "KILL", "NET_BIND_SERVICE", "SETGID",
                "SETPCAP", "SETUID", "SYS_CHROOT",
            ]),
        ),
        (
            "/Mounts",
            json!([{ "Name": "keel-test-own-root", "Destination": "/var/lib/content", "RW": true }]),
        ),
        (
            "/NetworkSettings/Networks",
            json!({ network_id(one): { "Aliases": ["magazine", "blog"] } }),
        ),
    ]
    .map(|(pointer, value)| (pointer.to_owned(), value))
    .into()
}

#[test]
fn a_container_stays_ours_when_it_starts_and_stops() {
    let created = root("initialized");
    let record = record(&created, &described(&created)).expect("a container Keel made");
    for state in ["initialized", "running", "stopped"] {
        let one = root(state);
        let verdict = classify(one.engine, &one.inspect, Some(&record), &one.facts);
        assert_eq!(verdict.kind, Kind::Own, "{state}: {verdict:#?}");
        assert!(!verdict.drifted && !verdict.shared_ids && !verdict.refresh);
    }

    let written = serde_json::to_string(&record).expect("a record is written");
    assert!(
        !written.contains("hidden"),
        "a secret stays out of the record"
    );
    let kept: Record = serde_json::from_str(&written).expect("a record is read");
    assert_eq!(kept, record);
}

#[test]
fn the_config_of_our_container_is_checked_when_there_is_one() {
    let mut one = root("running");
    let record = record(&one, &described(&one)).expect("a container Keel made");
    one.facts.oci = None;
    let verdict = classify(one.engine, &one.inspect, Some(&record), &one.facts);
    assert_eq!(verdict.kind, Kind::Own);
    one.facts.oci = root("running").facts.oci;
    let config = one.facts.oci.as_mut().expect("a config");
    set(config, "/hooks", json!({ "prestart": [{ "path": "/x" }] }));
    let verdict = classify(one.engine, &one.inspect, Some(&record), &one.facts);
    assert_eq!((verdict.kind, verdict.drifted), (Kind::Violator, true));
    assert_eq!(violations(&verdict), ["hook"]);
}

#[test]
fn a_container_changed_by_hand_is_not_ours() {
    let record = record(&root("initialized"), &Described::new()).expect("a container Keel made");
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
        ("/NetworkSettings/Networks", json!({}), Kind::Foreign),
    ] {
        let mut one = root("running");
        set(&mut one.inspect, pointer, value);
        let verdict = classify(one.engine, &one.inspect, Some(&record), &one.facts);
        assert_eq!(verdict.kind, kind, "{pointer}: {verdict:#?}");
        assert!(verdict.drifted, "{pointer}");
    }
    let mut other = record.clone();
    other.id = "0".repeat(64);
    let one = root("running");
    let verdict = classify(one.engine, &one.inspect, Some(&other), &one.facts);
    assert_eq!((verdict.kind, verdict.drifted), (Kind::Foreign, false));
}

#[test]
fn a_restart_policy_of_the_engine_is_never_ours() {
    let mut one = root("initialized");
    for policy in ["on-failure", "always", "unless-stopped"] {
        set(
            &mut one.inspect,
            "/HostConfig/RestartPolicy/Name",
            json!(policy),
        );
        let refused = record(&one, &Described::new()).expect_err(policy);
        assert_eq!(refused[0].key, "containers.violation.changed");
    }
}

#[test]
fn a_new_container_is_compared_with_its_description() {
    let one = root("initialized");
    let id = network_id(&one);
    let labels = json!({ "com.docker.compose.project": "shop", "com.example.role": "web" });
    for (pointer, value) in [
        ("/Config/Labels", json!({})),
        ("/Config/Labels", labels),
        ("/Config/Cmd", json!(["3600", "sleep"])),
        ("/Config/Env", json!(["MODE=test"])),
        ("/Config/Env", json!(["TOKEN"])),
        ("/HostConfig/Memory", json!(1)),
        ("/HostConfig/Nothing", json!(1)),
        ("/HostConfig", json!({})),
        ("/BoundingCaps", json!(["CHOWN"])),
        ("/Mounts", json!([])),
        (
            "/Mounts",
            json!([{ "Name": "keel-test-own-root", "RW": false }]),
        ),
        ("/NetworkSettings/Networks", json!({})),
        (
            "/NetworkSettings/Networks",
            json!({ &id[..12]: { "Aliases": ["magazine", "blog"] } }),
        ),
        (
            "/NetworkSettings/Networks",
            json!({ &id: { "Aliases": ["magazine"] } }),
        ),
        (
            "/NetworkSettings/Networks",
            json!({ &id: { "Aliases": ["magazine", "blog", "x"] } }),
        ),
    ] {
        let mut wanted = described(&one);
        wanted.insert(pointer.to_owned(), value.clone());
        let reasons = record(&one, &wanted).expect_err(pointer);
        let [reason] = &reasons[..] else {
            panic!("{pointer} = {value}: {reasons:#?}");
        };
        assert_eq!(reason.key, "containers.violation.changed");
        assert_eq!(reason.params["field"], pointer[1..].replace('/', "."));
    }
    let by_name = json!({ "keel-test-net": { "Aliases": ["magazine", "blog"] } });
    let mut wanted = described(&one);
    wanted.insert("/NetworkSettings/Networks".to_owned(), by_name);
    assert!(record(&one, &wanted).is_ok());
}

#[test]
fn another_version_of_the_engine_is_checked_by_the_description() {
    let created = root("initialized");
    let kept = record(&created, &described(&created)).expect("a container Keel made");
    let look = |record: &Record, change: &dyn Fn(&mut Value)| {
        let mut one = root("running");
        one.facts.version = "2.0".to_owned();
        change(&mut one.inspect);
        classify(one.engine, &one.inspect, Some(record), &one.facts)
    };
    let reshaped = look(&kept, &|inspect| {
        set(inspect, "/HostConfig/ShmSize", json!(1));
    });
    assert_eq!((reshaped.kind, reshaped.refresh), (Kind::Own, true));
    let changed = look(&kept, &|inspect| {
        set(inspect, "/HostConfig/Memory", json!(1));
    });
    assert!(changed.kind == Kind::Foreign && changed.drifted && !changed.refresh);
    let mut undescribed = kept.clone();
    undescribed.described.clear();
    assert!(look(&undescribed, &|_| {}).drifted);
}

#[test]
fn a_user_other_than_root_holds_fewer_capabilities() {
    let created = snapshot("podman-libpod/own-user-initialized");
    let wanted = [("/BoundingCaps".to_owned(), json!(["NET_BIND_SERVICE"]))].into();
    let kept = record(&created, &wanted).expect("a container Keel made");
    let one = snapshot("podman-libpod/own-user-running");
    let verdict = classify(one.engine, &one.inspect, Some(&kept), &one.facts);
    assert_eq!(verdict.kind, Kind::Own, "{verdict:#?}");
    assert!(verdict.reasons.is_empty());

    let mut one = docker();
    one.facts.bounds.accept_shared_ids = true;
    set(&mut one.inspect, "/HostConfig/CapDrop", json!(["ALL"]));
    for given in [
        json!([]),
        json!(["CAP_NET_BIND_SERVICE"]),
        json!(["CAP_KILL", "CAP_CHOWN"]),
    ] {
        set(&mut one.inspect, "/HostConfig/CapAdd", given.clone());
        let wanted = [("/HostConfig/CapAdd".to_owned(), json!(given))].into();
        assert!(record(&one, &wanted).is_ok(), "{given}");
    }
    set(
        &mut one.inspect,
        "/HostConfig/CapDrop",
        json!(["CAP_CHOWN"]),
    );
    assert!(
        record(&one, &Described::new()).is_err(),
        "the usual set of the engine"
    );
}

#[test]
fn docker_names_a_network_differently_before_and_after_the_start() {
    let (first, second) = ("1".repeat(64), "2".repeat(64));
    let mut one = docker();
    one.facts.networks = vec![numbered(&first, "shop"), numbered(&second, "proxy")];
    one.facts.bounds.accept_shared_ids = true;
    set(&mut one.inspect, "/HostConfig/CapDrop", json!(["ALL"]));
    set(&mut one.inspect, "/HostConfig/NetworkMode", json!(first));
    let created = json!({ "shop": { "NetworkID": "" }, &second: { "NetworkID": "" } });
    set(&mut one.inspect, "/NetworkSettings/Networks", created);
    let wanted = [
        ("/HostConfig/NetworkMode".to_owned(), json!(first)),
        (
            "/NetworkSettings/Networks".to_owned(),
            json!({ &first: { "Aliases": [] }, &second: {} }),
        ),
    ]
    .into();
    let kept = record(&one, &wanted).expect("a container Keel made");

    let started = json!({ "shop": { "NetworkID": first }, "proxy": { "NetworkID": second } });
    set(&mut one.inspect, "/NetworkSettings/Networks", started);
    let look = |one: &Snapshot| classify(one.engine, &one.inspect, Some(&kept), &one.facts);
    let verdict = look(&one);
    assert_eq!(verdict.kind, Kind::Own, "{verdict:#?}");
    assert!(verdict.reasons.is_empty());

    one.facts.networks = vec![numbered(&first, "shop")];
    let verdict = look(&one);
    assert_eq!(verdict.kind, Kind::Own, "a removed network");
    assert_eq!(violations(&verdict), ["network_unknown", "network_unknown"]);
    one.facts.networks = vec![numbered(&first, "shop"), numbered(&"3".repeat(64), "proxy")];
    let verdict = look(&one);
    assert_eq!(verdict.kind, Kind::Own, "a new network under the old name");
    assert_eq!(violations(&verdict), ["network_unknown"]);
}

#[test]
fn a_network_is_never_found_by_the_start_of_its_number() {
    let id = "3f2a".repeat(16);
    for networks in [
        json!({ "3f2a": { "NetworkID": "" } }),
        json!({ "3f2a": { "NetworkID": id }, "shop": { "NetworkID": id } }),
    ] {
        let mut one = docker();
        one.facts.networks = vec![numbered(&id, "shop")];
        set(&mut one.inspect, "/HostConfig/NetworkMode", json!("3f2a"));
        set(&mut one.inspect, "/NetworkSettings/Networks", networks);
        let verdict = one.classify();
        assert_eq!(verdict.kind, Kind::Violator);
        assert_eq!(violations(&verdict), ["network_unknown"]);
    }
}

#[test]
fn a_narrower_policy_leaves_a_container_ours_with_a_reason() {
    let mut one = root("initialized");
    let file = "/var/lib/keel-containers/files/1/ab".to_owned();
    set(
        &mut one.inspect,
        "/Mounts",
        json!([
            {
                "Type": "bind", "Source": "/opt/app/data", "Destination": "/data", "Driver": "",
                "Mode": "", "Options": ["rbind"], "RW": true, "Propagation": "rprivate",
            },
            {
                "Type": "bind", "Source": file, "Destination": "/etc/a", "Driver": "", "Mode": "",
                "Options": ["rbind"], "RW": false, "Propagation": "rprivate",
            },
        ]),
    );
    set(&mut one.inspect, "/HostConfig/Binds", json!(null));
    let mounts = one.facts.oci.as_mut().expect("a config")["mounts"].as_array_mut();
    mounts
        .expect("a list")
        .retain(|mount| mount["destination"] != "/var/lib/content");
    set(
        &mut one.inspect,
        "/BoundingCaps",
        json!(["CAP_CHOWN", "CAP_SETFCAP"]),
    );
    let known = super::facts(&one.inspect);
    one.facts.real_paths = known.real_paths;
    one.facts.bounds.capabilities = ["SETFCAP".to_owned()].into();
    let kept = confirm(
        one.engine,
        &one.inspect,
        [file].into(),
        &Described::new(),
        &one.facts,
    )
    .expect("allowed by the wider policy");

    one.facts.bounds.capabilities.clear();
    one.facts.bounds.folders.clear();
    let verdict = classify(one.engine, &one.inspect, Some(&kept), &one.facts);
    assert_eq!(verdict.kind, Kind::Own);
    assert_eq!(violations(&verdict), ["capability", "folder"]);
    assert_eq!(
        one.classify().kind,
        Kind::Violator,
        "the files of Keel are not for others"
    );
}

#[test]
fn a_container_without_a_network_is_ours() {
    let created = snapshot("podman-libpod/own-alone-initialized");
    let wanted = [("/NetworkSettings/Networks".to_owned(), json!({}))].into();
    let kept = record(&created, &wanted).expect("a container Keel made");
    let one = snapshot("podman-libpod/own-alone-running");
    let verdict = classify(one.engine, &one.inspect, Some(&kept), &one.facts);
    assert_eq!(verdict.kind, Kind::Own, "{verdict:#?}");
    assert!(verdict.reasons.is_empty());
    assert!(record(&root("initialized"), &wanted).is_err());
}

#[test]
fn a_container_of_podman_is_compared_before_it_is_prepared() {
    let mut one = snapshot("podman-libpod/own-alone-initialized");
    one.facts.oci = None;
    set(&mut one.inspect, "/OCIConfigPath", json!(""));
    set(&mut one.inspect, "/State/Status", json!("created"));
    let set_by_podman = json!({ "io.podman.annotations.init": "TRUE" });
    for pointer in ["/Config/Annotations", "/HostConfig/Annotations"] {
        set(&mut one.inspect, pointer, set_by_podman.clone());
    }
    let compared = |one: &Snapshot| {
        let (files, described) = (BTreeSet::new(), Described::new());
        confirm_before_init(one.engine, &one.inspect, files, &described, &one.facts)
    };
    compared(&one).expect("only what Podman sets itself");
    let refused = record(&one, &Described::new()).expect_err("there is no config yet");
    assert_eq!(refused[0].key, "containers.violation.unseen");
    let unasked = json!({ "com.example.note": "a" });
    set(&mut one.inspect, "/Config/Annotations", unasked);
    let refused = compared(&one).expect_err("nobody asked for it");
    assert_eq!(refused[0].key, "containers.violation.annotation");
    assert_eq!(refused[0].params["name"], "com.example.note");
}

#[test]
fn a_new_container_shows_only_what_keel_asked_for() {
    let mut one = root("initialized");
    one.facts.oci = None;
    let refused = record(&one, &Described::new()).expect_err("nobody read the config");
    assert_eq!(refused[0].key, "containers.violation.unseen");
    for (pointer, value) in [
        ("/HostConfig/CgroupParent", json!("system.slice")),
        ("/HostConfig/GroupAdd", json!(["adm"])),
        ("/HostConfig/OomScoreAdj", json!(-900)),
    ] {
        let mut one = root("initialized");
        set(&mut one.inspect, pointer, value);
        let refused = record(&one, &Described::new()).expect_err(pointer);
        assert_eq!(refused[0].key, "containers.violation.changed");
        assert_eq!(refused[0].params["field"], pointer[1..].replace('/', "."));
    }
}

#[test]
fn a_network_tied_to_the_server_is_not_for_our_containers() {
    let option = |name: &str, value: &str| -> Box<dyn Fn(&mut Network)> {
        let (name, value) = (name.to_owned(), value.to_owned());
        Box::new(move |network| {
            network.options.insert(name.clone(), value.clone());
        })
    };
    let interface = |name: &'static str| -> Box<dyn Fn(&mut Network)> {
        Box::new(move |network| network.interface = name.to_owned())
    };
    for (index, (change, wanted)) in [
        (option("com.docker.network.bridge.name", "docker0"), ""),
        (option("com.docker.network.driver.mtu", "1400"), ""),
        (option("mode", "managed"), ""),
        (interface("podman13"), ""),
        (
            option("com.docker.network.bridge.name", "br0"),
            "network_setting",
        ),
        (option("mode", "unmanaged"), "network_setting"),
        (option("parent", "eth0"), "network_setting"),
        (option("vrf", "red"), "network_setting"),
        (interface("br0"), "network_setting"),
        (
            Box::new(|network: &mut Network| network.driver = "macvlan".to_owned()),
            "network_driver",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut one = root("initialized");
        let kept = record(&one, &Described::new()).expect("a container Keel made");
        let id = network_id(&one);
        let ours = one.facts.networks.iter_mut().find(|known| known.id == id);
        change(ours.expect("a known network"));
        let mut uses = Uses::default();
        uses.networks.insert(id);
        let look = |one: &Snapshot| {
            let planned = Seen::planned(one.engine, "new", uses.clone(), false, &one.facts);
            let kept = classify(one.engine, &one.inspect, Some(&kept), &one.facts);
            assert_eq!(kept.kind, Kind::Own);
            assert_eq!(kept.reasons, planned.verdict.reasons, "case {index}");
            let is_new_allowed = record(one, &Described::new()).is_ok();
            assert_eq!(is_new_allowed, kept.reasons.is_empty(), "case {index}");
            violations(&kept).join(" ")
        };
        assert_eq!(look(&one), wanted, "case {index}");
        one.facts.bounds.trusted_networks = ["keel-test-net".to_owned()].into();
        assert_eq!(look(&one), "", "case {index}, trusted");
    }

    let mut one = snapshot("podman-libpod/foreign-plain");
    one.facts.networks[1].interface = "br0".to_owned();
    assert_eq!(one.classify().kind, Kind::Foreign);
    let mut one = root("initialized");
    one.facts.networks[1].driver = "host".to_owned();
    one.facts.bounds.trusted_networks = ["keel-test-net".to_owned()].into();
    assert!(
        record(&one, &Described::new()).is_err(),
        "trust is not for the server"
    );
}

#[test]
fn our_container_on_the_default_bridge_outlives_the_engine() {
    let mut one = docker();
    one.facts.bounds.accept_shared_ids = true;
    set(&mut one.inspect, "/HostConfig/CapDrop", json!(["ALL"]));
    let kept = record(&one, &Described::new()).expect("a container Keel made");
    one.facts.networks = vec![numbered(&"2".repeat(64), "bridge")];
    let verdict = classify(one.engine, &one.inspect, Some(&kept), &one.facts);
    assert_eq!(verdict.kind, Kind::Own, "{verdict:#?}");
    assert!(verdict.reasons.is_empty());
}
