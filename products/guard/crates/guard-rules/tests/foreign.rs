use std::collections::BTreeSet;

use keel_guard_rules::foreign::{Conflict, Place, Signs, conflicts};
use serde_json::json;

fn place(family: &str, table: &str, chain: &str) -> Place {
    Place {
        family: family.to_owned(),
        table: table.to_owned(),
        chain: chain.to_owned(),
    }
}

fn found_in(listing: &str) -> BTreeSet<Conflict> {
    conflicts(listing, Signs::default()).unwrap()
}

#[test]
fn a_skeleton_an_engine_a_ban_list_and_a_tunnel_are_no_firewall() {
    for (name, listing) in [
        ("debian", include_str!("fixtures/debian.json")),
        ("docker", include_str!("fixtures/docker.json")),
        ("netavark", include_str!("fixtures/netavark.json")),
        ("libvirt", include_str!("fixtures/libvirt.json")),
        ("fail2ban", include_str!("fixtures/fail2ban.json")),
        (
            "fail2ban over iptables",
            include_str!("fixtures/fail2ban-iptables.json"),
        ),
        ("crowdsec", include_str!("fixtures/crowdsec.json")),
        ("tunnel", include_str!("fixtures/tunnel.json")),
        ("own", include_str!("fixtures/own.json")),
        ("trial", include_str!("fixtures/trial.json")),
    ] {
        assert_eq!(found_in(listing), BTreeSet::new(), "{name}");
    }
}

#[test]
fn every_way_to_drop_and_every_unknown_statement_is_a_conflict() {
    let inet = |table, chain| place("inet", table, chain);
    let expected = BTreeSet::from([
        Conflict::Drops(inet("by_policy", "input")),
        Conflict::Drops(inet("by_rule", "input")),
        Conflict::Drops(inet("by_jump", "last_one")),
        Conflict::Drops(inet("by_state", "input")),
        Conflict::Drops(inet("by_map", "input")),
        Conflict::Untracked(inet("early", "first")),
        Conflict::Untracked(inet("early", "last_one")),
        Conflict::Drops(inet("very_early", "first")),
        Conflict::Unknown(inet("queued", "input")),
        Conflict::Unknown(inet("proxied", "input")),
        Conflict::Unknown(inet("stripped", "input")),
        Conflict::Drops(inet("lists", "f2b-all")),
        Conflict::Drops(inet("lists", "crowdsec-chain")),
        Conflict::Drops(inet("front", "more")),
        Conflict::Drops(place("netdev", "edge", "by_policy")),
        Conflict::Drops(place("netdev", "edge", "by_rule")),
        Conflict::Unknown(place("netdev", "edge", "sent")),
    ]);
    assert_eq!(found_in(include_str!("fixtures/statements.json")), expected);
}

#[test]
fn iptables_over_nft_and_a_cluster_are_understood_by_what_they_do() {
    let input = place("ip", "filter", "INPUT");
    assert_eq!(
        found_in(include_str!("fixtures/iptables.json")),
        BTreeSet::from([
            Conflict::Drops(input.clone()),
            Conflict::Unknown(input.clone()),
            Conflict::Unknown(place("ip", "raw", "PREROUTING")),
        ])
    );
    assert_eq!(
        found_in(include_str!("fixtures/cluster.json")),
        BTreeSet::from([
            Conflict::Cluster(place("ip", "filter", "KUBE-SERVICES")),
            Conflict::Drops(input),
        ])
    );
}

#[test]
fn signs_outside_of_the_rules_are_conflicts_by_name() {
    let empty = include_str!("fixtures/debian.json");
    let plain = Signs::default();
    for (signs, conflict) in [
        (Signs { ufw: true, ..plain }, Conflict::Ufw),
        (
            Signs {
                firewalld: true,
                ..plain
            },
            Conflict::Firewalld,
        ),
        (
            Signs {
                old_tables: true,
                ..plain
            },
            Conflict::OldTables,
        ),
    ] {
        let found = conflicts(empty, signs).unwrap();
        assert_eq!(found, BTreeSet::from([conflict]));
    }
}

#[test]
fn a_drop_ahead_of_input_is_a_conflict_when_nothing_limits_it() {
    let early = |first: serde_json::Value, then: serde_json::Value| {
        listing(json!([
            { "chain": {
                "family": "inet", "table": "x", "name": "first",
                "hook": "prerouting", "policy": "accept",
            } },
            { "chain": { "family": "inet", "table": "x", "name": "then" } },
            { "rule": { "family": "inet", "table": "x", "chain": "first", "expr": first } },
            { "rule": { "family": "inet", "table": "x", "chain": "then", "expr": then } },
        ]))
    };
    let some = json!({ "match": { "op": "==", "left": { "meta": { "key": "iifname" } }, "right": "docker0" } });
    let comment = json!({ "xt": { "type": "match", "name": "comment" } });
    let (count, go) = (
        json!({ "counter": null }),
        json!({ "jump": { "target": "then" } }),
    );
    let drop = json!({ "drop": null });
    let drops = |chain| BTreeSet::from([Conflict::Drops(place("inet", "x", chain))]);
    for (first, then, expected) in [
        (json!([count, drop]), json!([]), drops("first")),
        (json!([comment, drop]), json!([]), drops("first")),
        (json!([go]), json!([drop]), drops("then")),
        (json!([some, drop]), json!([]), BTreeSet::new()),
        (json!([go]), json!([some, drop]), BTreeSet::new()),
        (json!([some, go]), json!([drop]), BTreeSet::new()),
    ] {
        let listing = early(first, then);
        assert_eq!(found_in(&listing), expected, "{listing}");
    }
}

fn listing(objects: serde_json::Value) -> String {
    let mut every = vec![json!({ "metainfo": { "json_schema_version": 1 } })];
    every.extend(objects.as_array().unwrap().iter().cloned());
    json!({ "nftables": every }).to_string()
}

#[test]
fn a_rule_that_is_not_understood_is_a_conflict_and_a_broken_answer_is_no_answer() {
    let about = |expr: serde_json::Value| {
        listing(json!([
            { "chain": {
                "family": "inet", "table": "x", "name": "input",
                "hook": "input", "policy": "accept",
            } },
            { "rule": { "family": "inet", "table": "x", "chain": "input", "expr": expr } },
        ]))
    };
    let unknown = |chain| BTreeSet::from([Conflict::Unknown(place("inet", "x", chain))]);
    for expr in [
        json!([{ "vanish": null }]),
        json!(["drop"]),
        json!([{ "drop": null, "accept": null }]),
        json!([{ "match": { "op": "==" } }]),
        json!([{ "jump": {} }]),
        json!([{ "vmap": { "key": 1, "data": "@nowhere" } }]),
        json!([{ "vmap": { "key": 1, "data": { "set": [[1, { "queue": null }]] } } }]),
        json!([{ "xt": null }]),
        json!([{ "xt": { "type": "target", "name": "NEWEST" } }]),
    ] {
        assert_eq!(found_in(&about(expr.clone())), unknown("input"), "{expr}");
    }
    let nowhere = json!([{ "jump": { "target": "gone" } }]);
    assert_eq!(found_in(&about(nowhere)), unknown("gone"));

    for broken in [
        String::new(),
        "{}".to_owned(),
        json!({ "nftables": [] }).to_string(),
        json!({ "nftables": [{ "metainfo": { "json_schema_version": 2 } }] }).to_string(),
        listing(json!([{ "novelty": {} }])),
        listing(json!([{ "chain": { "name": "input" } }])),
    ] {
        assert!(conflicts(&broken, Signs::default()).is_err(), "{broken}");
    }
}
