use keel_containers_rules::kind::{Facts, Kind, classify};
use serde_json::{Value, json};

use super::{SEPARATE, Snapshot, docker, path, podman, remove, set, snapshot, violations};

fn check(mut one: Snapshot, cases: &[(&str, Value, &str)]) {
    let base = one.inspect.clone();
    for (pointer, value, wanted) in cases {
        one.inspect = base.clone();
        one.change(pointer, value.clone());
        let verdict = one.classify();
        let case = format!("{:?} {pointer} = {value}: {verdict:#?}", one.engine);
        if wanted.is_empty() {
            assert_eq!(verdict.kind, Kind::Foreign, "{case}");
        } else {
            assert_eq!(verdict.kind, Kind::Violator, "{case}");
            assert!(violations(&verdict).contains(wanted), "{case}");
        }
    }
}

fn bind(source: &str, writable: bool) -> Value {
    json!([{
        "Type": "bind", "Source": source, "Destination": "/data", "Mode": "", "RW": writable,
        "Propagation": "rprivate",
    }])
}

fn mode(mode: &str) -> Value {
    let mut mounts = bind("/srv/containers/a/data", true);
    mounts[0]["Mode"] = json!(mode);
    mounts
}

#[test]
fn docker_settings() {
    let masked = docker().inspect["HostConfig"]["MaskedPaths"].clone();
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
            ("/HostConfig/CapDrop", json!(["CHOWN", "KILL"]), ""),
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
            ("/Mounts", bind("/srv/containers/a/data", true), ""),
            (
                "/Mounts",
                bind("/srv/containers/linked/data", true),
                "folder_link",
            ),
            (
                "/Mounts",
                bind("/srv/containers/lost/data", true),
                "folder_link",
            ),
            ("/Mounts", mode("idmap"), ""),
            (
                "/Mounts",
                mode("idmap=uids=0-0-65536;gids=0-0-65536"),
                "mount_option",
            ),
            (
                "/HostConfig/CgroupParent",
                json!("web.slice"),
                "cgroup_parent",
            ),
            (
                "/HostConfig/CgroupParent",
                json!("docker/../init.scope"),
                "cgroup_parent",
            ),
            ("/HostConfig/CgroupParent", json!("system.slice"), ""),
            ("/HostConfig/GroupAdd", json!(["adm", "100"]), ""),
            ("/HostConfig/GroupAdd", json!(["adm", "00"]), "group"),
            ("/HostConfig/GroupAdd", json!(["root"]), "group"),
            ("/HostConfig/GroupAdd", json!([0]), "unknown"),
            ("/HostConfig/OomScoreAdj", json!(-900), ""),
            ("/HostConfig/Umask", json!(18), ""),
            (
                "/Storage",
                json!({ "RootFS": { "Snapshot": { "Name": "overlayfs" } } }),
                "",
            ),
            (
                "/NetworkSettings/Networks",
                json!({ "shop": { "NetworkID": "0".repeat(64) } }),
                "network_unknown",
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
            ("/OCIConfigPath", json!(""), "unseen"),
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
            (
                "/Config/CreateCommand",
                json!(["podman", "run", "--volume=/etc:/data:rw,O", "x"]),
                "created_with",
            ),
            (
                "/Config/CreateCommand",
                json!(["podman", "run", "-itv", "/etc:/data:O,upperdir=/x", "x"]),
                "created_with",
            ),
            (
                "/Config/CreateCommand",
                json!(["podman", "run", "-v", "O:/data", "x"]),
                "",
            ),
        ],
    );
}

#[test]
fn a_missing_part_of_the_answer_is_not_an_innocent_one() {
    for mut one in [docker(), podman()] {
        let base = one.inspect.clone();
        for pointer in [
            "/HostConfig",
            "/HostConfig/Privileged",
            "/HostConfig/PidMode",
            "/HostConfig/Devices",
            "/Mounts",
        ] {
            one.inspect = base.clone();
            remove(&mut one.inspect, pointer);
            let kind = one.classify().kind;
            assert_eq!(kind, Kind::Violator, "{:?} without {pointer}", one.engine);
        }
        for answer in [json!(null), json!([]), json!({})] {
            one.inspect = answer;
            assert_eq!(one.classify().kind, Kind::Violator);
        }
    }
}

#[test]
fn the_rest_of_the_server_counts() {
    let one = snapshot("docker/foreign-compose-1.51");
    let known = one.facts;
    let reasons = |facts: &Facts| {
        let verdict = classify(one.engine, &one.inspect, None, facts);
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
    let mut one = docker();
    assert!(one.classify().shared_ids);
    one.facts.remapped = Some(SEPARATE);
    assert!(!one.classify().shared_ids);
    set(&mut one.inspect, "/HostConfig/UsernsMode", json!("host"));
    let verdict = one.classify();
    assert!(verdict.shared_ids);
    assert_eq!(violations(&verdict)[0], "host_users");

    let mut one = snapshot("podman-libpod/own-root-running");
    assert!(!one.classify().shared_ids);
    let config = one.facts.oci.clone();
    set(
        one.facts.oci.as_mut().expect("a config"),
        "/linux/uidMappings/0/hostID",
        json!(1000),
    );
    assert!(one.classify().shared_ids, "the runtime was told otherwise");
    one.facts.oci = config;
    let own = one.inspect.clone();
    for maps in [
        json!(null),
        json!({ "UidMap": ["0:700000000:65536"] }),
        json!({ "UidMap": ["0:0:65536"], "GidMap": ["0:700000000:65536"] }),
        json!({ "UidMap": ["0:700000000:65536", "65536:1000:1"], "GidMap": ["0:700000000:65536"] }),
        json!({ "UidMap": ["0:968435455:2"], "GidMap": ["0:700000000:65536"] }),
        json!({ "UidMap": ["0:700000000:18446744073709551615"], "GidMap": ["0:700000000:1"] }),
    ] {
        one.inspect = own.clone();
        set(&mut one.inspect, "/HostConfig/IDMappings", maps.clone());
        assert!(one.classify().shared_ids, "{maps}");
    }
}
