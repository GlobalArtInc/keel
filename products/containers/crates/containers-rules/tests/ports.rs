mod support;

use keel_containers_rules::images::{label_is_open, without_tls};
use keel_containers_rules::names::ImageRef;
use keel_containers_rules::policy::Policy;
use keel_containers_rules::ports::{Port, Protocol, Published, Taken, table, taken};
use serde_json::{Value, json};
use support::{keys, policy, spec, with};

fn port(value: Value) -> Port {
    serde_json::from_value(value).unwrap()
}

fn on(address: Option<&str>, number: u16) -> Port {
    port(json!({
        "address": address,
        "server_port": number,
        "container_port": 80,
        "protocol": "tcp",
    }))
}

fn refusals(ports: &[Port], policy: &Policy) -> Vec<(String, String)> {
    let mut description = with("networks", json!([{ "name": "shop" }]));
    description["ports"] = json!(ports);
    keys(&spec(description).check(policy))
        .into_iter()
        .map(|(key, field)| (key.to_owned(), field.to_owned()))
        .collect()
}

fn remote() -> Policy {
    policy(json!({
        "site_address": "10.20.0.5",
        "panel_addresses": ["10.20.0.2", "10.20.0.1"],
    }))
}

fn one(key: &str, field: &str) -> Vec<(String, String)> {
    vec![(key.to_owned(), field.to_owned())]
}

#[test]
fn a_port_of_the_server_itself_is_never_given_out() {
    let local = policy(json!({}));
    for closed in [
        1, 22, 25, 53, 80, 443, 1023, 1500, 1501, 1502, 2375, 2376, 5432,
    ] {
        assert_eq!(
            refusals(&[on(None, closed)], &local),
            one("port_closed", "ports[0].server_port")
        );
    }
    assert_eq!(refusals(&[on(None, 1024), on(None, 1503)], &local), []);
    assert!(
        serde_json::from_value::<Port>(json!({
            "server_port": 0, "container_port": 80, "protocol": "tcp",
        }))
        .is_err()
    );
}

#[test]
fn a_port_is_bound_to_one_real_address() {
    let local = policy(json!({}));
    for address in [
        "0.0.0.0",
        "::",
        "::ffff:0.0.0.0",
        "::ffff:10.0.0.1",
        "224.0.0.1",
        "255.255.255.255",
        "169.254.1.1",
        "fe80::1",
        "ff02::1",
    ] {
        assert_eq!(
            refusals(&[on(Some(address), 8080)], &local),
            one("port_address", "ports[0].address"),
            "{address}"
        );
    }
    for address in ["127.0.0.1", "203.0.113.7", "2001:db8::7"] {
        assert_eq!(
            refusals(&[on(Some(address), 8080)], &local),
            [],
            "{address}"
        );
    }
    assert_eq!(
        refusals(&[on(None, 8080), on(Some("127.0.0.1"), 8080)], &local),
        one("port_twice", "ports[1].server_port")
    );
}

#[test]
fn nothing_is_published_for_a_panel_nobody_named() {
    let nobody = policy(json!({ "site_address": "10.20.0.5" }));
    let other_family = policy(json!({
        "site_address": "10.20.0.5",
        "panel_addresses": ["fd00::1"],
    }));
    for policy in [nobody, other_family] {
        for address in [None, Some("10.20.0.5")] {
            assert_eq!(
                refusals(&[on(address, 8080)], &policy),
                one("port_without_panel", "ports[0].address")
            );
        }
    }
    assert_eq!(refusals(&[on(None, 8080)], &remote()), []);
}

#[test]
fn a_port_somebody_holds_is_refused() {
    let local = policy(json!({}));
    let ports = [8080, 3306, 5432].map(|number| on(None, number).published(&local));
    let held = |port, protocol| Taken { port, protocol };
    let found = taken(&ports, &[3306], &[held(8080, Protocol::Udp)]);
    assert_eq!(
        keys(&found),
        [
            ("port_closed", "ports[1].server_port"),
            ("port_closed", "ports[2].server_port")
        ]
    );
    let found = taken(&ports[..1], &[], &[held(8080, Protocol::Tcp)]);
    assert_eq!(keys(&found), [("port_taken", "ports[0].server_port")]);
}

#[test]
fn the_table_closes_the_site_address_on_both_ways_in() {
    let remote = remote();
    let mut published: Vec<Published> = [
        on(None, 9000),
        on(Some("10.20.0.5"), 8080),
        on(Some("203.0.113.7"), 8443),
        on(Some("127.0.0.1"), 8081),
    ]
    .iter()
    .map(|port| port.published(&remote))
    .collect();
    published.push(Published {
        protocol: Protocol::Udp,
        ..published[0]
    });
    published.push(published[0]);
    insta::assert_snapshot!("table_remote", table(&published, &remote));
}

#[test]
fn the_table_of_a_local_server_closes_only_the_loopback() {
    let local = policy(json!({}));
    let published =
        [on(None, 8080), on(Some("203.0.113.7"), 8443)].map(|port| port.published(&local));
    insta::assert_snapshot!("table_local", table(&published, &local));
}

#[test]
fn a_port_published_before_the_policy_changed_stays_closed() {
    let before = [on(None, 8080).published(&remote())];
    let moved = policy(json!({ "site_address": "10.20.0.6", "panel_addresses": ["10.20.0.1"] }));
    let rule = "ip daddr 10.20.0.5 tcp dport 8080 ip saddr != { 10.20.0.1 } drop";
    assert_eq!(table(&before, &moved).matches(rule).count(), 2);
    let nobody = policy(json!({ "site_address": "fd00::5" }));
    assert!(table(&before, &nobody).contains("ip daddr 10.20.0.5 tcp dport 8080 drop"));
    let sixth = [on(None, 8080).published(&nobody)];
    assert!(table(&sixth, &nobody).contains("ip6 daddr fd00::5 tcp dport 8080 drop"));
}

#[test]
fn a_registry_the_engine_reaches_without_tls_is_refused() {
    let image = |text: &str| ImageRef::new(text).unwrap();
    let insecure = ["10.0.0.0/8", "registry.lan:5000", "plain.lan"].map(str::to_owned);
    for refused in [
        "10.1.2.3:5000/a:1",
        "registry.lan:5000/a:1",
        "plain.lan:80/a:1",
    ] {
        let refusal = without_tls(&image(refused), &insecure);
        assert_eq!(
            keys(&Vec::from_iter(refusal)),
            [("registry_without_tls", "image.reference")]
        );
    }
    for open in ["docker.io/a:1", "11.1.2.3/a:1", "registry.lan/a:1"] {
        assert_eq!(without_tls(&image(open), &insecure), None);
    }
}

#[test]
fn a_label_is_open_only_by_the_list() {
    let policy = policy(json!({ "labels": ["edge-proxy."] }));
    for open in [
        "com.docker.compose.project",
        "org.opencontainers.image.title",
        "edge-proxy.enable",
    ] {
        assert!(label_is_open(open, &policy), "{open}");
    }
    for closed in [
        "com.docker.compose.project.x",
        "scheduler.enabled",
        "edge-proxy",
        "io.containers.autoupdate",
        "PODMAN_SYSTEMD_UNIT",
        "",
    ] {
        assert!(!label_is_open(closed, &policy), "{closed}");
    }
}
