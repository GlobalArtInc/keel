mod support;

use keel_containers_rules::images::{label_is_open, refusal, without_tls};
use keel_containers_rules::names::ImageRef;
use keel_containers_rules::policy::Policy;
use keel_containers_rules::ports::{Port, Protocol, Published, Taken, closing, table, taken};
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
    keys(&spec(description).check_before_resolving(policy))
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
    let held = |port, protocol| Taken {
        address: "127.0.0.1".parse().unwrap(),
        port,
        protocol,
    };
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
fn a_listener_is_in_the_way_only_on_an_address_the_two_share() {
    let local = policy(json!({}));
    let is_refused = |held: &str, wanted: &str| {
        let held = Taken {
            address: held.parse().unwrap(),
            port: 8080,
            protocol: Protocol::Tcp,
        };
        let wanted = on(Some(wanted), 8080).published(&local);
        !taken(&[wanted], &[], &[held]).is_empty()
    };
    for (held, wanted, expected) in [
        ("127.0.0.1", "127.0.0.1", true),
        ("::ffff:127.0.0.1", "127.0.0.1", true),
        ("192.0.2.10", "127.0.0.1", false),
        ("::1", "127.0.0.1", false),
        ("0.0.0.0", "127.0.0.1", true),
        ("0.0.0.0", "2001:db8::7", false),
        ("::", "127.0.0.1", true),
        ("::", "2001:db8::7", true),
        ("192.0.2.10", "0.0.0.0", true),
        ("2001:db8::7", "0.0.0.0", false),
        ("192.0.2.10", "::", true),
        ("0.0.0.0", "::", true),
    ] {
        assert_eq!(is_refused(held, wanted), expected, "{held} {wanted}");
    }
}

#[test]
fn a_port_is_open_on_any_address_but_the_loopback_and_the_site() {
    let open = |address, policy: &Policy| on(address, 8080).published(policy).open;
    let (remote, local) = (remote(), policy(json!({})));
    for closed in [None, Some("10.20.0.5"), Some("127.0.0.1"), Some("::1")] {
        assert!(!open(closed, &remote), "{closed:?}");
    }
    for other in ["203.0.113.7", "10.20.0.6", "2001:db8::7"] {
        assert!(open(Some(other), &remote), "{other}");
    }
    assert!(!open(None, &local));
    assert!(open(Some("10.20.0.5"), &local));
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
    insta::assert_snapshot!("table_remote", table(&published, &[], &remote));
}

#[test]
fn the_table_of_a_local_server_closes_only_the_loopback() {
    let local = policy(json!({}));
    let published =
        [on(None, 8080), on(Some("203.0.113.7"), 8443)].map(|port| port.published(&local));
    insta::assert_snapshot!("table_local", table(&published, &[], &local));
}

#[test]
fn a_port_published_before_the_policy_changed_stays_closed() {
    let before = [on(None, 8080).published(&remote())];
    let moved = policy(json!({ "site_address": "10.20.0.6", "panel_addresses": ["10.20.0.1"] }));
    let rule = "ip daddr 10.20.0.5 tcp dport 8080 ip saddr != { 10.20.0.1 } drop";
    assert_eq!(table(&before, &[], &moved).matches(rule).count(), 2);
    let nobody = policy(json!({ "site_address": "fd00::5" }));
    assert!(table(&before, &[], &nobody).contains("ip daddr 10.20.0.5 tcp dport 8080 drop"));
    let sixth = [on(None, 8080).published(&nobody)];
    assert!(table(&sixth, &[], &nobody).contains("ip6 daddr fd00::5 tcp dport 8080 drop"));
}

#[test]
fn a_port_nobody_answers_on_is_refused_only_on_the_loopback() {
    let at = |address: &str, port, protocol| Taken {
        address: address.parse().unwrap(),
        port,
        protocol,
    };
    let (tcp, udp) = (Protocol::Tcp, Protocol::Udp);
    let closed = [
        at("127.0.0.1", 18081, tcp),
        at("127.0.0.1", 18080, tcp),
        at("127.0.0.1", 18080, tcp),
        at("127.0.0.1", 18053, udp),
        at("::1", 18080, tcp),
        at("127.0.0.2", 18082, tcp),
        at("203.0.113.7", 18083, tcp),
        at("0.0.0.0", 18084, tcp),
        at("127.0.0.1", 443, tcp),
        at("127.0.0.1", 5432, tcp),
    ];
    let elements = |text: &str| -> Vec<String> {
        let lines = text.lines().filter(|line| line.contains(" element "));
        lines.map(str::to_owned).collect()
    };
    assert_eq!(
        elements(&table(&[], &closed, &policy(json!({})))),
        [
            "add element inet keel_containers closed_ip { 18080, 18081 }",
            "add element inet keel_containers closed_ip6 { 18080 }",
        ]
    );

    let lifted = [
        at("127.0.0.1", 18080, tcp),
        at("127.0.0.1", 18085, tcp),
        at("0.0.0.0", 18086, tcp),
        at("::", 18087, tcp),
        at("127.0.0.1", 18088, udp),
        at("192.0.2.10", 18089, tcp),
    ];
    let text = closing(&closed, &lifted);
    assert_eq!(
        elements(&text),
        [
            "add element inet keel_containers closed_ip { 18080, 18081, 18085, 18086, 18087 }",
            "delete element inet keel_containers closed_ip { 18085, 18086, 18087 }",
            "add element inet keel_containers closed_ip6 { 18080, 18087 }",
            "delete element inet keel_containers closed_ip6 { 18087 }",
        ]
    );
    assert!(!text.contains("flush table") && !text.contains("flush set"));
}

#[test]
fn a_registry_the_engine_reaches_without_tls_is_refused() {
    let image = |text: &str| ImageRef::new(text).unwrap();
    let insecure = [
        "10.0.0.0/8",
        "registry.lan:5000",
        "plain.lan",
        "*.Dev.lan",
        "registry.corp/mirror",
    ]
    .map(str::to_owned);
    for refused in [
        "10.1.2.3:5000/a:1",
        "registry.lan:5000/a:1",
        "plain.lan:80/a:1",
        "a.b.dev.lan/a:1",
        "a.dev.lan:5000/a:1",
        "registry.corp/mirror:1",
        "registry.corp/mirror/a:1",
    ] {
        let refusal = without_tls(&image(refused), &insecure, &[]);
        assert_eq!(
            keys(&Vec::from_iter(refusal)),
            [("registry_without_tls", "image.reference")]
        );
    }
    for open in [
        "docker.io/a:1",
        "11.1.2.3/a:1",
        "registry.lan/a:1",
        "dev.lan/a:1",
        "a.dev.lan.example.com/a:1",
        "docker.io/a.dev.lan/a:1",
        "registry.corp/mirrors/a:1",
        "registry.corp/a/mirror:1",
    ] {
        assert_eq!(without_tls(&image(open), &insecure, &[]), None, "{open}");
    }
}

#[test]
fn a_registry_is_judged_by_the_addresses_of_its_name() {
    let image = ImageRef::new("registry.example.com/a:1").unwrap();
    let insecure = ["10.0.0.0/8".to_owned()];
    let judged = |address: &str| {
        let resolved = ["203.0.113.7", address].map(|address| address.parse().unwrap());
        let refusals = refusal(&image, &policy(json!({})), &resolved)
            .into_iter()
            .chain(without_tls(&image, &insecure, &resolved))
            .collect::<Vec<_>>();
        keys(&refusals)
            .into_iter()
            .map(|(key, _)| key.to_owned())
            .collect::<Vec<_>>()
    };
    for local in [
        "127.0.0.1",
        "127.8.9.1",
        "169.254.169.254",
        "0.0.0.0",
        "::",
        "::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "::ffff:203.0.113.7",
        "64:ff9b::7f00:1",
    ] {
        assert_eq!(judged(local), ["registry_local"], "{local}");
    }
    for plain in ["10.1.2.3", "64:ff9b::a01:203"] {
        assert_eq!(judged(plain), ["registry_without_tls"], "{plain}");
    }
    for open in ["11.1.2.3", "2001:db8::7", "64:ff9b::b01:203"] {
        assert!(judged(open).is_empty(), "{open}");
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
