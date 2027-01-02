mod support;

use std::collections::BTreeSet;
use std::net::IpAddr;

use keel_guard_rules::reach::{narrows, verdict};
use keel_guard_rules::rules::Protocol::{Tcp, Udp};
use keel_guard_rules::rules::{Protocol, Published, Server, Version};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{select, subsequence};
use serde_json::{Value, json};
use support::{ports, server, service, version, version_on};

const STRANGER: &str = "198.51.100.7";

fn everyone() -> Value {
    json!("everyone")
}

fn only(networks: &[&str]) -> Value {
    json!({ "only": networks })
}

fn alone() -> Server {
    let mut server = server();
    server.nodes.clear();
    server
}

fn open_ports(version: &Version, protocol: Protocol, address: &str) -> Vec<u16> {
    let address: IpAddr = address.parse().unwrap();
    (0..=u16::MAX)
        .filter(|port| verdict(version, protocol, *port, address))
        .collect()
}

#[test]
fn a_service_opens_the_ports_of_the_table() {
    let expected: [(&str, &[u16], &[u16]); 7] = [
        ("ssh", &[22], &[]),
        ("panel", &[1500], &[]),
        ("nodes", &[1501], &[]),
        ("web", &[80, 443], &[443]),
        ("mail", &[25, 110, 143, 465, 587, 993, 995, 4190], &[]),
        ("dns", &[53], &[53]),
        ("ftp", &[21], &[]),
    ];
    for (name, tcp, udp) in expected {
        let server = if name == "nodes" { server() } else { alone() };
        let version = version_on(server, vec![service(name, everyone())], &[], &[]);
        assert_eq!(open_ports(&version, Tcp, STRANGER), tcp, "{name}");
        assert_eq!(open_ports(&version, Udp, STRANGER), udp, "{name}");
    }
}

#[test]
fn the_passive_range_of_ftp_is_open_when_it_is_known() {
    let mut server = alone();
    server.ftp = serde_json::from_value(json!({
        "passive": { "from": 40000, "to": 40002 },
        "helper": false,
    }))
    .unwrap();
    let version = version_on(server, vec![service("ftp", everyone())], &[], &[]);
    assert_eq!(
        open_ports(&version, Tcp, STRANGER),
        [21, 40000, 40001, 40002]
    );
}

#[test]
fn a_port_is_open_to_the_addresses_of_the_rule() {
    let from = only(&["192.0.2.77/24", "2001:db8:1::/48"]);
    let version = version(vec![ports("a", "tcp", &[(8080, 8081)], from)], &[]);
    for (address, port, open) in [
        ("192.0.2.0", 8080, true),
        ("192.0.2.255", 8081, true),
        ("::ffff:192.0.2.9", 8080, true),
        ("192.0.3.0", 8080, false),
        ("192.0.2.1", 8079, false),
        ("192.0.2.1", 8082, false),
        ("2001:db8:1:ffff::1", 8080, true),
        ("2001:db8:2::1", 8080, false),
    ] {
        let address: IpAddr = address.parse().unwrap();
        assert_eq!(
            verdict(&version, Tcp, port, address),
            open,
            "{address} {port}"
        );
        assert!(!verdict(&version, Udp, port, address));
    }
}

#[test]
fn the_port_for_other_servers_is_open_until_a_rule_names_addresses() {
    let open = version(vec![], &[]);
    let asked = version(vec![service("nodes", everyone())], &[]);
    let narrowed = version(vec![service("nodes", only(&["192.0.2.0/24"]))], &[]);
    for version in [&open, &asked] {
        assert_eq!(open_ports(version, Tcp, STRANGER), [1501]);
        assert!(open_ports(version, Udp, STRANGER).is_empty());
        assert!(narrows(Some(version), &narrowed));
        assert!(!narrows(Some(&narrowed), version));
    }
    assert!(open_ports(&narrowed, Tcp, STRANGER).is_empty());
    assert_eq!(open_ports(&narrowed, Tcp, "192.0.2.9"), [1501]);
    let unheard = version_on(alone(), vec![], &[], &[]);
    assert!(open_ports(&unheard, Tcp, STRANGER).is_empty());
}

#[test]
fn the_networks_of_root_always_reach_ssh_and_the_panel() {
    let version = version_on(alone(), vec![], &["192.0.2.0/24"], &[]);
    assert_eq!(open_ports(&version, Tcp, "192.0.2.9"), [22, 1500]);
    assert!(open_ports(&version, Udp, "192.0.2.9").is_empty());
    assert!(open_ports(&version, Tcp, STRANGER).is_empty());
}

#[test]
fn turning_on_always_narrows() {
    let open = ports("all", "tcp", &[(1, u16::MAX)], everyone());
    assert!(narrows(None, &version(vec![open], &[])));
}

#[test]
fn a_change_narrows_when_it_closes_anything() {
    let web = |from: &[(u16, u16)], who: Value| ports("a", "tcp", from, who);
    let halves = only(&["192.0.2.0/25", "192.0.2.128/25"]);
    let whole = only(&["192.0.2.0/24"]);
    let everywhere = only(&["0.0.0.0/0", "::/1", "8000::/1"]);
    let udp = ports("a", "udp", &[(80, 90)], everyone());
    let around = [ports("b", "tcp", &[(80, 84)], everyone())];
    let cases = [
        (
            "nothing",
            web(&[(80, 90)], everyone()),
            web(&[(80, 90)], everyone()),
            false,
        ),
        (
            "a wider range",
            web(&[(80, 90)], everyone()),
            web(&[(79, 91)], everyone()),
            false,
        ),
        (
            "two ranges side by side",
            web(&[(80, 90)], everyone()),
            web(&[(80, 84), (85, 90)], everyone()),
            false,
        ),
        (
            "a gap in the ranges",
            web(&[(80, 90)], everyone()),
            web(&[(80, 84), (86, 90)], everyone()),
            true,
        ),
        (
            "the last port",
            web(&[(80, 90)], everyone()),
            web(&[(80, 89)], everyone()),
            true,
        ),
        (
            "the very last port",
            web(&[(1, 65535)], everyone()),
            web(&[(1, 65534)], everyone()),
            true,
        ),
        ("the protocol", web(&[(80, 90)], everyone()), udp, true),
        (
            "two halves of a network",
            web(&[(80, 80)], whole.clone()),
            web(&[(80, 80)], halves.clone()),
            false,
        ),
        (
            "a network of two halves",
            web(&[(80, 80)], halves),
            web(&[(80, 80)], whole.clone()),
            false,
        ),
        (
            "one half",
            web(&[(80, 80)], whole.clone()),
            web(&[(80, 80)], only(&["192.0.2.0/25"])),
            true,
        ),
        (
            "everyone by families",
            web(&[(80, 80)], everyone()),
            web(&[(80, 80)], everywhere),
            false,
        ),
        (
            "one family",
            web(&[(80, 80)], everyone()),
            web(&[(80, 80)], only(&["0.0.0.0/0"])),
            true,
        ),
        (
            "a network of the other family",
            web(&[(80, 80)], whole),
            web(&[(80, 80)], only(&["::/0"])),
            true,
        ),
        (
            "FTP by its port",
            service("ftp", everyone()),
            web(&[(21, 21)], everyone()),
            true,
        ),
        (
            "a service by its ports",
            service("web", everyone()),
            web(&[(80, 80), (443, 443)], everyone()),
            true,
        ),
    ];
    for (what, old, new, expected) in cases {
        let (old, new) = (version(vec![old], &[]), version(vec![new], &[]));
        assert_eq!(narrows(Some(&old), &new), expected, "{what}");
    }
    let old = version(vec![web(&[(80, 90)], everyone())], &[]);
    let rest = web(&[(85, 90)], everyone());
    let new = version(around.into_iter().chain([rest]).collect(), &[]);
    assert!(!narrows(Some(&old), &new), "two rules cover the former one");
}

#[test]
fn a_change_of_the_facts_narrows_too() {
    let rules = || vec![service("ssh", everyone()), service("ftp", everyone())];
    let old = version(rules(), &["192.0.2.0/24"]);
    let mut moved = server();
    moved.ssh = [2222].map(support::port).into();
    let mut both = server();
    both.ssh = [22, 2222].map(support::port).into();
    let mut unfollowed = server();
    unfollowed.ftp.helper = false;
    let mut published = server();
    published.published = one_published();
    for (what, server, always_from, expected) in [
        ("another port of SSH", moved, &["192.0.2.0/24"][..], true),
        (
            "a port of an engine",
            published,
            &["192.0.2.0/24"][..],
            false,
        ),
        ("one more port of SSH", both, &["192.0.2.0/24"][..], false),
        (
            "transfers of FTP unfollowed",
            unfollowed,
            &["192.0.2.0/24"][..],
            true,
        ),
        ("a network of root taken away", server(), &[][..], true),
    ] {
        let new = version_on(server, rules(), always_from, &[]);
        assert_eq!(narrows(Some(&old), &new), expected, "{what}");
    }
}

fn one_published() -> BTreeSet<Published> {
    BTreeSet::from([Published {
        protocol: Udp,
        port: support::port(8443),
    }])
}

#[test]
fn a_port_published_by_an_engine_is_open_to_everyone() {
    let mut server = alone();
    server.published = one_published();
    let publishing = version_on(server, vec![], &[], &[]);
    assert_eq!(open_ports(&publishing, Udp, STRANGER), [8443]);
    assert!(open_ports(&publishing, Tcp, STRANGER).is_empty());
    assert!(narrows(
        Some(&publishing),
        &version_on(alone(), vec![], &[], &[])
    ));
}

#[test]
fn a_new_uplink_narrows() {
    let with = |uplinks: &[&str]| version_on(server(), vec![], &[], uplinks);
    assert!(narrows(Some(&with(&["br0"])), &with(&["br0", "br1"])));
    assert!(!narrows(Some(&with(&["br0", "br1"])), &with(&["br0"])));
}

#[test]
fn rules_too_many_to_compare_are_taken_for_narrowing() {
    let from: Vec<_> = (0..200).map(|last| format!("192.0.2.{last}/32")).collect();
    let rule = |place: u16| {
        let ranges: Vec<_> = (0..200)
            .map(|step| (1 + place + step * 300, 1 + place + step * 300))
            .collect();
        ports(
            &format!("r{place}"),
            "tcp",
            &ranges,
            json!({ "only": from }),
        )
    };
    let version = version((0..200).map(rule).collect(), &[]);
    assert!(narrows(Some(&version), &version));
}

const NETWORKS: [&str; 11] = [
    "0.0.0.0/0",
    "192.0.2.0/29",
    "192.0.2.0/30",
    "192.0.2.4/30",
    "192.0.2.4/31",
    "192.0.2.7/32",
    "::/0",
    "2001:db8::/125",
    "2001:db8::/126",
    "2001:db8::4/126",
    "2001:db8::5/128",
];
const SERVICES: [&str; 7] = ["ssh", "panel", "nodes", "web", "dns", "mail", "ftp"];
const KNOWN: [u16; 17] = [
    21, 22, 25, 53, 80, 110, 143, 443, 465, 587, 993, 995, 1500, 1501, 4190, 40000, 40001,
];

fn any_from() -> impl Strategy<Value = Value> {
    prop_oneof![
        1 => Just(everyone()),
        3 => subsequence(&NETWORKS[..], 1..6).prop_map(|networks| only(&networks)),
    ]
}

fn any_rule() -> impl Strategy<Value = Value> {
    let range = (1_u16..9, 0_u16..4).prop_map(|(from, more)| (from, from + more));
    let named = (select(&["tcp", "udp"][..]), vec(range, 1..3), any_from())
        .prop_map(|(protocol, ranges, from)| ports("p", protocol, &ranges, from));
    let known = (select(&SERVICES[..]), any_from()).prop_map(|(name, from)| service(name, from));
    prop_oneof![3 => named, 1 => known]
}

fn numbered(rules: Vec<Value>) -> Vec<Value> {
    rules
        .into_iter()
        .enumerate()
        .map(|(place, mut rule)| {
            rule["id"] = json!(format!("r{place}"));
            rule
        })
        .collect()
}

fn addresses() -> Vec<IpAddr> {
    let v4 = (0..8).map(|last| format!("192.0.2.{last}"));
    let v6 = (0..8).map(|last| format!("2001:db8::{last}"));
    let outside = [STRANGER, "2001:db8:1::1"].map(str::to_owned);
    v4.chain(v6)
        .chain(outside)
        .map(|address| address.parse().unwrap())
        .collect()
}

fn any_facts() -> impl Strategy<Value = (Server, Vec<&'static str>)> {
    let published = subsequence(&[1_u16, 2, 3, 4, 22, 1500][..], 0..4);
    let always_from = subsequence(&NETWORKS[..], 0..3);
    (published, always_from).prop_map(|(published, always_from)| {
        let mut server = server();
        server.ftp = serde_json::from_value(json!({
            "passive": { "from": 40000, "to": 40001 },
            "helper": false,
        }))
        .unwrap();
        let published = published.into_iter().map(|number| Published {
            protocol: Tcp,
            port: support::port(number),
        });
        server.published = published.collect();
        (server, always_from)
    })
}

proptest! {
    #[test]
    fn narrows_tells_exactly_whether_something_was_closed(
        kept in vec(any_rule(), 0..4),
        dropped in vec(any_rule(), 0..2),
        added in vec(any_rule(), 0..5),
        facts in any_facts(),
        changed in proptest::option::of(any_facts()),
    ) {
        let on = |(server, always_from): (Server, Vec<&str>), rules| {
            version_on(server, numbered(rules), &always_from, &[])
        };
        let old = on(facts.clone(), [kept.clone(), dropped].concat());
        let new = on(changed.unwrap_or(facts), [added, kept].concat());
        let closed = [Tcp, Udp].into_iter().any(|protocol| {
            (1..14).chain(KNOWN).any(|port| {
                addresses().into_iter().any(|address| {
                    verdict(&old, protocol, port, address)
                        && !verdict(&new, protocol, port, address)
                })
            })
        });
        prop_assert_eq!(narrows(Some(&old), &new), closed);
    }
}
