#![allow(dead_code)]

use std::collections::BTreeSet;
use std::num::{NonZeroU16, NonZeroU32};

use keel_guard_rules::rules::{Rules, Server, Version};
use serde_json::{Value, json};

pub fn port(number: u16) -> NonZeroU16 {
    NonZeroU16::new(number).unwrap()
}

pub fn seconds(number: u32) -> NonZeroU32 {
    NonZeroU32::new(number).unwrap()
}

pub fn rules(rules: Value) -> Rules {
    serde_json::from_value(rules).unwrap()
}

pub fn service(name: &str, from: Value) -> Value {
    json!({ "id": name, "what": { "service": name }, "from": from })
}

pub fn ports(id: &str, protocol: &str, ranges: &[(u16, u16)], from: Value) -> Value {
    let ranges: Vec<_> = ranges
        .iter()
        .map(|(from, to)| json!({ "from": from, "to": to }))
        .collect();
    json!({ "id": id, "what": { "ports": { "protocol": protocol, "ports": ranges } }, "from": from })
}

pub fn server() -> Server {
    serde_json::from_value(json!({
        "ssh": [22],
        "panel": [1500],
        "nodes": [1501],
        "ftp": { "passive": null, "helper": true },
        "published": [],
    }))
    .unwrap()
}

pub fn version(list: Vec<Value>, always_from: &[&str]) -> Version {
    version_on(server(), list, always_from, &[])
}

pub fn version_on(
    server: Server,
    list: Vec<Value>,
    always_from: &[&str],
    uplinks: &[&str],
) -> Version {
    let always_from = always_from.iter().map(|net| net.parse().unwrap()).collect();
    let uplinks: BTreeSet<_> = uplinks.iter().map(|name| (*name).to_owned()).collect();
    Version::new(rules(json!(list)), server, always_from, uplinks).unwrap()
}

pub fn full() -> Version {
    let only = |networks: &[&str]| json!({ "only": networks });
    let everyone = json!("everyone");
    let mut ssh = service(
        "ssh",
        only(&["198.51.100.0/24", "198.51.100.7/32", "2001:db8:1::/64"]),
    );
    ssh["note"] = json!("} drop; the office");
    let overlapping = [(8100, 8200), (8000, 8080), (8081, 8090), (9000, 9000)];
    let halves = only(&["0.0.0.0/1", "128.0.0.0/1", "::/1", "8000::/1"]);
    let friends = only(&["192.0.2.20/32", "2001:db8::20/128"]);
    let all_of_v4 = only(&["0.0.0.0/0", "192.0.2.1/32", "fd00::/8"]);
    let mut server = server();
    server.published = serde_json::from_value(json!([
        { "protocol": "tcp", "port": 8090 },
        { "protocol": "udp", "port": 8443 },
    ]))
    .unwrap();
    version_on(
        server,
        vec![
            ssh,
            service("panel", everyone.clone()),
            service("web", everyone),
            service("ftp", only(&["192.0.2.0/24"])),
            ports("app", "udp", &overlapping, all_of_v4),
            ports("halves", "tcp", &[(8082, 8082), (8084, 8086)], halves),
            ports("friends", "tcp", &[(8083, 8083)], friends),
        ],
        &["192.0.2.0/28", "2001:db8::/123"],
        &["br0", "bond0.7"],
    )
}

pub fn small() -> Version {
    let everyone = json!("everyone");
    version(
        vec![service("ssh", everyone.clone()), service("dns", everyone)],
        &[],
    )
}
