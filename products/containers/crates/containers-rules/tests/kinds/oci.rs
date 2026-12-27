use keel_containers_rules::kind::Kind;
use serde_json::{Value, json};

use super::{podman, remove, set, snapshot, violations};

fn config(change: impl FnOnce(&mut Value)) -> (Kind, Vec<String>) {
    let mut one = podman();
    change(one.facts.oci.as_mut().expect("a config"));
    let verdict = one.classify();
    let reasons = violations(&verdict).into_iter().map(str::to_owned);
    (verdict.kind, reasons.collect())
}

#[test]
fn what_inspect_hides_is_found_in_the_config() {
    for (name, wanted) in [
        ("violator-api-device-rule", "device_rule"),
        ("violator-api-profile", "seccomp"),
        ("violator-api-seccomp", "seccomp"),
        ("violator-api-unmask", "unmasked"),
        ("violator-hooks", "hook"),
    ] {
        let verdict = snapshot(&format!("podman-libpod/{name}")).classify();
        assert_eq!(violations(&verdict), [wanted], "{name}");
    }
}

#[test]
fn every_part_of_the_config_is_checked() {
    let rules = |more: Value| json!([{ "allow": false, "access": "rwm" }, more]);
    let calls = |name: &str| json!([{ "names": ["read", name], "action": "SCMP_ACT_ALLOW" }]);
    let mount = |kind: &str, source: &str, target: &str, options: Value| json!({ "type": kind, "source": source, "destination": target, "options": options });
    let cases = [
        ("/linux/devices", json!([{ "path": "/dev/sda" }]), "device"),
        (
            "/linux/resources/devices",
            rules(json!({ "allow": true, "type": "b", "access": "r" })),
            "device_rule",
        ),
        ("/linux/resources/devices", json!([]), "device_rule"),
        (
            "/linux/resources/devices",
            json!([{ "allow": false, "type": "c", "access": "rwm" }]),
            "device_rule",
        ),
        (
            "/linux/resources/unified",
            json!({ "memory.high": "1" }),
            "cgroups",
        ),
        ("/hooks", json!({ "poststop": [{ "path": "/x" }] }), "hook"),
        (
            "/linux/sysctl",
            json!({ "kernel.core_pattern": "|/x" }),
            "sysctl",
        ),
        ("/linux/sysctl", json!({ "net.core.somaxconn": "1" }), ""),
        (
            "/linux/sysctl",
            json!({ "net.core.somaxconn": 1 }),
            "unseen",
        ),
        ("/linux/seccomp", json!({}), "seccomp"),
        ("/linux/seccomp/syscalls", json!([]), "seccomp"),
        ("/linux/seccomp/syscalls", calls("bpf"), "seccomp"),
        ("/linux/seccomp/syscalls", calls("write"), ""),
        (
            "/linux/seccomp/defaultAction",
            json!("SCMP_ACT_LOG"),
            "seccomp",
        ),
        ("/linux/seccomp/listenerPath", json!("/run/x"), "unseen"),
        ("/linux/maskedPaths", json!([]), "unmasked"),
        ("/linux/readonlyPaths", json!(["/proc/bus"]), "unmasked"),
        (
            "/process/capabilities/ambient",
            json!(["CAP_SYS_ADMIN"]),
            "capability",
        ),
        ("/process/capabilities/bounding", json!([7]), "unseen"),
        ("/process/apparmorProfile", json!("unconfined"), "apparmor"),
        (
            "/process/selinuxLabel",
            json!("system_u:system_r:spc_t:s0"),
            "security_option",
        ),
        (
            "/process/scheduler",
            json!({ "policy": "SCHED_FIFO" }),
            "unseen",
        ),
        (
            "/linux/namespaces/0",
            json!({ "type": "pid", "path": "/proc/1/ns/pid" }),
            "namespace",
        ),
        (
            "/linux/namespaces/1",
            json!({ "type": "network", "path": "/run/netns/mine" }),
            "namespace",
        ),
        ("/linux/namespaces/2", json!({ "type": "time" }), "host_ipc"),
        ("/linux/namespaces/2", json!({ "type": "time" }), "unseen"),
        ("/linux/namespaces", json!([]), "host_pid"),
        ("/linux/rootfsPropagation", json!("rshared"), "propagation"),
        ("/linux/rootfsPropagation", json!("private"), ""),
        (
            "/linux/cgroupsPath",
            json!("machine.slice:libpod:0"),
            "unseen",
        ),
        (
            "/mounts/0",
            mount("bind", "/etc", "/data", json!(["rprivate"])),
            "unlisted_mount",
        ),
        (
            "/mounts/0",
            mount("bind", "/etc/shadow", "/run/podman-init", json!(["bind"])),
            "unlisted_mount",
        ),
        (
            "/mounts/0",
            mount("tmpfs", "tmpfs", "/data", json!(["rslave"])),
            "propagation",
        ),
        (
            "/mounts/0",
            mount("tmpfs", "tmpfs", "/data", json!(["suid"])),
            "mount_option",
        ),
        (
            "/mounts/0",
            mount("overlay", "overlay", "/data", json!([])),
            "mount_type",
        ),
        (
            "/mounts/0",
            mount("sysfs", "sysfs", "/sys", json!(["nosuid", "rw"])),
            "unmasked",
        ),
        ("/mounts/0", json!({ "source": 7 }), "unseen"),
        (
            "/mounts/0/uidMappings",
            json!([{ "containerID": 0, "hostID": 0, "size": 1 }]),
            "unseen",
        ),
        (
            "/annotations",
            json!({ "run.oci.hooks": "x" }),
            "annotation",
        ),
        ("/vm", json!({ "kernel": { "path": "/x" } }), "unseen"),
    ];
    for (pointer, value, wanted) in cases {
        let (kind, reasons) = config(|config| set(config, pointer, value.clone()));
        let case = format!("{pointer} = {value}: {reasons:?}");
        match wanted {
            "" => assert_eq!(kind, Kind::Foreign, "{case}"),
            wanted => {
                assert_eq!(kind, Kind::Violator, "{case}");
                assert!(reasons.iter().any(|reason| reason == wanted), "{case}");
            }
        }
    }
    for pointer in [
        "/linux/cgroupsPath",
        "/linux/maskedPaths",
        "/linux/namespaces",
        "/linux/readonlyPaths",
        "/linux/resources",
        "/linux/seccomp",
        "/process/capabilities",
        "/linux",
    ] {
        let (kind, _) = config(|config| remove(config, pointer));
        assert_eq!(kind, Kind::Violator, "without {pointer}");
    }
    for broken in [json!(null), json!([]), json!("x"), json!({})] {
        let (kind, _) = config(|config| *config = broken.clone());
        assert_eq!(kind, Kind::Violator, "{broken}");
    }
}

#[test]
fn an_apparmor_profile_is_the_same_in_both_answers() {
    let mut one = podman();
    set(
        &mut one.inspect,
        "/AppArmorProfile",
        json!("containers-default-0.62.2"),
    );
    assert_eq!(violations(&one.classify()), ["apparmor"]);
    let config = one.facts.oci.as_mut().expect("a config");
    set(
        config,
        "/process/apparmorProfile",
        json!("containers-default-0.62.2"),
    );
    assert_eq!(one.classify().kind, Kind::Foreign);
}

#[test]
fn a_foreign_container_without_a_config_is_a_violator() {
    let mut one = podman();
    one.facts.oci = None;
    let verdict = one.classify();
    assert_eq!(verdict.kind, Kind::Violator);
    assert_eq!(violations(&verdict), ["unseen"]);
}
