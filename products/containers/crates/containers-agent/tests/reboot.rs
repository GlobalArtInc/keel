use std::process::Command;

use keel_containers_agent::{Create, Machine, Paths, Server, Stop};
use keel_containers_rules::names::OperationId;
use keel_containers_rules::policy::Policy;
use serde_json::{Value, json};

const IMAGE: &str = "mirror.gcr.io/library/alpine:3.20";

fn given(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

fn op(number: usize) -> OperationId {
    OperationId::new(format!("01JFZ3QK5V8N2M4R6T7W9XY{number:03}")).unwrap()
}

fn digest(engine: &str) -> String {
    let format = "{{range .RepoDigests}}{{println .}}{{end}}";
    let said = Command::new(engine)
        .args(["image", "inspect", "--format", format, IMAGE])
        .output()
        .unwrap();
    let said = String::from_utf8(said.stdout).unwrap();
    let first = said.lines().next().unwrap();
    first.rsplit_once('@').unwrap().1.to_owned()
}

#[test]
#[ignore = "needs a server set up by keel containers setup, see hack/containers-stand/reboot.sh"]
fn the_containers_the_reboot_finds() {
    let policy: Value = serde_json::from_str(&given("KEEL_TEST_POLICY")).unwrap();
    let digest = digest(&given("KEEL_TEST_ENGINE"));
    let policy = Policy::parse(&policy).unwrap();
    let machine = Box::new(Machine::new(policy.clone(), "/"));
    let users = Some(policy.site_users());
    let server = Server::open(policy, users, Paths::default(), machine).unwrap();
    let network = json!({ "op": op(50), "name": "stand" });
    let network = serde_json::from_value(network).unwrap();
    server.network_create(&network).unwrap();
    let answering = "exec nc -lk -p 8080 -e echo answers";
    let reached = json!([
        { "server_port": 18080, "container_port": 8080, "protocol": "tcp" },
        {
            "address": "127.0.0.1", "server_port": 18081, "container_port": 8080,
            "protocol": "tcp",
        },
    ]);
    for (place, (name, restart, script, ports)) in [
        ("wanted", "always", answering, reached),
        ("stopped", "always", "exec sleep 9000", json!([])),
        ("falling", "always", "exit 1", json!([])),
        ("once", "no", "exit 0", json!([])),
        ("asking", "always", "exec sleep 9000", json!([])),
    ]
    .into_iter()
    .enumerate()
    {
        let spec = json!({
            "name": name,
            "image": { "reference": IMAGE, "digest": digest },
            "command": ["sh", "-c", script],
            "init": true,
            "stop_grace_period": 1,
            "networks": [{ "name": "stand", "aliases": [name] }],
            "ports": ports,
            "restart": restart,
        });
        let request = json!({ "op": op(place), "stack": "stand", "spec": spec, "start": true });
        let request: Create = serde_json::from_value(request).unwrap();
        let made = server.create(&request).unwrap();
        if name == "stopped" {
            let request = json!({ "op": op(place + 100), "id": made.id, "grace": 1 });
            let request: Stop = serde_json::from_value(request).unwrap();
            server.stop(&request).unwrap();
        }
    }
}
