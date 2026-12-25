mod support;

use keel_containers_rules::spec::Spec;
use proptest::prelude::*;
use serde_json::{Value, json};
use support::{DIGEST, full, full_policy, keys, policy, small, spec, with};

#[track_caller]
fn refused(field: &str, value: Value, expected: &[(&str, &str)]) {
    let refusals = spec(with(field, value)).check(&policy(json!({})));
    assert_eq!(keys(&refusals), expected);
}

fn places(value: &Value, path: &str, found: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            found.push(path.to_owned());
            for (name, inner) in fields {
                places(inner, &format!("{path}/{name}"), found);
            }
        }
        Value::Array(items) => {
            for (place, inner) in items.iter().enumerate() {
                places(inner, &format!("{path}/{place}"), found);
            }
        }
        _ => {}
    }
}

#[test]
fn a_whole_description_passes_and_is_written_as_it_was_read() {
    let read = spec(full());
    assert_eq!(read.check(&full_policy()), []);
    assert_eq!(spec(serde_json::to_value(&read).unwrap()), read);
    assert_eq!(spec(small()).check(&policy(json!({}))), []);
}

#[test]
fn an_unknown_field_is_refused_on_every_level() {
    let mut levels = Vec::new();
    places(&full(), "", &mut levels);
    assert_eq!(levels.len(), 22);
    for level in levels {
        let mut description = full();
        description.pointer_mut(&level).unwrap()["privileged"] = json!(true);
        let error = serde_json::from_value::<Spec>(description)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("unknown field `privileged`"),
            "{level}: {error}"
        );
    }
}

#[test]
fn a_wrong_value_never_reaches_the_error() {
    let wrong = [
        ("variables", json!("PASSWORD=hunter2")),
        ("variables", json!(["PASSWORD=hunter2"])),
        (
            "variables",
            json!([{ "name": "PASSWORD", "value": 1234567 }]),
        ),
        ("variables", json!([{ "name": "hunter2 ", "value": "" }])),
        ("command", json!("serve --password=hunter2")),
        ("command", json!([1234567])),
        ("memory", json!("hunter2, expected hunter2")),
    ];
    for (field, value) in wrong {
        let error = serde_json::from_value::<Spec>(with(field, value))
            .unwrap_err()
            .to_string();
        assert!(!error.contains("hunter2"), "{error}");
        assert!(!error.contains("1234567"), "{error}");
    }
    let printed = format!("{:?}", spec(full()));
    assert!(
        !printed.contains("a=b") && !printed.contains("wget"),
        "{printed}"
    );
}

#[test]
fn everything_wrong_is_said_at_once() {
    let mut description = with("memory", json!(1024));
    description["networks"] = json!([{ "name": "host" }]);
    description["capabilities"] = json!(["SYS_ADMIN"]);
    let refusals = spec(description).check(&policy(json!({})));
    assert_eq!(
        keys(&refusals),
        [
            ("network_reserved", "networks[0].name"),
            ("out_of_range", "memory"),
            ("capability_closed", "capabilities[0]"),
        ]
    );
    assert_eq!(
        serde_json::to_value(&refusals[1]).unwrap(),
        json!({
            "key": "containers.refusal.out_of_range",
            "field": "memory",
            "params": { "min": "6291456", "max": "8589934592" },
        })
    );
}

#[test]
fn a_network_of_the_server_cannot_be_named() {
    for name in ["host", "none", "default"] {
        refused(
            "networks",
            json!([{ "name": name }]),
            &[("network_reserved", "networks[0].name")],
        );
    }
    let port = json!([{ "server_port": 8080, "container_port": 80, "protocol": "tcp" }]);
    refused("ports", port, &[("ports_without_network", "ports")]);
}

#[test]
fn nothing_is_named_twice() {
    let twice = json!([{ "name": "A", "value": "1" }, { "name": "A", "value": "2" }]);
    refused("variables", twice, &[("repeated", "variables[1].name")]);
    let title = "org.opencontainers.image.title";
    let twice = json!([{ "name": title, "value": "1" }, { "name": title, "value": "2" }]);
    refused("labels", twice, &[("repeated", "labels[1].name")]);
    refused(
        "networks",
        json!([{ "name": "a", "aliases": ["b", "b"] }, { "name": "a" }]),
        &[
            ("repeated", "networks[1].name"),
            ("repeated", "networks[0].aliases[1]"),
        ],
    );
    refused(
        "capabilities",
        json!(["KILL", "CAP_KILL"]),
        &[("repeated", "capabilities[1]")],
    );

    let mut description = with("files", json!([{ "name": "a", "target": "/a" }]));
    description["secrets"] = json!([{ "name": "a", "target": "/b" }]);
    let refusals = spec(description).check(&policy(json!({})));
    assert_eq!(keys(&refusals), [("repeated", "secrets[0].name")]);

    let mut description = with("volumes", json!([{ "name": "a", "target": "/a" }]));
    description["tmpfs"] = json!([{ "target": "/a" }]);
    let refusals = spec(description).check(&policy(json!({})));
    assert_eq!(keys(&refusals), [("target_twice", "tmpfs[0].target")]);
}

#[test]
fn lists_and_limits_have_an_end() {
    let variables = |count: usize| {
        let one = |place| json!({ "name": format!("A{place}"), "value": "" });
        Value::from((0..count).map(one).collect::<Vec<_>>())
    };
    refused("variables", variables(256), &[]);
    refused("variables", variables(257), &[("too_many", "variables")]);
    let files = |count: usize| {
        let one = |place| json!({ "name": format!("a{place}"), "target": format!("/a{place}") });
        Value::from((0..count).map(one).collect::<Vec<_>>())
    };
    refused("files", files(65), &[("too_many", "files")]);
    refused("memory", json!(6 << 20), &[]);
    refused(
        "memory",
        json!((8_u64 << 30) + 1),
        &[("out_of_range", "memory")],
    );
    refused("memory", json!(u64::MAX), &[("out_of_range", "memory")]);
    refused(
        "tmpfs",
        json!([{ "target": "/a", "size": 0 }]),
        &[("out_of_range", "tmpfs[0].size")],
    );
    refused("cpu_millis", json!(9), &[("out_of_range", "cpu_millis")]);
    refused("processes", json!(0), &[("out_of_range", "processes")]);
    refused(
        "stop_grace_period",
        json!(3601),
        &[("out_of_range", "stop_grace_period")],
    );
}

#[test]
fn a_health_check_has_one_of_three_forms() {
    for test in [
        json!(["NONE"]),
        json!(["CMD", "a"]),
        json!(["CMD-SHELL", "a || b"]),
    ] {
        refused("health", json!({ "test": test }), &[]);
    }
    for test in [
        json!([]),
        json!(["CMD"]),
        json!(["CMD-SHELL", "a", "b"]),
        json!(["a"]),
    ] {
        refused(
            "health",
            json!({ "test": test }),
            &[("health_test", "health.test")],
        );
    }
    let often = json!({ "test": ["CMD", "a"], "interval": 0 });
    refused("health", often, &[("out_of_range", "health.interval")]);
}

#[test]
fn a_folder_has_to_be_named_by_the_policy() {
    let folder = json!([{ "source": { "folder": "app-data" }, "target": "/a" }]);
    refused(
        "folders",
        folder.clone(),
        &[("folder_unknown", "folders[0].source")],
    );
    assert_eq!(spec(with("folders", folder)).check(&full_policy()), []);
}

#[test]
fn capabilities_and_labels_come_from_the_policy() {
    refused("capabilities", json!(["CHOWN", "CAP_KILL"]), &[]);
    refused(
        "capabilities",
        json!(["NET_RAW"]),
        &[("capability_closed", "capabilities[0]")],
    );
    let asked = spec(with("capabilities", json!(["CAP_SETFCAP", "SYS_NICE"])));
    assert_eq!(
        keys(&asked.check(&full_policy())),
        [("capability_closed", "capabilities[1]")]
    );

    let label = |name: &str| json!([{ "name": name, "value": "" }]);
    for closed in [
        "edge-proxy.enable",
        "io.containers.autoupdate",
        "PODMAN_SYSTEMD_UNIT",
        "com.example.a",
    ] {
        refused(
            "labels",
            label(closed),
            &[("label_closed", "labels[0].name")],
        );
    }
    assert_eq!(
        spec(with("labels", label("com.example.a"))).check(&full_policy()),
        []
    );
}

#[test]
fn a_registry_on_this_server_is_refused_whatever_is_listed() {
    let image = |reference: &str| json!({ "reference": reference });
    for local in [
        "127.0.0.1:5000/a:1",
        "localhost:5000/a:1",
        "169.254.169.254/a:1",
        "0.0.0.0/a:1",
    ] {
        refused(
            "image",
            image(local),
            &[("registry_local", "image.reference")],
        );
    }
    let listed = policy(json!({ "registries": ["ghcr.io", "docker.io:443"] }));
    let check = |reference| spec(with("image", image(reference))).check(&listed);
    assert_eq!(check("ghcr.io/a/b:1"), []);
    for other in [
        "docker.io/a:1",
        "ghcr.io.example.com/a:1",
        "xghcr.io/a:1",
        "ghcr.io:5000/a:1",
    ] {
        assert_eq!(
            keys(&check(other)),
            [("registry_not_listed", "image.reference")]
        );
    }
    let two = json!({
        "reference": format!("docker.io/a@{DIGEST}"),
        "digest": format!("sha256:{}", "0".repeat(64)),
    });
    refused("image", two, &[("image_digest", "image.digest")]);
}

fn anything() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<String>().prop_map(Value::from),
        "[a-zA-Z0-9/:._-]{0,16}".prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map("(name|value|target|test|[a-z_]{1,8})", inner, 0..4)
                .prop_map(|fields| Value::Object(fields.into_iter().collect())),
        ]
    })
}

proptest! {
    #[test]
    fn no_description_breaks_the_reader(value in anything(), place in 0_usize..25) {
        let _ = serde_json::from_value::<Spec>(value.clone());
        let mut description = full();
        let field = description.as_object().unwrap().keys().nth(place).unwrap().clone();
        description[&field] = value;
        if let Ok(read) = serde_json::from_value::<Spec>(description) {
            let _ = read.check(&full_policy());
            prop_assert_eq!(spec(serde_json::to_value(&read).unwrap()), read);
        }
    }
}
