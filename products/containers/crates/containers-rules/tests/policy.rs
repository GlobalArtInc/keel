mod support;

use keel_containers_rules::policy::{
    EngineChoice, ExtraCapability, Policy, PolicyError, Registries, SharedIds, Span,
};
use proptest::prelude::*;
use serde_json::{Value, json};
use support::{parsed, policy};

const SHIPPED: &str = "
policy:
  products:
    containers:
      drop_in_prefix: keel-containers-
      classes:
        containers:
          engine: auto            # auto, docker, podman; both are there: a choice is required
          shared_ids: refuse      # accept: Docker without userns-remap, the panel is root then
          stacks: /srv/containers
          folders: {}             # app-data: /opt/app/data
          site_address: 127.0.0.1
          panel_addresses: []     # on a remote server: the private address of the panel
          memory_max: 8GiB
          min_free: 10GiB
          id_range: { from: 700000000, to: 968435455 }
          site_users: { from: 100000, to: 165535 }   # the uid_range of the policy
          registries: any
          labels: []
          trusted_networks: []
          allow: []               # cap:NET_RAW, cap:SETFCAP
";

fn shipped() -> Value {
    let file: Value = serde_yaml_ng::from_str(SHIPPED).unwrap();
    file["policy"]["products"]["containers"]["classes"]["containers"].clone()
}

#[track_caller]
fn refused(field: &str, values: &[Value]) {
    for value in values {
        let outcome = parsed(json!({ field: value }));
        assert!(outcome.is_err(), "{field}: {value} is accepted");
        let error = outcome.unwrap_err().to_string();
        assert!(error.starts_with(field), "{error:?} does not name {field}");
    }
}

#[test]
fn the_section_as_shipped_is_what_an_empty_one_means() {
    let policy = Policy::parse(&shipped()).unwrap();
    assert_eq!(policy, parsed(json!({})).unwrap());
    assert_eq!(policy.engine(), EngineChoice::Auto);
    assert_eq!(policy.shared_ids(), SharedIds::Refuse);
    assert_eq!(policy.stacks(), "/srv/containers");
    assert_eq!(policy.site_address().to_string(), "127.0.0.1");
    assert_eq!(policy.memory_max(), 8 << 30);
    assert_eq!(policy.min_free(), 10 << 30);
    assert_eq!(policy.id_range().slots(), 4096);
    assert_eq!(policy.registries(), &Registries::Any);
    assert!(policy.folders().is_empty() && policy.allow().is_empty());
}

#[test]
fn every_field_is_read() {
    let policy = policy(json!({
        "engine": "docker",
        "shared_ids": "accept",
        "stacks": "/srv/stacks",
        "folders": { "app-data": "/opt/app/data" },
        "site_address": "fd00::5",
        "panel_addresses": ["fd00::1", "100.64.0.1"],
        "memory_max": "512MiB",
        "min_free": "1TiB",
        "id_range": { "from": 1048576, "to": 1179647 },
        "registries": ["ghcr.io", "registry.example.com:5000"],
        "labels": ["edge-proxy.", "io.example."],
        "trusted_networks": ["proxy"],
        "allow": ["cap:SETFCAP", "cap:NET_RAW", "cap:AUDIT_WRITE", "cap:IPC_LOCK", "cap:SYS_NICE"],
    }));
    assert_eq!(policy.engine(), EngineChoice::Docker);
    assert_eq!(policy.shared_ids(), SharedIds::Accept);
    assert_eq!(
        policy.folders().values().collect::<Vec<_>>(),
        ["/opt/app/data"]
    );
    assert_eq!(policy.panel_addresses().len(), 2);
    assert_eq!(policy.memory_max(), 512 << 20);
    assert_eq!(policy.min_free(), 1 << 40);
    assert_eq!(policy.id_range().slots(), 2);
    assert_eq!(policy.labels().len(), 2);
    assert_eq!(policy.trusted_networks().len(), 1);
    assert_eq!(policy.allow().len(), 5);
    assert!(policy.allow().contains(&ExtraCapability::Setfcap));
}

#[test]
fn the_user_numbers_of_the_sites_have_to_be_named() {
    let policy = Policy::parse(&shipped()).unwrap();
    assert_eq!(policy.site_users(), Span::new(100_000, 165_535).unwrap());
    assert_eq!(
        Policy::parse(&json!({ "engine": "podman" })),
        Err(PolicyError::Missing("site_users"))
    );
    let whole = |from: u32, to: u32| json!({ "from": from, "to": to });
    refused(
        "site_users",
        &[
            json!(null),
            json!({ "from": 100_000 }),
            whole(0, 10),
            whole(20, 10),
            whole(20, u32::MAX),
        ],
    );
    assert!(parsed(json!({ "site_users": whole(1, 1) })).is_ok());
}

#[test]
fn an_unknown_field_is_refused_by_its_name() {
    assert_eq!(
        parsed(json!({ "share_ids": "accept" })),
        Err(PolicyError::UnknownField("share_ids".to_owned()))
    );
    assert_eq!(
        parsed(json!({ "id_range": { "from": 700000000, "till": 968435455 } })),
        Err(PolicyError::UnknownField("id_range.till".to_owned()))
    );
    for section in [json!(null), json!([]), json!("any")] {
        assert_eq!(Policy::parse(&section), Err(PolicyError::NotAMap));
    }
}

#[test]
fn a_folder_of_the_system_is_never_given_out() {
    let closed = [
        "/",
        "/etc",
        "/etc/x",
        "/boot",
        "/dev/shm",
        "/proc",
        "/sys",
        "/run",
        "/run/user",
        "/var/run",
        "/usr/local",
        "/lib/systemd",
        "/root",
        "/home/alice",
        "/opt/keel/data",
        "/opt/containerd",
        "/var/lib/keel",
        "/var/lib/keel-containers/files",
        "/var/lib/docker/volumes",
        "/var/lib/containers",
        "/var/lib/containerd",
        "/var",
        "/var/lib",
        "/opt",
        "relative",
        "",
        "/a/../etc",
        "/a//b",
        "/a/",
        "/a\nb",
    ];
    refused("stacks", &closed.map(|path| json!(path)));
    refused("folders", &closed.map(|path| json!({ "x": path })));
    refused(
        "folders",
        &[json!([]), json!({ "../x": "/opt/app" }), json!({ "x": 1 })],
    );
    let open = [
        "/opt/app/data",
        "/srv/data",
        "/etcetera",
        "/var/www",
        "/var/lib/keeper",
    ];
    for path in open {
        assert!(
            parsed(json!({ "folders": { "x": path } })).is_ok(),
            "{path}"
        );
    }
}

#[test]
fn a_folder_of_a_stack_is_not_given_out_by_name() {
    for path in ["/srv", "/srv/containers", "/srv/containers/shop"] {
        assert!(matches!(
            parsed(json!({ "folders": { "x": path } })),
            Err(PolicyError::FolderOfStacks { .. })
        ));
    }
    assert!(parsed(json!({ "folders": { "x": "/srv/containers-old" } })).is_ok());
}

#[test]
fn a_folder_is_not_given_out_inside_another() {
    for (outer, inner) in [
        ("/opt/app/x", "/opt/app/x/data"),
        ("/opt/app/x", "/opt/app/x/a/b"),
        ("/opt/app/x", "/opt/app/x"),
    ] {
        for (first, second) in [(outer, inner), (inner, outer)] {
            let folders = json!({ "folders": { "a": first, "b": second } });
            let error = parsed(folders).unwrap_err();
            assert!(
                matches!(error, PolicyError::NestedFolders { .. }),
                "{error}"
            );
            let error = error.to_string();
            for told in ["folders.a", "folders.b", outer, inner] {
                assert!(error.contains(told), "{error}");
            }
        }
    }
    let beside = json!({ "folders": { "a": "/opt/app/x", "b": "/opt/app/x-data" } });
    assert!(parsed(beside).is_ok());
}

#[test]
fn only_private_addresses_carry_what_the_panel_forwards() {
    let public = [
        "0.0.0.0",
        "::",
        "8.8.8.8",
        "172.32.0.1",
        "100.128.0.1",
        "169.254.1.1",
        "2001:db8::1",
        "fe80::1",
        "::ffff:10.0.0.1",
        "10.0.0.0/8",
        "010.0.0.1",
        "localhost",
        "",
    ];
    refused("site_address", &public.map(|address| json!(address)));
    refused("panel_addresses", &public.map(|address| json!([address])));
    refused(
        "panel_addresses",
        &[json!("10.0.0.1"), json!(["127.0.0.1"])],
    );
    for address in [
        "127.0.0.1",
        "::1",
        "10.0.0.1",
        "172.31.0.1",
        "192.168.1.1",
        "100.127.0.1",
        "fd00::1",
    ] {
        assert!(
            parsed(json!({ "site_address": address })).is_ok(),
            "{address}"
        );
    }
}

#[test]
fn a_size_is_whole_and_has_a_unit() {
    let wrong = [
        "",
        "8",
        "8GB",
        "8 GiB",
        "0GiB",
        "-1GiB",
        "1.5GiB",
        "GiB",
        "8gib",
        "08GiB",
        "99999999TiB",
    ];
    refused("memory_max", &wrong.map(|size| json!(size)));
    refused("min_free", &[json!(8), json!(null)]);
}

#[test]
fn a_range_of_ids_is_whole_and_away_from_the_accounts() {
    let ranges = [
        (700_000_000, 968_435_454),
        (0, 65_535),
        (65_535, 131_070),
        (131_071, 65_536),
    ];
    refused(
        "id_range",
        &ranges.map(|(from, to)| json!({ "from": from, "to": to })),
    );
    refused(
        "id_range",
        &[
            json!({ "from": 65_536 }),
            json!({ "from": 4_294_901_760_u32, "to": 4_294_967_295_u32 }),
            json!({ "from": -1, "to": 65_534 }),
            json!({ "from": "700000000", "to": 968_435_455 }),
        ],
    );
    let range = policy(json!({ "id_range": { "from": 131_072, "to": 262_143 } })).id_range();
    assert_eq!(range.slot(1).unwrap().first(), 196_608);
    assert_eq!(range.slot(2), None);
    assert_eq!(range.recorded(196_608), range.slot(1));
    for elsewhere in [0, 131_071, 131_073, 262_144] {
        assert_eq!(range.recorded(elsewhere), None);
    }
}

#[test]
fn a_range_of_ids_meets_nobody_elses() {
    let range = policy(json!({ "id_range": { "from": 131_072, "to": 262_143 } })).id_range();
    let span = |from, to| Span::new(from, to).unwrap();
    assert_eq!(
        range.overlap(&[span(100_000, 131_071), span(262_144, 300_000)]),
        None
    );
    for taken in [
        span(262_143, 262_143),
        span(100_000, 131_072),
        span(0, 400_000),
        span(200_000, 200_001),
    ] {
        assert_eq!(range.overlap(&[span(0, 1), taken]), Some(taken));
    }
    assert_eq!(Span::new(2, 1), None);
    assert_eq!(Span::counted(100_000, 65_536), Some(span(100_000, 165_535)));
    assert_eq!(Span::counted(1, 0), None);
    assert_eq!(Span::counted(u32::MAX, 2), None);
}

#[test]
fn a_registry_on_this_server_is_never_listed() {
    let local = [
        "localhost:5000",
        "127.0.0.1:5000",
        "127.9.9.9",
        "169.254.169.254",
        "0.0.0.0:80",
        "a.localhost",
    ];
    refused("registries", &local.map(|registry| json!([registry])));
    refused(
        "registries",
        &[
            json!("docker.io"),
            json!(["any"]),
            json!(["https://ghcr.io"]),
            json!({}),
        ],
    );
}

#[test]
fn labels_the_engine_acts_on_stay_closed() {
    let closed = [
        "",
        "i",
        "io.",
        "io.containers",
        "io.containers.",
        "io.containers.autoupdate",
        "P",
        "PODMAN_SYSTEMD_UNIT",
        "PODMAN_SYSTEMD_UNIT_X",
    ];
    refused("labels", &closed.map(|label| json!([label])));
}

#[test]
fn only_the_five_capabilities_are_allowed() {
    let closed = [
        "cap:SYS_ADMIN",
        "cap:NET_ADMIN",
        "cap:MKNOD",
        "cap:ALL",
        "cap:",
        "SETFCAP",
        "cap:setfcap",
        "privileged",
    ];
    refused("allow", &closed.map(|name| json!([name])));
    refused(
        "trusted_networks",
        &[
            json!(["host"]),
            json!(["none"]),
            json!(["default"]),
            json!(["a b"]),
        ],
    );
    refused("engine", &[json!("containerd"), json!(true)]);
    refused("shared_ids", &[json!("yes"), json!(true), json!(null)]);
}

#[test]
fn root_may_trust_the_default_networks_of_the_engines() {
    let policy = policy(json!({ "trusted_networks": ["bridge", "podman"] }));
    let trusted = policy.trusted_networks().iter().map(|name| name.as_str());
    assert_eq!(trusted.collect::<Vec<_>>(), ["bridge", "podman"]);
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        any::<String>().prop_map(Value::from),
        "[a-z/:.0-9]{0,12}".prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map("(from|to|[a-z-]{1,6})", inner, 0..4)
                .prop_map(|fields| Value::Object(fields.into_iter().collect())),
        ]
    })
}

proptest! {
    #[test]
    fn no_section_breaks_the_reader(value in json_value(), place in 0_usize..14) {
        let _ = Policy::parse(&value);
        let mut section = shipped();
        let field = section.as_object().unwrap().keys().nth(place).unwrap().clone();
        section[&field] = value;
        let _ = Policy::parse(&section);
    }
}
