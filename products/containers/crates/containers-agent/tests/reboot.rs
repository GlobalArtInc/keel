use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use keel_containers_agent::{
    Adopt, Create, Machine, Outcome, Paths, Progress, Server, Step, Stop, UpdateStart,
};
use keel_containers_rules::names::{Name, OperationId};
use keel_containers_rules::policy::Policy;
use keel_containers_rules::spec::Network;
use serde_json::{Value, json};

const IMAGE: &str = "mirror.gcr.io/library/alpine:3.20";
const MARIADB: &str = "mirror.gcr.io/library/mariadb:11";
const POSTGRES: &str = "mirror.gcr.io/library/postgres:16";
const REDIS: &str = "mirror.gcr.io/library/redis:7";
const WORKER: &str = "trap 'kill -TERM $worker' USR1; while :; do sleep 8000 & worker=$!; echo $worker >/tmp/worker; wait $worker; done";
const PATIENCE: Duration = Duration::from_secs(180);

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

fn digest_of(image: &str) -> String {
    let format = "{{range .RepoDigests}}{{println .}}{{end}}";
    let said = said(&["image", "inspect", "--format", format, image]);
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
        "image": { "reference": IMAGE, "digest": digest_of(IMAGE) },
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
    let digest = digest_of(IMAGE);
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
    let local = |port: u16| {
        json!([{
            "address": "127.0.0.1", "server_port": port, "container_port": 8080,
            "protocol": "tcp",
        }])
    };
    let name = |text: &str| Name::new(text).unwrap();
    let joined = |container: &str| json!([Network::joined_by(&name(container), name("stand"))]);
    for (place, (name, restart, script, ports)) in [
        ("wanted", "always", answering, reached),
        ("older", "always", answering, json!([])),
        ("stopped", "always", answering, local(18082)),
        ("falling", "always", "exit 1", local(18083)),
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
            "networks": match name {
                "older" => json!([{ "name": "stand" }]),
                name => joined(name),
            },
            "ports": ports,
            "restart": restart,
        });
        let request = json!({ "op": op(place), "stack": null, "spec": spec, "start": true });
        let request: Create = serde_json::from_value(request).unwrap();
        let made = server.create(&request).unwrap();
        if name == "stopped" {
            let request = json!({ "op": op(place + 100), "id": made.id, "grace": 1 });
            let request: Stop = serde_json::from_value(request).unwrap();
            server.stop(&request).unwrap();
        }
    }
}

#[test]
#[ignore = "needs the containers of the test above, see hack/containers-stand/reboot.sh"]
fn the_neighbours_are_updated() {
    let digest = digest_of(IMAGE);
    let server = server();
    let listed = server.list().unwrap().containers;
    let mut changes: Vec<(OperationId, Progress)> = ["wanted", "older"]
        .into_iter()
        .enumerate()
        .map(|(place, name)| {
            let found = listed.iter().find(|one| {
                let record = one.record.as_ref();
                !one.is_previous && record.is_some_and(|record| record.name == name)
            });
            let request =
                json!({ "op": op(70 + place), "id": found.unwrap().id, "digest": digest });
            let request: UpdateStart = serde_json::from_value(request).unwrap();
            (op(70 + place), server.update_start(&request).unwrap())
        })
        .collect();
    let started = Instant::now();
    while !changes.is_empty() {
        assert!(started.elapsed() < PATIENCE, "{changes:?}");
        thread::sleep(Duration::from_secs(1));
        for (op, progress) in &mut changes {
            match server.advance(op, SystemTime::now()) {
                Ok(next) => *progress = next,
                Err(refused) => assert!(refused.is_passing(), "{refused}"),
            }
        }
        changes.retain(|(_, progress)| match progress {
            Progress::Finished(Outcome::Done(_)) => false,
            Progress::Finished(Outcome::Failed(failure)) => panic!("{failure:?}"),
            Progress::Going { .. } | Progress::Waiting { .. } => true,
        });
    }
}

#[test]
#[ignore = "needs a foreign container with a volume, see hack/containers-stand/reboot.sh"]
fn a_foreign_container_is_being_taken_over() {
    let (name, writer) = (given("KEEL_TEST_NAME"), given("KEEL_TEST_WRITER"));
    let operation = op(given("KEEL_TEST_OPERATION").parse().unwrap());
    let spec = json!({
        "name": name,
        "image": { "reference": IMAGE, "digest": digest_of(IMAGE) },
        "command": ["sh", "-c", writer],
        "volumes": [{ "name": name, "target": "/data" }],
        "health": {
            "test": ["CMD", "test", "-e", "/data/ready"],
            "interval": 1, "timeout": 5, "retries": 3, "start_period": 1200,
        },
        "stop_grace_period": 1,
        "restart": "always",
    });
    let id = said(&["inspect", "--format", "{{.Id}}", &name]);
    let request = json!({ "op": operation, "id": id, "spec": spec });
    let request: Adopt = serde_json::from_value(request).unwrap();
    let begun = server().adopt(&request).unwrap();
    assert_eq!(begun, Progress::Going { step: Step::Check });
}

#[test]
#[ignore = "needs a server set up by keel containers setup, see hack/containers-stand/checks/85-signals.sh"]
fn the_containers_that_signal_each_other() {
    let server = server();
    let worker = json!(["sh", "-c", WORKER]);
    let variable = |name: &str, value: &str| json!([{ "name": name, "value": value }]);
    let empty = variable("MARIADB_ALLOW_EMPTY_ROOT_PASSWORD", "1");
    let trust = variable("POSTGRES_HOST_AUTH_METHOD", "trust");
    for (place, (name, image, command, variables)) in [
        ("signals-a", IMAGE, worker.clone(), json!([])),
        ("signals-b", IMAGE, worker, json!([])),
        ("signals-mariadb", MARIADB, json!([]), empty),
        ("signals-postgres", POSTGRES, json!([]), trust),
        ("signals-redis", REDIS, json!([]), json!([])),
    ]
    .into_iter()
    .enumerate()
    {
        let spec = json!({
            "name": name,
            "image": { "reference": image, "digest": digest_of(image) },
            "command": command,
            "variables": variables,
            "init": image == IMAGE,
            "cpu_millis": 500,
            "restart": "always",
        });
        let request = json!({ "op": op(80 + place), "stack": null, "spec": spec, "start": true });
        let request: Create = serde_json::from_value(request).unwrap();
        server.create(&request).unwrap();
    }
}
