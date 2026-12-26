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

fn said(args: &[&str]) -> String {
    let engine = given("KEEL_TEST_ENGINE");
    let answer = Command::new(engine).args(args).output().unwrap();
    assert!(answer.status.success(), "{answer:?}");
    String::from_utf8(answer.stdout).unwrap().trim().to_owned()
}

fn digest() -> String {
    let format = "{{range .RepoDigests}}{{println .}}{{end}}";
    let said = said(&["image", "inspect", "--format", format, IMAGE]);
    let first = said.lines().next().unwrap();
    first.rsplit_once('@').unwrap().1.to_owned()
}

fn server() -> Server {
    let policy: Value = serde_json::from_str(&given("KEEL_TEST_POLICY")).unwrap();
    let policy = Policy::parse(&policy).unwrap();
    let machine = Box::new(Machine::new(policy.clone(), "/"));
    let users = Some(policy.site_users());
    Server::open(policy, users, Paths::default(), machine).unwrap()
}

fn join(server: &Server, number: usize, network: &str) {
    let request = json!({ "op": op(number), "name": network });
    let request = serde_json::from_value(request).unwrap();
    server.network_create(&request).unwrap();
}

#[test]
#[ignore = "needs a server where BIND holds port 53 and Podman does not know its own, see hack/containers-stand/reboot.sh"]
fn a_name_server_without_a_port_of_its_own_is_told_with_its_address() {
    let server = server();
    join(&server, 60, "refused");
    let spec = json!({
        "name": "refused",
        "image": { "reference": IMAGE, "digest": digest() },
        "command": ["sleep", "9000"],
        "networks": [{ "name": "refused", "aliases": [] }],
        "restart": "no",
    });
    let request = json!({ "op": op(61), "stack": "stand", "spec": spec, "start": true });
    let request: Create = serde_json::from_value(request).unwrap();
    let refused = server.create(&request).unwrap_err();
    assert_eq!(refused.key(), "containers.failed.name_server", "{refused}");
    let format = "{{(index .Subnets 0).Gateway}}";
    let gateway = said(&["network", "inspect", "--format", format, "refused"]);
    assert_eq!(refused.params()["address"], format!("{gateway}:53"));
    let names = said(&["ps", "--all", "--format", "{{.Names}}"]);
    assert!(!names.contains("refused-"), "{names}");
    let id = said(&["network", "inspect", "--format", "{{.ID}}", "refused"]);
    let request = json!({ "op": op(62), "id": id });
    let request = serde_json::from_value(request).unwrap();
    server.network_remove(&request).unwrap();
}

#[test]
#[ignore = "needs a server set up by keel containers setup, see hack/containers-stand/reboot.sh"]
fn the_containers_the_reboot_finds() {
    let digest = digest();
    let server = server();
    join(&server, 50, "stand");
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
