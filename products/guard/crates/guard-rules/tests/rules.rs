mod support;

use std::collections::BTreeSet;

use keel_guard_rules::refusal::Refusal;
use keel_guard_rules::rules::{PortRange, Rule, Rules, Server, Version, What};
use serde_json::{Value, json};
use support::{full, ports, rules, service};

fn refusal(list: Vec<Value>) -> Refusal {
    let list: Vec<Rule> = serde_json::from_value(json!(list)).unwrap();
    Rules::new(list).unwrap_err()
}

fn is_read(rule: Value) -> bool {
    serde_json::from_value::<Rules>(json!([rule])).is_ok()
}

fn addresses(count: u32) -> Vec<String> {
    (0..count)
        .map(|last| format!("2001:db8::{last:x}/128"))
        .collect()
}

#[test]
fn a_rule_is_written_and_read_back() {
    let written = json!([
        {
            "id": "files",
            "what": { "service": "ftp" },
            "from": { "only": ["192.0.2.0/24", "2001:db8::/32"] },
            "note": "the archive of the office",
        },
        {
            "id": "app-1",
            "what": { "ports": { "protocol": "udp", "ports": [{ "from": 5000, "to": 5010 }] } },
            "from": "everyone",
        },
    ]);
    let read = rules(written.clone());
    assert_eq!(serde_json::to_value(&read).unwrap(), written);
    let What::Ports { ports, .. } = &read.as_slice()[1].what else {
        panic!("{read:?}");
    };
    assert_eq!((ports[0].from(), ports[0].to()), (5000, 5010));
}

#[test]
fn an_unknown_field_is_an_error() {
    let mut on_a_rule = service("web", json!("everyone"));
    on_a_rule["deny"] = json!(true);
    let mut in_ports = ports("a", "tcp", &[(80, 80)], json!("everyone"));
    in_ports["what"]["ports"]["except"] = json!([]);
    let mut in_a_range = ports("a", "tcp", &[(80, 80)], json!("everyone"));
    in_a_range["what"]["ports"]["ports"][0]["step"] = json!(2);
    for rule in [
        on_a_rule,
        in_ports,
        in_a_range,
        service("smb", json!("everyone")),
        service("web", json!("nobody")),
    ] {
        assert!(!is_read(rule.clone()), "{rule}");
    }
    assert!(serde_json::from_value::<Server>(json!({ "ssh": [22] })).is_err());
}

#[test]
fn a_range_of_ports_starts_above_zero_and_is_not_reversed() {
    for (from, to) in [(0, 0), (0, 80), (81, 80)] {
        assert_eq!(PortRange::new(from, to), Err(Refusal::Range { from, to }));
        assert!(!is_read(ports(
            "a",
            "tcp",
            &[(from, to)],
            json!("everyone")
        )));
    }
    for (from, to) in [(1, 1), (80, 80), (1, u16::MAX)] {
        assert!(PortRange::new(from, to).is_ok());
    }
}

#[test]
fn an_id_is_short_plain_and_used_once() {
    let named = |id: &str| ports(id, "tcp", &[(80, 80)], json!("everyone"));
    for id in ["", "Web", "a_b", "a b", "\u{430}", &"a".repeat(65)] {
        assert_eq!(refusal(vec![named(id)]), Refusal::Id { rule: 0 }, "{id}");
    }
    rules(json!([named("a"), named("app-8"), named(&"a".repeat(64))]));
    assert_eq!(
        refusal(vec![named("a"), named("b"), named("a")]),
        Refusal::IdTwice { rule: 2 }
    );
}

#[test]
fn a_note_is_short_and_has_no_control_characters() {
    let noted = |note: &str| {
        let mut rule = service("web", json!("everyone"));
        rule["note"] = json!(note);
        rule
    };
    for note in ["a\nb", "\u{1b}[2J", "\u{85}", &"\u{44f}".repeat(201)] {
        assert_eq!(refusal(vec![noted(note)]), Refusal::Note { rule: 0 });
    }
    assert!(is_read(noted(&"\u{44f}".repeat(200))));
}

#[test]
fn a_rule_opens_something_to_someone() {
    let nobody = service("web", json!({ "only": [] }));
    let nothing = ports("a", "tcp", &[], json!("everyone"));
    assert_eq!(refusal(vec![nobody]), Refusal::NoAddresses { rule: 0 });
    assert_eq!(refusal(vec![nothing]), Refusal::NoPorts { rule: 0 });
}

#[test]
fn lists_have_limits() {
    let many = |count: usize| {
        let one = |place| ports(&format!("r{place}"), "tcp", &[(80, 80)], json!("everyone"));
        (0..count).map(one).collect::<Vec<_>>()
    };
    let from = |count| service("web", json!({ "only": addresses(count) }));
    let ranges = |count| ports("a", "tcp", &vec![(80, 80); count], json!("everyone"));
    rules(json!(many(200)));
    rules(json!([from(200)]));
    rules(json!([ranges(200)]));
    assert_eq!(refusal(many(201)), Refusal::TooManyRules);
    assert_eq!(refusal(vec![from(201)]), Refusal::TooManyAddresses);
    assert_eq!(
        refusal(vec![ranges(201)]),
        Refusal::TooManyRanges { rule: 0 }
    );
}

#[test]
fn a_network_no_packet_comes_from_is_refused() {
    for mapped in ["::ffff:192.0.2.1/128", "::ffff:0:0/96"] {
        let network = mapped.parse().unwrap();
        assert_eq!(
            refusal(vec![service("web", json!({ "only": [mapped] }))]),
            Refusal::MappedNetwork(network)
        );
        let version = Version::new(
            Rules::default(),
            Server::default(),
            BTreeSet::from([network]),
            BTreeSet::new(),
        );
        assert_eq!(version, Err(Refusal::MappedNetwork(network)));
    }
    assert!(is_read(service("web", json!({ "only": ["::/0"] }))));
}

#[test]
fn a_version_is_saved_whole_and_read_back() {
    let version = full();
    let saved = serde_json::to_value(&version).unwrap();
    let fields: BTreeSet<&str> = saved
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        fields,
        BTreeSet::from(["always_from", "rules", "server", "uplinks"])
    );
    assert_eq!(serde_json::from_value::<Version>(saved).unwrap(), version);
}

#[test]
fn a_saved_version_is_checked_like_a_new_one() {
    let saved = serde_json::to_value(full()).unwrap();
    let is_read = |saved: &Value| serde_json::from_value::<Version>(saved.clone()).is_ok();
    for (field, broken) in [
        ("/always_from", json!(["::ffff:192.0.2.0/120"])),
        ("/uplinks", json!(["br0\" }"])),
        ("/rules/0/from", json!({ "only": [] })),
        ("/rules/0/id", json!("web")),
        ("/server/ssh", json!([0])),
        ("/server/ftp/passive", json!({ "from": 2, "to": 1 })),
        ("/server/published/0/port", json!(0)),
    ] {
        let mut changed = saved.clone();
        *changed.pointer_mut(field).unwrap() = broken;
        assert!(!is_read(&changed), "{field}");
    }
    for place in ["", "/server", "/server/ftp", "/server/published/0"] {
        let mut extended = saved.clone();
        let object = extended.pointer_mut(place).unwrap();
        object["later"] = json!(true);
        assert!(!is_read(&extended), "{place}");
    }
    for field in ["rules", "server", "always_from", "uplinks"] {
        let mut incomplete = saved.clone();
        incomplete.as_object_mut().unwrap().remove(field);
        assert!(!is_read(&incomplete), "{field}");
    }
}

#[test]
fn an_uplink_is_a_plain_name() {
    let with = |name: &str| {
        let uplinks = BTreeSet::from([name.to_owned()]);
        Version::new(
            Rules::default(),
            Server::default(),
            BTreeSet::new(),
            uplinks,
        )
    };
    for name in [
        "",
        "eth0\"",
        "eth 0",
        "eth*",
        "a/b",
        "\u{44f}",
        "sixteen-letters-",
    ] {
        assert_eq!(with(name), Err(Refusal::Interface(name.to_owned())));
    }
    for name in ["fifteen-letters", "eth0.7@A_b"] {
        assert!(with(name).is_ok(), "{name}");
    }
}
