use std::collections::BTreeSet;
use std::num::NonZeroU16;

use ipnet::IpNet;
use keel_guard_rules::blocks::{
    Block, Drawing, Ports, Service, Settings, allowed_network, allowed_note, network_of, read,
};
use keel_guard_rules::jails;
use keel_guard_rules::refusal::Refusal;
use serde_json::{Value, json};

fn ports() -> Ports {
    let port = |number| NonZeroU16::new(number).unwrap();
    Ports::from([
        (Service::Ssh, BTreeSet::from([port(22), port(2222)])),
        (Service::Mail, BTreeSet::from([port(993)])),
    ])
}

fn networks(texts: &[&str]) -> BTreeSet<IpNet> {
    texts.iter().map(|text| text.parse().unwrap()).collect()
}

fn block(address: &str) -> Block {
    let address = address.parse().unwrap();
    Block {
        service: Service::Ssh,
        network: network_of(address),
        left: 9000,
        attempts: Some(5),
        since: 1_767_380_000,
        last: address,
    }
}

fn listing(text: &str, elements: &Value) -> String {
    let mark = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("chain drawn_"))
        .and_then(|rest| rest.strip_suffix(" {"))
        .unwrap();
    let chain = text.split("chain input {").nth(1).unwrap();
    let rules = chain.lines().filter(|line| {
        let line = line.trim();
        line.ends_with(" accept") || line.ends_with(" drop")
    });
    let table = "keel_guard_blocks";
    let mut objects = vec![
        json!({ "metainfo": { "json_schema_version": 1 } }),
        json!({ "chain": { "table": table, "name": format!("drawn_{mark}") } }),
        json!({ "chain": { "table": table, "name": "input", "hook": "input" } }),
    ];
    objects.extend(rules.map(|_| json!({ "rule": { "table": table, "chain": "input" } })));
    for set in ["ssh4", "ssh6", "mail4", "mail6", "ftp4", "ftp6"] {
        objects.push(json!({ "set": { "table": table, "name": set, "elem": elements[set] } }));
    }
    json!({ "nftables": objects }).to_string()
}

#[test]
fn an_allowed_network_is_plain_not_too_wide_and_a_single_ipv6_is_its_site() {
    for (text, network) in [
        ("192.0.2.7", "192.0.2.7/32"),
        ("192.0.2.7/24", "192.0.2.0/24"),
        ("10.0.0.0/8", "10.0.0.0/8"),
        ("::ffff:192.0.2.7", "192.0.2.7/32"),
        ("2001:db8::7", "2001:db8::/64"),
        ("2001:db8::7/128", "2001:db8::/64"),
        ("2001:db8::/32", "2001:db8::/32"),
    ] {
        assert_eq!(
            allowed_network(text),
            Ok(network.parse().unwrap()),
            "{text}"
        );
    }
    for text in ["0.0.0.0/0", "192.0.0.0/7", "::/0", "2001:db8::/31"] {
        let refused = allowed_network(text).unwrap_err();
        assert!(matches!(refused, Refusal::TooWide(_)), "{text}");
    }
    for text in [
        "",
        "office",
        "192.0.2.1 accept",
        "192.0.2.1}",
        "192.0.2.1/33",
    ] {
        assert_eq!(allowed_network(text), Err(Refusal::NotNetwork), "{text}");
    }
    assert!(allowed_network("::ffff:192.0.2.0/120").is_err());
    assert!(allowed_note(&"a".repeat(200)).is_ok());
    assert!(allowed_note(&"a".repeat(201)).is_err() && allowed_note("a\nb").is_err());
}

#[test]
fn the_settings_are_the_ones_the_screen_offers() {
    assert!(Settings::new(3, 600, 2_592_000).is_ok() && Settings::new(20, 604_800, 600).is_ok());
    for (attempts, window, term) in [(2, 600, 600), (21, 600, 600), (5, 601, 600), (5, 600, 0)] {
        assert!(Settings::new(attempts, window, term).is_err());
    }
}

#[test]
fn a_drawn_table_keeps_the_blocks_and_every_one_of_them_ends() {
    let (ports, allowed) = (ports(), networks(&["198.51.100.0/24", "2001:db8:1::/64"]));
    let drawing = Drawing {
        ports: &ports,
        allowed: &allowed,
        term: 3600,
    };
    let mut other = block("192.0.2.3");
    other.service = Service::Ftp;
    let blocks = [
        block("192.0.2.1"),
        block("2001:db8::7"),
        block("198.51.100.7"),
        block("2001:db8:1::7"),
        other,
    ];
    let text = drawing.text(&blocks);
    for line in [
        "type filter hook input priority filter - 1; policy accept;",
        "ip saddr @allowed4 accept",
        "tcp dport { 22, 2222 } ip saddr @ssh4 drop",
        "tcp dport { 993 } ip6 saddr & ffff:ffff:ffff:ffff:: @mail6 drop",
        "elements = { 198.51.100.0/24 }",
        "elements = { 192.0.2.1 timeout 3600s comment \"5 1767380000 192.0.2.1\" }",
        "elements = { 2001:db8:: timeout 3600s comment \"5 1767380000 2001:db8::7\" }",
    ] {
        assert!(text.contains(line), "{line} is not in\n{text}");
    }
    assert!(!text.contains("198.51.100.7") && !text.contains("192.0.2.3"));
    assert!(text.find("@allowed6 accept") < text.find("@ssh4 drop"));
}

#[test]
fn a_loaded_table_is_told_from_another_one_and_from_one_with_an_endless_block() {
    let (ports, allowed) = (ports(), networks(&["198.51.100.0/24"]));
    let drawing = Drawing {
        ports: &ports,
        allowed: &allowed,
        term: 3600,
    };
    let one = json!({ "elem": {
        "val": "2001:db8::", "timeout": 3600, "expires": 60, "comment": "5 1767380000 2001:db8::7"
    } });
    let loaded = read(&listing(&drawing.text(&[]), &json!({ "ssh6": [one] }))).unwrap();
    assert!(drawing.is_in(&loaded) && loaded.is_whole());
    let found = Block {
        left: 60,
        ..block("2001:db8::7")
    };
    assert_eq!(loaded.blocks, [found]);
    let wider = networks(&["198.51.100.0/23"]);
    let changed = Drawing {
        allowed: &wider,
        ..drawing
    };
    assert!(!changed.is_in(&loaded));
    let endless = json!({ "ssh4": ["192.0.2.1"] });
    let loaded = read(&listing(&drawing.text(&[]), &endless)).unwrap();
    assert!(!drawing.is_in(&loaded) && !loaded.is_whole());
    assert!(loaded.blocks.is_empty());
}

#[test]
fn the_jails_of_keel_read_the_trusted_unit_and_replace_the_one_of_debian() {
    let allowed = networks(&["198.51.100.0/24"]);
    let files = jails::files(Settings::default(), &ports(), &allowed);
    let text = |path: &str| {
        let mut found = files.iter().filter(|(place, _)| place.path() == path);
        found.next().unwrap().1.clone()
    };
    let jail = text("etc/fail2ban/jail.d/keel-guard.conf");
    assert!(jail.starts_with("[sshd]\nenabled = false\n"));
    assert!(jail.contains("[keel-guard-ssh]") && jail.contains("[keel-guard-mail]"));
    assert!(!jail.contains("[keel-guard-ftp]"));
    let ssh = jail.split("[keel-guard-mail]").next().unwrap();
    assert!(ssh.contains("_SYSTEMD_UNIT=ssh.service _UID=0") && ssh.contains("maxretry = 10\n"));
    assert!(
        jail.ends_with("action = keel-guard[service=mail]\n") && jail.contains("maxretry = 5\n")
    );
    assert_eq!(
        jail.matches("ignoreip = 127.0.0.0/8 ::1 198.51.100.0/24\n")
            .count(),
        2
    );
    let last = files.last().unwrap();
    assert_eq!(last.0.path(), "etc/fail2ban/jail.d/keel-guard.conf");
    for name in ["mail", "ftp"] {
        let filter = text(&format!("etc/fail2ban/filter.d/keel-guard-{name}.conf"));
        assert!(filter.contains("journalmatch = _SYSTEMD_UNIT="), "{filter}");
    }
}
