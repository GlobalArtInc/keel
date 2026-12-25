use keel_containers_rules::inspect::Engine;
use keel_containers_rules::kind::{Facts, Kind, classify};
use serde_json::{Value, json};

use super::{SEPARATE, docker, facts, path, podman, read};

fn set(inspect: &mut Value, pointer: &str, value: Value) {
    let (parent, name) = pointer.rsplit_once('/').expect("a pointer");
    inspect
        .pointer_mut(parent)
        .and_then(Value::as_object_mut)
        .unwrap_or_else(|| panic!("{parent} is an object"))
        .insert(name.to_owned(), value);
}

fn check((engine, base): (Engine, Value), cases: &[(&str, Value, &str)]) {
    let facts = facts(&base);
    for (pointer, value, wanted) in cases {
        let mut inspect = base.clone();
        set(&mut inspect, pointer, value.clone());
        let verdict = classify(engine, &inspect, None, &facts);
        let case = format!("{engine:?} {pointer} = {value}: {verdict:#?}");
        if wanted.is_empty() {
            assert_eq!(verdict.kind, Kind::Foreign, "{case}");
        } else {
            let wanted = format!("containers.violation.{wanted}");
            assert_eq!(verdict.kind, Kind::Violator, "{case}");
            assert!(
                verdict.reasons.iter().any(|reason| reason.key == wanted),
                "{case}",
            );
        }
    }
}

fn bind(source: &str, writable: bool) -> Value {
    json!([{
        "Type": "bind", "Source": source, "Destination": "/data", "Mode": "", "RW": writable,
        "Propagation": "rprivate",
    }])
}

#[test]
fn docker_settings() {
    let masked = docker().1["HostConfig"]["MaskedPaths"].clone();
    let fewer: Vec<_> = masked.as_array().expect("a list")[1..].to_vec();
    check(
        docker(),
        &[
            ("/HostConfig/NetworkMode", json!("host"), "host_network"),
            ("/HostConfig/NetworkMode", json!("container:db"), "joined"),
            (
                "/HostConfig/NetworkMode",
                json!("elsewhere"),
                "network_unknown",
            ),
            ("/HostConfig/NetworkMode", json!(7), "unknown"),
            ("/HostConfig/PidMode", json!("host"), "host_pid"),
            ("/HostConfig/PidMode", json!("container:db"), "joined"),
            ("/HostConfig/IpcMode", json!("host"), "host_ipc"),
            ("/HostConfig/IpcMode", json!("shareable"), ""),
            ("/HostConfig/UTSMode", json!("host"), "host_uts"),
            ("/HostConfig/CgroupnsMode", json!("host"), "host_cgroup"),
            ("/HostConfig/CgroupnsMode", json!(""), "namespace"),
            ("/HostConfig/Cgroup", json!("container:db"), "host_cgroup"),
            ("/HostConfig/UsernsMode", json!("host"), ""),
            ("/HostConfig/UsernsMode", json!("container:db"), "joined"),
            ("/HostConfig/Privileged", json!(true), "privileged"),
            ("/HostConfig/CapAdd", json!(["CAP_NET_ADMIN"]), "capability"),
            ("/HostConfig/CapAdd", json!(["all"]), "capability"),
            ("/HostConfig/CapAdd", json!(["NET_RAW"]), ""),
            ("/HostConfig/CapAdd", json!([7]), "unknown"),
            ("/HostConfig/CapDrop", json!([7]), "unknown"),
            (
                "/HostConfig/SecurityOpt",
                json!(["seccomp=unconfined"]),
                "seccomp",
            ),
            ("/HostConfig/SecurityOpt", json!(["seccomp:{}"]), "seccomp"),
            ("/HostConfig/SecurityOpt", json!(["seccomp=builtin"]), ""),
            (
                "/HostConfig/SecurityOpt",
                json!(["apparmor=unconfined"]),
                "apparmor",
            ),
            (
                "/HostConfig/SecurityOpt",
                json!(["writable-cgroups"]),
                "security_option",
            ),
            ("/HostConfig/SecurityOpt", json!(["no-new-privileges"]), ""),
            ("/AppArmorProfile", json!("unconfined"), "apparmor"),
            ("/AppArmorProfile", json!(""), ""),
            ("/HostConfig/MaskedPaths", json!(null), "unmasked"),
            ("/HostConfig/MaskedPaths", json!(fewer), "unmasked"),
            ("/HostConfig/ReadonlyPaths", json!([]), "unmasked"),
            (
                "/HostConfig/Devices",
                json!([{ "PathOnHost": "/dev/sda" }]),
                "device",
            ),
            (
                "/HostConfig/DeviceCgroupRules",
                json!(["b *:* rwm"]),
                "device_rule",
            ),
            (
                "/HostConfig/DeviceRequests",
                json!([{ "Count": -1 }]),
                "device_request",
            ),
            ("/HostConfig/Runtime", json!("sysbox-runc"), "runtime"),
            ("/HostConfig/Runtime", json!("io.containerd.runc.v2"), ""),
            (
                "/HostConfig/Annotations",
                json!({ "run.oci.hooks": "x" }),
                "annotation",
            ),
            (
                "/HostConfig/Sysctls",
                json!({ "kernel.core_pattern": "|/x" }),
                "sysctl",
            ),
            ("/HostConfig/VolumeDriver", json!("nfs"), "volume_driver"),
            (
                "/HostConfig/LogConfig",
                json!({ "Type": "my/plugin", "Config": {} }),
                "log_driver",
            ),
            (
                "/HostConfig/RestartPolicy",
                json!({ "Name": "always", "MaximumRetryCount": 0 }),
                "",
            ),
            ("/HostConfig/Binds", json!(["/etc:/host"]), "unlisted_mount"),
            (
                "/HostConfig/Mounts",
                json!([{ "Type": "volume", "Target": "/x" }]),
                "unlisted_mount",
            ),
            (
                "/HostConfig/Mounts",
                json!([{ "Type": "volume", "VolumeOptions": {
                    "DriverConfig": { "Options": { "device": "/dev/sda1" } } } }]),
                "volume_options",
            ),
            ("/Mounts", bind("/etc", false), "folder"),
            ("/Mounts", bind("/run/docker.sock", false), "engine_socket"),
            ("/Mounts", bind("/srv/containers/a", true), "folder"),
            (
                "/Mounts",
                bind("/srv/containers/a/data/inner", true),
                "folder",
            ),
            ("/Mounts", bind("/srv/containers/a/../../x", true), "folder"),
            (
                "/Mounts",
                bind("/srv/containers/a/data", true),
                "folder_link",
            ),
            ("/Mounts", bind("/etc/localtime", false), ""),
            ("/Mounts", bind("/etc/localtime", true), "folder"),
            ("/Mounts", json!([{ "Type": "npipe" }]), "unknown"),
            (
                "/NetworkSettings/Networks/bridge/DriverOpts",
                json!({ "x": "y" }),
                "network_options",
            ),
            ("/Id", json!("8f1c5b0c1d3b"), "unknown"),
            ("/Mounts", json!("none"), "unknown"),
        ],
    );
}

#[test]
fn podman_settings() {
    check(
        podman(),
        &[
            (
                "/HostConfig/NetworkMode",
                json!("ns:/run/netns/x"),
                "namespace",
            ),
            ("/HostConfig/NetworkMode", json!("slirp4netns"), "namespace"),
            ("/HostConfig/PidMode", json!(""), "namespace"),
            ("/HostConfig/Cgroups", json!("disabled"), "cgroups"),
            ("/HostConfig/Cgroups", json!(null), "cgroups"),
            (
                "/HostConfig/CgroupConf",
                json!({ "memory.high": "1" }),
                "cgroups",
            ),
            ("/HostConfig/HostsFile", json!("/etc/shadow"), "hosts_file"),
            (
                "/HostConfig/Devices",
                json!([{ "PathOnHost": "/dev/sda" }]),
                "device",
            ),
            (
                "/HostConfig/LogConfig",
                json!({ "Type": "k8s-file", "Path": "/etc/cron.d/x" }),
                "log_path",
            ),
            ("/BoundingCaps", json!(["CAP_NET_RAW"]), "capability"),
            ("/OCIRuntime", json!("krun"), "runtime"),
            ("/OCIRuntime", json!(null), "runtime"),
            ("/Rootfs", json!("/srv/root"), "rootfs"),
            ("/Dependencies", json!(["db"]), "requires"),
            ("/AppArmorProfile", json!("containers-default-0.62.2"), ""),
            (
                "/AppArmorProfile",
                json!("containers-default-mine"),
                "apparmor",
            ),
            ("/Config/SystemdMode", json!(true), "systemd"),
            (
                "/Config/HealthLogDestination",
                json!("/etc/cron.d"),
                "health_log",
            ),
            (
                "/Config/sdNotifySocket",
                json!("/run/systemd/notify"),
                "notify_socket",
            ),
            ("/Config/Timezone", json!("../../etc/shadow"), "unknown"),
            (
                "/Config/CreateCommand",
                json!(["podman", "run", "--device-cgroup-rule=b *:* rwm", "x"]),
                "created_with",
            ),
            (
                "/Config/CreateCommand",
                json!(["podman", "run", "--security-opt", "unmask=/proc/kcore", "x"]),
                "unmasked",
            ),
        ],
    );
}

#[test]
fn a_missing_part_of_the_answer_is_not_an_innocent_one() {
    for (engine, base) in [docker(), podman()] {
        let facts = facts(&base);
        for pointer in [
            "/HostConfig",
            "/HostConfig/Privileged",
            "/HostConfig/PidMode",
            "/HostConfig/Devices",
            "/Mounts",
        ] {
            let (parent, name) = pointer.rsplit_once('/').expect("a pointer");
            let mut inspect = base.clone();
            inspect
                .pointer_mut(parent)
                .and_then(Value::as_object_mut)
                .expect("an object")
                .remove(name);
            let verdict = classify(engine, &inspect, None, &facts);
            assert_eq!(verdict.kind, Kind::Violator, "{engine:?} without {pointer}");
        }
        for answer in [json!(null), json!([]), json!({})] {
            let verdict = classify(engine, &answer, None, &facts);
            assert_eq!(verdict.kind, Kind::Violator);
        }
    }
}

#[test]
fn the_rest_of_the_server_counts() {
    let inspect = read("docker/foreign-compose-1.51.json");
    let known = facts(&inspect);
    let reasons = |facts: &Facts| {
        let verdict = classify(Engine::Docker, &inspect, None, facts);
        verdict
            .reasons
            .into_iter()
            .map(|reason| reason.key)
            .collect::<Vec<_>>()
    };
    assert!(reasons(&known).is_empty());

    let mut facts = known.clone();
    facts
        .volumes
        .get_mut("shop_data")
        .expect("a volume")
        .has_options = true;
    assert_eq!(reasons(&facts), ["containers.violation.volume_options"]);
    facts.volumes.get_mut("shop_data").expect("a volume").driver = "nfs".to_owned();
    assert_eq!(reasons(&facts), ["containers.violation.volume_driver"]);
    facts.volumes.clear();
    assert_eq!(reasons(&facts), ["containers.violation.volume_unknown"]);

    let mut facts = known.clone();
    for network in &mut facts.networks {
        network.driver = "macvlan".to_owned();
    }
    assert_eq!(reasons(&facts), ["containers.violation.network_driver"]);

    let mut facts = known.clone();
    facts
        .real_paths
        .insert("/opt/app/data".to_owned(), "/etc".to_owned());
    assert_eq!(reasons(&facts), ["containers.violation.folder_link"]);
    facts.bounds.folders = vec![path("/opt/app")];
    assert_eq!(reasons(&facts), ["containers.violation.folder"]);
}

#[test]
fn numbers_are_separate_only_when_proven() {
    let (engine, mut inspect) = docker();
    let mut known = facts(&inspect);
    let shared = |inspect: &Value, facts: &_| classify(engine, inspect, None, facts).shared_ids;
    assert!(shared(&inspect, &known));
    known.remapped = Some(SEPARATE);
    assert!(!shared(&inspect, &known));
    set(&mut inspect, "/HostConfig/UsernsMode", json!("host"));
    let verdict = classify(engine, &inspect, None, &known);
    assert!(verdict.shared_ids);
    assert_eq!(verdict.reasons[0].key, "containers.violation.host_users");

    let own = read("podman-libpod/own-running.json");
    let known = facts(&own);
    let shared = |inspect: &Value| classify(Engine::PodmanLibpod, inspect, None, &known).shared_ids;
    assert!(!shared(&own));
    for maps in [
        json!(null),
        json!({ "UidMap": ["0:700000000:65536"] }),
        json!({ "UidMap": ["0:0:65536"], "GidMap": ["0:700000000:65536"] }),
        json!({ "UidMap": ["0:700000000:65536", "65536:1000:1"], "GidMap": ["0:700000000:65536"] }),
        json!({ "UidMap": ["0:968435455:2"], "GidMap": ["0:700000000:65536"] }),
        json!({ "UidMap": ["0:700000000:18446744073709551615"], "GidMap": ["0:700000000:1"] }),
    ] {
        let mut inspect = own.clone();
        set(&mut inspect, "/HostConfig/IDMappings", maps.clone());
        assert!(shared(&inspect), "{maps}");
    }
}
