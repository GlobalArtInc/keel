#![allow(dead_code)]

use keel_containers_rules::policy::{Policy, PolicyError};
use keel_containers_rules::refusal::Refusal;
use keel_containers_rules::spec::Spec;
use serde_json::{Value, json};

pub const DIGEST: &str = "sha256:4f1c09e2a92e4f1c09e2a92e4f1c09e2a92e4f1c09e2a92e4f1c09e2a92eabcd";
pub const OPERATION: &str = "01JFZ3QK5V8N2M4R6T7W9XYZAB";

pub fn policy(section: Value) -> Policy {
    parsed(section).expect("the policy loads")
}

pub fn parsed(mut section: Value) -> Result<Policy, PolicyError> {
    if let Some(fields) = section.as_object_mut() {
        let users = json!({ "from": 100_000, "to": 165_535 });
        fields.entry("site_users").or_insert(users);
    }
    Policy::parse(&section)
}

pub fn spec(value: Value) -> Spec {
    serde_json::from_value(value).expect("the description is read")
}

pub fn small() -> Value {
    json!({
        "name": "magazine",
        "image": { "reference": "docker.io/library/ghost:6" },
        "restart": "always",
    })
}

pub fn with(field: &str, value: Value) -> Value {
    let mut description = small();
    description[field] = value;
    description
}

pub fn keys(refusals: &[Refusal]) -> Vec<(&str, &str)> {
    refusals
        .iter()
        .map(|refusal| {
            let key = refusal
                .key
                .strip_prefix("containers.refusal.")
                .expect("the key of a refusal begins with the module");
            (key, refusal.field.as_str())
        })
        .collect()
}

pub fn full() -> Value {
    json!({
        "name": "magazine",
        "image": { "reference": "docker.io/library/ghost:6", "digest": DIGEST },
        "entrypoint": ["docker-entrypoint.sh"],
        "command": ["node", "current/index.js"],
        "variables": [
            { "name": "NODE_ENV", "value": "production" },
            { "name": "mail__auth__pass", "value": "a=b\n\"c\"", "secret": true },
        ],
        "secrets": [{ "name": "db-password", "target": "/run/secrets/db-password" }],
        "files": [{ "name": "config.json", "target": "/var/lib/ghost/config.production.json" }],
        "volumes": [
            { "name": "magazine-content", "target": "/var/lib/ghost/content" },
            { "name": "Shared_Media", "target": "/media", "read_only": true },
        ],
        "folders": [
            { "source": { "stack": "shop", "folder": "data" }, "target": "/data" },
            { "source": { "folder": "app-data" }, "target": "/app-data", "read_only": true },
        ],
        "tmpfs": [{ "target": "/tmp", "size": 67108864 }, { "target": "/run" }],
        "ports": [
            { "server_port": 32768, "container_port": 2368, "protocol": "tcp" },
            { "address": "203.0.113.7", "server_port": 32768, "container_port": 2368, "protocol": "tcp" },
            { "address": "127.0.0.1", "server_port": 5353, "container_port": 53, "protocol": "udp" },
        ],
        "networks": [
            { "name": "shop_default", "aliases": ["magazine", "blog"] },
            { "name": "proxy" },
        ],
        "memory": 536870912,
        "cpu_millis": 1500,
        "processes": 512,
        "user": "1000:1000",
        "working_dir": "/var/lib/ghost",
        "hostname": "magazine",
        "health": {
            "test": ["CMD-SHELL", "wget -qO- http://localhost:2368/"],
            "interval": 60,
            "start_period": 20,
        },
        "init": true,
        "read_only": true,
        "stop_grace_period": 45,
        "restart": "on-failure",
        "capabilities": ["NET_RAW"],
        "cap_drop": ["SYS_CHROOT"],
        "shm_size": 134217728,
        "ulimits": [{ "name": "nofile", "soft": 65536, "hard": 1048576 }],
        "labels": [
            { "name": "com.docker.compose.project", "value": "shop" },
            { "name": "org.opencontainers.image.title", "value": "Magazine" },
        ],
    })
}

pub fn full_policy() -> Policy {
    policy(json!({
        "folders": { "app-data": "/opt/app/data" },
        "site_address": "10.20.0.5",
        "panel_addresses": ["10.20.0.1"],
        "allow": ["cap:NET_RAW", "cap:SETFCAP"],
        "labels": ["com.example."],
    }))
}
