mod support;

use std::collections::BTreeMap;

use keel_containers_rules::body::{self, Assigned, NoIds, Prepared, StoredFile};
use keel_containers_rules::names::{Digest, FileName, Name, NetworkId, OperationId};
use keel_containers_rules::policy::Policy;
use keel_containers_rules::spec::CAPABILITIES;
use serde_json::{Value, json};
use support::{DIGEST, OPERATION, full, full_policy, keys, policy, small, spec, with};

fn stored(name: &str) -> StoredFile {
    StoredFile::new(
        FileName::new(name).unwrap(),
        "shop",
        &Digest::of(name.as_bytes()),
    )
    .unwrap()
}

fn assigned(policy: &Policy) -> Assigned {
    Assigned {
        operation: OperationId::new(OPERATION).unwrap(),
        ids: policy.id_range().slot(7),
        image: Digest::new(DIGEST).unwrap(),
        image_user: String::new(),
        image_labels: vec![
            "scheduler.enabled".to_owned(),
            "io.containers.autoupdate".to_owned(),
            "org.opencontainers.image.title".to_owned(),
            "org.opencontainers.image.version".to_owned(),
            "com.example.kept".to_owned(),
        ],
        files: vec![stored("config.json"), stored("db-password")],
        networks: known(&[("shop_default", "3a"), ("proxy", "c4")]),
    }
}

fn known(networks: &[(&str, &str)]) -> BTreeMap<Name, NetworkId> {
    networks
        .iter()
        .map(|(name, pair)| {
            let id = NetworkId::new(pair.repeat(32)).unwrap();
            (Name::new(*name).unwrap(), id)
        })
        .collect()
}

fn prepared(description: Value, policy: &Policy) -> Prepared {
    Prepared::new(spec(description), policy, assigned(policy)).expect("nothing is refused")
}

#[test]
fn the_whole_description_reaches_docker() {
    let prepared = prepared(full(), &full_policy());
    insta::assert_json_snapshot!("docker_full", body::docker(&prepared));
}

#[test]
fn the_whole_description_reaches_podman() {
    let prepared = prepared(full(), &full_policy());
    insta::assert_json_snapshot!("podman_full", body::podman(&prepared).unwrap());
}

#[test]
fn the_smallest_description_gets_nothing_it_did_not_ask_for() {
    let prepared = prepared(small(), &policy(json!({})));
    insta::assert_json_snapshot!("docker_small", body::docker(&prepared));
    insta::assert_json_snapshot!("podman_small", body::podman(&prepared).unwrap());
}

fn granted(description: Value, image_user: &str) -> Value {
    let policy = full_policy();
    let assigned = Assigned {
        image_user: image_user.to_owned(),
        ..assigned(&policy)
    };
    let prepared = Prepared::new(spec(description), &policy, assigned).unwrap();
    let docker = body::docker(&prepared);
    let podman = body::podman(&prepared).unwrap();
    assert_eq!(docker["HostConfig"]["CapDrop"], json!(["ALL"]));
    assert_eq!(podman["cap_drop"], json!(["ALL"]));
    assert_eq!(docker["HostConfig"]["CapAdd"], podman["cap_add"]);
    podman["cap_add"].clone()
}

#[test]
fn only_root_is_given_all_ten_without_asking() {
    for root in ["", "0", "root", "0:0", "root:staff", ":1000"] {
        assert_eq!(granted(small(), root), json!(CAPABILITIES), "{root:?}");
    }
    for other in ["nginx", "1000", "1000:0", "nginx:root", "rooty", "00"] {
        assert_eq!(
            granted(small(), other),
            json!(["NET_BIND_SERVICE"]),
            "{other:?}"
        );
    }
    assert_eq!(
        granted(with("user", json!("1000:0")), "root"),
        json!(["NET_BIND_SERVICE"])
    );
    assert_eq!(
        granted(with("user", json!("0:1000")), "nginx"),
        json!(CAPABILITIES)
    );
    let asked = with("capabilities", json!(["CAP_NET_RAW", "CHOWN"]));
    assert_eq!(
        granted(asked, "nginx"),
        json!(["CHOWN", "NET_BIND_SERVICE", "NET_RAW"])
    );
}

#[test]
fn a_dropped_capability_leaves_the_ten() {
    let dropped = with("cap_drop", json!(["CAP_SETUID", "CHOWN"]));
    let left: Vec<_> = CAPABILITIES
        .into_iter()
        .filter(|name| !["SETUID", "CHOWN"].contains(name))
        .collect();
    assert_eq!(granted(dropped, ""), json!(left));
    assert_eq!(
        granted(with("cap_drop", json!(CAPABILITIES)), ""),
        json!([])
    );
    let unbound = with("cap_drop", json!(["NET_BIND_SERVICE"]));
    assert_eq!(granted(unbound, "nginx"), json!([]));
}

fn has(body: &Value, expected: Value) {
    for (field, value) in expected.as_object().unwrap() {
        assert_eq!(&body[field], value, "{field}");
    }
}

fn has_none(body: &Value, fields: &[&str]) {
    for field in fields {
        assert!(body.get(*field).is_none(), "{field}");
    }
}

#[test]
fn docker_never_gets_less_than_the_least_protection() {
    for (description, policy, network) in [
        (small(), policy(json!({})), "none".to_owned()),
        (full(), full_policy(), "3a".repeat(32)),
    ] {
        let host = &body::docker(&prepared(description, &policy))["HostConfig"];
        assert_eq!(host["NetworkMode"], json!(network));
        has(
            host,
            json!({
                "Privileged": false,
                "CapDrop": ["ALL"],
                "SecurityOpt": ["no-new-privileges"],
                "PidMode": "",
                "UTSMode": "",
                "UsernsMode": "",
                "IpcMode": "private",
                "CgroupnsMode": "private",
                "CgroupParent": "keel-containers.slice",
                "RestartPolicy": { "Name": "no" },
                "PublishAllPorts": false,
                "LogConfig": {
                    "Type": "json-file",
                    "Config": { "max-size": "10m", "max-file": "3" },
                },
            }),
        );
        has_none(
            host,
            &[
                "Binds",
                "Cgroup",
                "ContainerIDFile",
                "DeviceCgroupRules",
                "DeviceRequests",
                "Devices",
                "ExtraHosts",
                "GroupAdd",
                "Links",
                "MaskedPaths",
                "OomKillDisable",
                "OomScoreAdj",
                "ReadonlyPaths",
                "Runtime",
                "StorageOpt",
                "Sysctls",
                "VolumeDriver",
                "VolumesFrom",
            ],
        );
    }
}

#[test]
fn podman_never_gets_less_than_the_least_protection() {
    for (description, policy, network) in [
        (small(), policy(json!({})), "none"),
        (full(), full_policy(), "bridge"),
    ] {
        let body = body::podman(&prepared(description, &policy)).unwrap();
        let private = json!({ "nsmode": "private" });
        let own = json!([{ "container_id": 0, "host_id": 700_458_752, "size": 65_536 }]);
        has(
            &body,
            json!({
                "privileged": false,
                "cap_drop": ["ALL"],
                "no_new_privileges": true,
                "systemd": "false",
                "userns": private,
                "pidns": private,
                "ipcns": private,
                "utsns": private,
                "cgroupns": private,
                "idmappings": {
                    "HostUIDMapping": false,
                    "HostGIDMapping": false,
                    "UIDMap": own,
                    "GIDMap": own,
                    "AutoUserNs": false,
                },
                "cgroup_parent": "keel-containers.slice",
                "restart_policy": "no",
                "publish_image_ports": false,
                "env_host": false,
                "httpproxy": false,
                "netns": { "nsmode": network },
                "log_configuration": { "driver": "k8s-file", "size": 31_457_280 },
            }),
        );
        has_none(
            &body,
            &[
                "annotations",
                "apparmor_profile",
                "cgroups_mode",
                "device_cgroup_rule",
                "devices",
                "devices_from",
                "groups",
                "host_device_list",
                "hostadd",
                "hostusers",
                "mask",
                "oci_runtime",
                "oom_score_adj",
                "overlay_volumes",
                "pod",
                "procfs_opts",
                "raw_image_name",
                "rootfs",
                "seccomp_policy",
                "seccomp_profile_path",
                "selinux_opts",
                "sysctl",
                "unmask",
                "volumes_from",
            ],
        );
    }
}

#[test]
fn every_mount_of_docker_is_closed() {
    let body = body::docker(&prepared(full(), &full_policy()));
    let volume = |source: &str, target: &str, read_only: bool| {
        json!({
            "Type": "volume",
            "Source": source,
            "Target": target,
            "ReadOnly": read_only,
            "VolumeOptions": { "DriverConfig": { "Name": "local" } },
        })
    };
    let bind = |source: &str, target: &str, read_only: bool| {
        json!({
            "Type": "bind",
            "Source": source,
            "Target": target,
            "ReadOnly": read_only,
            "BindOptions": {
                "Propagation": "rprivate",
                "NonRecursive": true,
                "CreateMountpoint": false,
            },
        })
    };
    let (config, password) = (stored("config.json"), stored("db-password"));
    assert_eq!(
        body["HostConfig"]["Mounts"],
        json!([
            volume("magazine-content", "/var/lib/ghost/content", false),
            volume("Shared_Media", "/media", true),
            bind("/srv/containers/shop/data", "/data", false),
            bind("/opt/app/data", "/app-data", true),
            bind(config.path(), "/var/lib/ghost/config.production.json", true),
            bind(password.path(), "/run/secrets/db-password", true),
            { "Type": "tmpfs", "Target": "/tmp", "TmpfsOptions": { "SizeBytes": 67_108_864 } },
            { "Type": "tmpfs", "Target": "/run" },
        ])
    );
}

#[test]
fn every_mount_of_podman_is_closed() {
    let body = body::podman(&prepared(full(), &full_policy())).unwrap();
    let mapped = |access: &str| json!([access, "bind", "rprivate", "nosuid", "nodev", "idmap"]);
    let file = json!(["ro", "bind", "rprivate", "nosuid", "nodev"]);
    let bind = |source: &str, target: &str, options: &Value| json!({ "type": "bind", "source": source, "destination": target, "options": options });
    let tmpfs = |target: &str, options: Value| json!({ "type": "tmpfs", "source": "tmpfs", "destination": target, "options": options });
    let (config, password) = (stored("config.json"), stored("db-password"));
    assert_eq!(body["image_volume_mode"], json!("anonymous"));
    assert_eq!(
        body["volumes"],
        json!([
            {
                "Name": "magazine-content",
                "Dest": "/var/lib/ghost/content",
                "Options": mapped("rw"),
            },
            { "Name": "Shared_Media", "Dest": "/media", "Options": mapped("ro") },
        ])
    );
    let size = "size=67108864";
    assert_eq!(
        body["mounts"],
        json!([
            bind("/srv/containers/shop/data", "/data", &mapped("rw")),
            bind("/opt/app/data", "/app-data", &mapped("ro")),
            bind(
                config.path(),
                "/var/lib/ghost/config.production.json",
                &file
            ),
            bind(password.path(), "/run/secrets/db-password", &file),
            tmpfs(
                "/tmp",
                json!(["rw", "rprivate", "nosuid", "nodev", "noexec", size])
            ),
            tmpfs(
                "/run",
                json!(["rw", "rprivate", "nosuid", "nodev", "noexec"])
            ),
        ])
    );
}

#[test]
fn a_container_without_a_limit_of_processes_gets_one() {
    let prepared = prepared(small(), &policy(json!({})));
    let docker = body::docker(&prepared);
    let podman = body::podman(&prepared).unwrap();
    assert_eq!(docker["HostConfig"]["PidsLimit"], json!(2048));
    assert_eq!(podman["resource_limits"]["pids"], json!({ "limit": 2048 }));
}

#[test]
fn a_network_is_known_by_its_whole_name_only() {
    let policy = policy(json!({}));
    let join = |name: &str| {
        let networks = known(&[("victim", "3a"), ("db", "c4")]);
        let assigned = Assigned {
            networks,
            ..assigned(&policy)
        };
        let description = with("networks", json!([{ "name": name }]));
        Prepared::new(spec(description), &policy, assigned)
    };
    for other in ["3", "3a3a3a3a3a3a", "vic", "victim2"] {
        let refusals = join(other).unwrap_err();
        assert_eq!(
            keys(&refusals),
            [("network_missing", "networks[0].name")],
            "{other}"
        );
    }
    let joined = join("db").unwrap();
    let id = "c4".repeat(32);
    let docker = body::docker(&joined);
    assert_eq!(docker["HostConfig"]["NetworkMode"], json!(id));
    assert_eq!(
        docker["NetworkingConfig"]["EndpointsConfig"],
        json!({ &id: { "Aliases": [] } })
    );
    assert_eq!(
        body::podman(&joined).unwrap()["Networks"],
        json!({ &id: { "aliases": [], "interface_name": "" } })
    );
}

#[test]
fn the_engine_never_restarts_a_container_by_itself() {
    for restart in ["no", "on-failure", "always"] {
        let prepared = prepared(with("restart", json!(restart)), &policy(json!({})));
        assert_eq!(
            body::docker(&prepared)["HostConfig"]["RestartPolicy"],
            json!({ "Name": "no" })
        );
        assert_eq!(
            body::podman(&prepared).unwrap()["restart_policy"],
            json!("no")
        );
    }
}

#[test]
fn a_switched_off_health_check_carries_nothing_else() {
    let off = with("health", json!({ "test": ["NONE"], "interval": 5 }));
    let prepared = prepared(off, &policy(json!({})));
    assert_eq!(
        body::docker(&prepared)["Healthcheck"],
        json!({ "Test": ["NONE"] })
    );
}

#[test]
fn podman_gets_no_container_without_its_own_ids() {
    let policy = policy(json!({}));
    let without = Assigned {
        ids: None,
        ..assigned(&policy)
    };
    let prepared = Prepared::new(spec(small()), &policy, without).unwrap();
    assert_eq!(body::podman(&prepared), Err(NoIds));
}

#[test]
fn what_is_refused_never_becomes_a_body() {
    let policy = policy(json!({}));
    let refused = |description, assigned| {
        let refusals = Prepared::new(spec(description), &policy, assigned).unwrap_err();
        keys(&refusals)
            .into_iter()
            .map(|(key, _)| key.to_owned())
            .collect::<Vec<_>>()
    };
    let host = with("networks", json!([{ "name": "host" }]));
    assert_eq!(
        refused(host, assigned(&policy)),
        ["network_reserved", "network_missing"]
    );

    let other = Assigned {
        image: Digest::of(b"other"),
        ..assigned(&policy)
    };
    let pinned = with(
        "image",
        json!({ "reference": "docker.io/library/ghost:6", "digest": DIGEST }),
    );
    assert_eq!(refused(pinned, other.clone()), ["image_digest"]);
    let pinned = with(
        "image",
        json!({ "reference": format!("docker.io/library/ghost@{DIGEST}") }),
    );
    assert_eq!(refused(pinned, other), ["image_digest"]);

    let file = with(
        "files",
        json!([{ "name": "nobody-put-it", "target": "/a" }]),
    );
    assert_eq!(refused(file, assigned(&policy)), ["file_missing"]);
}

#[test]
fn a_file_lies_under_its_owner_and_its_hash() {
    let file = stored("config.json");
    let hash = Digest::of(b"config.json");
    assert_eq!(
        file.path(),
        format!("/var/lib/keel-containers/files/shop/{}", hash.hex())
    );
    for owner in ["", ".", "..", "a/b", "../x", "a\0", &"a".repeat(65)] {
        assert!(
            StoredFile::new(FileName::new("a").unwrap(), owner, &hash).is_err(),
            "{owner:?}"
        );
    }
}
