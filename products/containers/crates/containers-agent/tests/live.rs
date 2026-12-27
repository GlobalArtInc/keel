use std::fs;
use std::io::{ErrorKind, Read};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use keel_containers_agent::{
    BusyPorts, Interface, Keeper, Machine, Moment, Outcome, Paths, Progress, Refused, Server,
    System, VolumeView, Which,
};
use keel_containers_engine::Kind;
use keel_containers_rules::names::{ContainerId, OperationId};
use keel_containers_rules::policy::Policy;
use keel_containers_rules::ports::{Published, Taken};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const REPOSITORY: &str = "mirror.gcr.io/library/alpine";
const SECRET: &str = "hunter2-correct-horse";
const PATIENCE: Duration = Duration::from_secs(180);

struct Nothing(Machine);

impl System for Nothing {
    fn addresses_of(&self, _: &str) -> Result<Vec<IpAddr>, String> {
        Ok(Vec::new())
    }

    fn interfaces(&self) -> Result<Vec<Interface>, String> {
        self.0.interfaces()
    }

    fn busy_ports(&self) -> Result<BusyPorts, String> {
        self.0.busy_ports()
    }

    fn guard_ports(&self, published: &[Published], closed: &[Taken]) -> Result<(), String> {
        self.0.guard_ports(published, closed)
    }

    fn restart_engine(&self, _: Kind) -> Result<(), String> {
        Err("the live engine stays as it is".to_owned())
    }

    fn is_engine_on(&self, _: Kind) -> Result<bool, String> {
        Ok(true)
    }
}

struct Live {
    engine: String,
    server: Server,
}

impl Live {
    fn open() -> Self {
        let engine = std::env::var("KEEL_TEST_ENGINE").expect("KEEL_TEST_ENGINE");
        let policy = Policy::parse(
            &json!({ "engine": engine, "site_users": { "from": 100_000, "to": 165_535 } }),
        )
        .unwrap();
        let system = Box::new(Nothing(Machine::new(policy.clone(), "/")));
        let server = Server::open(policy, None, Paths::default(), system).unwrap();
        server.recover(SystemTime::now()).unwrap();
        server.settle().unwrap();
        Self { engine, server }
    }

    fn cli(&self, arguments: &[&str]) -> String {
        let said = Command::new(&self.engine).args(arguments).output().unwrap();
        let errors = String::from_utf8_lossy(&said.stderr);
        assert!(said.status.success(), "{arguments:?}: {errors}");
        String::from_utf8(said.stdout).unwrap().trim().to_owned()
    }

    fn digest(&self, tag: &str) -> String {
        let name = format!("{REPOSITORY}:{tag}");
        let format = "{{range .RepoDigests}}{{println .}}{{end}}";
        let digests = self.cli(&["image", "inspect", "--format", format, &name]);
        let (_, digest) = digests.lines().next().unwrap().split_once('@').unwrap();
        digest.to_owned()
    }

    fn finish(&self, number: u32, begun: Result<Progress, Refused>) -> ContainerId {
        match self.end(number, begun) {
            Outcome::Done(done) => done.id.unwrap(),
            Outcome::Failed(failure) => panic!("{failure:?}"),
        }
    }

    fn end(&self, number: u32, begun: Result<Progress, Refused>) -> Outcome {
        let started = Instant::now();
        let mut progress = begun.unwrap();
        while started.elapsed() < PATIENCE {
            if let Progress::Finished(outcome) = progress {
                return outcome;
            }
            thread::sleep(Duration::from_millis(500));
            progress = self.server.advance(&op(number), SystemTime::now()).unwrap();
        }
        panic!("the change never ends: {progress:?}");
    }

    fn running(&self) -> Vec<String> {
        let listed = self.server.list().unwrap();
        assert!(listed.missing.is_empty() && listed.broken.is_empty());
        let running = listed.containers.into_iter().filter(|one| one.running);
        running.map(|one| one.id).collect()
    }

    fn image_with_an_annotation(&self) -> String {
        let folder = tempfile::tempdir().unwrap();
        let recipe = format!("FROM {REPOSITORY}:3.20\n");
        fs::write(folder.path().join("Containerfile"), recipe).unwrap();
        let name = format!("{REPOSITORY}:annotated");
        let folder = folder.path().to_str().unwrap();
        self.cli(&[
            "build",
            "--annotation",
            "run.oci.keep_original_groups=1",
            "--tag",
            &name,
            folder,
        ]);
        let format = "{{json .Annotations}}";
        let annotations = self.cli(&["image", "inspect", "--format", format, &name]);
        assert!(annotations.contains("run.oci."), "{annotations}");
        name
    }

    fn volume(&self, name: &str) -> Option<VolumeView> {
        let mut volumes = self.server.volume_list().unwrap().into_iter();
        volumes.find(|volume| volume.name == name)
    }
}

fn the_bridge_of_a_network_is_not_among_the_addresses_of_the_server(live: &Live) {
    let format = match live.engine.as_str() {
        "podman" => "{{(index .Subnets 0).Gateway}}",
        _ => "{{(index .IPAM.Config 0).Gateway}}",
    };
    let bridge = live.cli(&["network", "inspect", "--format", format, "shop"]);
    let bridge: IpAddr = bridge.parse().unwrap();
    TcpListener::bind((bridge, 0)).unwrap();
    let addresses = live.server.addresses().unwrap().addresses;
    assert!(!addresses.is_empty());
    assert!(!addresses.contains(&bridge), "{addresses:?}");
}

fn op(number: u32) -> OperationId {
    OperationId::new(format!("01JFZ3QK5V8N2M4R6T7W9XY{number:03}")).unwrap()
}

fn asked<T: DeserializeOwned>(request: Value) -> T {
    serde_json::from_value(request).unwrap()
}

fn spec(name: &str, digest: &str, script: &str) -> Value {
    json!({
        "name": name,
        "image": { "reference": format!("{REPOSITORY}:3.20"), "digest": digest },
        "command": ["sh", "-c", script],
        "health": { "test": ["CMD", "true"], "interval": 1, "timeout": 5, "retries": 3 },
        "init": true,
        "stop_grace_period": 5,
        "memory": 64 << 20,
        "restart": "always",
    })
}

fn port(number: u16) -> Value {
    json!({ "server_port": number, "container_port": number - 18_000, "protocol": "tcp" })
}

fn conf(content: &str) -> Value {
    json!([
        { "name": "app.conf", "target": "/etc/app.conf", "content": content },
        { "name": "token", "target": "/etc/token", "content": null, "secret": true },
    ])
}

fn the_ports_and_files_of_a_container_are_changed(live: &Live) {
    let server = &live.server;
    let told = |id: &ContainerId| {
        let script = "echo \"$PASSWORD\"; cat /etc/app.conf; echo; cat /etc/token";
        let said = live.cli(&["exec", id.as_str(), "sh", "-c", script]);
        (live.cli(&["port", id.as_str()]), said)
    };
    let mut wanted = spec("kiosk", &live.digest("3.20"), "exec sleep 900");
    wanted["health"]["test"] = json!(["CMD", "grep", "-q", "good", "/etc/app.conf"]);
    wanted["variables"] = json!([{ "name": "PASSWORD", "value": SECRET, "secret": true }]);
    wanted["networks"] = json!([{ "name": "shop" }]);
    wanted["ports"] = json!([port(18080)]);
    wanted["files"] = json!([{ "name": "app.conf", "target": "/etc/app.conf" }]);
    wanted["secrets"] = json!([{ "name": "token", "target": "/etc/token" }]);
    let files = json!([
        { "name": "app.conf", "content": "good one" },
        { "name": "token", "content": "kept", "secret": true },
    ]);
    let request = json!({ "op": op(30), "spec": wanted, "files": files, "start": true });
    let first = server.create(&asked(request)).unwrap().id.unwrap();
    assert_eq!(told(&first).1, format!("{SECRET}\ngood one\nkept"));

    let another = TcpListener::bind(("127.0.0.1", 18090)).unwrap();
    let busy = json!({ "op": op(31), "id": first, "ports": [port(18090)] });
    let refused = server.change(&asked(busy)).unwrap_err();
    assert_eq!(refused.refusals()[0].key, "containers.refusal.port_taken");
    assert_eq!(live.running(), [first.as_str()]);
    drop(another);

    let edit = json!({
        "op": op(32), "id": first, "ports": [port(18080), port(18081)], "files": conf("good two"),
    });
    let second = live.finish(32, server.change(&asked(edit)));
    assert_eq!(live.running(), [second.as_str()]);
    let after = told(&second);
    for place in ["127.0.0.1:18080", "127.0.0.1:18081"] {
        assert!(after.0.contains(place), "{}", after.0);
    }
    assert_eq!(after.1, format!("{SECRET}\ngood two\nkept"));
    let read = json!({ "id": second, "name": "app.conf" });
    let read = server.file_read(&asked(read)).unwrap();
    assert_eq!(read.content.as_str(), "good two");

    let broken = json!({
        "op": op(33), "id": second, "ports": [port(18082)], "files": conf("broken"),
    });
    let Outcome::Failed(failure) = live.end(33, server.change(&asked(broken))) else {
        panic!("a container that is not healthy has taken the place of a healthy one");
    };
    assert_eq!(failure.key(), "containers.failed.unhealthy");
    assert_eq!(live.running(), [second.as_str()]);
    assert_eq!(told(&second), after);
    let remove = json!({ "op": op(34), "container": Which::Id(second) });
    server.remove(&asked(remove)).unwrap();
    assert!(server.list().unwrap().containers.is_empty());
}

fn a_port_is_opened_on_an_address_of_the_server_and_closed_again(live: &Live) {
    let server = &live.server;
    let mut addresses = server.addresses().unwrap().addresses.into_iter();
    let address = addresses.find(IpAddr::is_ipv4).unwrap().to_string();
    let (outside, local) = ((address.as_str(), 18080), ("127.0.0.1", 18080));
    let closed_port = json!({ "server_port": 18080, "container_port": 8080, "protocol": "tcp" });
    let mut open_port = closed_port.clone();
    open_port["address"] = json!(address);
    let script = "exec nc -lk -p 8080 -e echo answers";
    let mut wanted = spec("kiosk", &live.digest("3.20"), script);
    wanted["networks"] = json!([{ "name": "shop" }]);
    wanted["ports"] = json!([closed_port]);
    let request = json!({ "op": op(50), "spec": wanted, "start": true });
    let first = server.create(&asked(request)).unwrap().id.unwrap();
    until_it_answers(local);
    assert_eq!(said_at(outside), Err(ErrorKind::ConnectionRefused));

    let open = json!({ "op": op(51), "id": first, "ports": [open_port] });
    let opened = live.finish(51, server.change(&asked(open)));
    assert_eq!(live.running(), [opened.as_str()]);
    until_it_answers(outside);
    let places = live.cli(&["port", opened.as_str()]);
    assert_eq!(places, format!("8080/tcp -> {address}:18080"));
    assert_eq!(said_at(local), Err(ErrorKind::ConnectionRefused));

    let lost = json!({
        "address": "192.0.2.10", "server_port": 18081, "container_port": 8081, "protocol": "tcp",
    });
    let more = json!({ "op": op(52), "id": opened, "ports": [open_port, lost] });
    let refused = server.change(&asked(more)).unwrap_err();
    assert_eq!(refused.key(), "containers.failed.address_gone");
    assert_eq!(live.running(), [opened.as_str()]);
    assert_eq!(said_at(outside), Ok("answers".to_owned()));

    let close = json!({ "op": op(53), "id": opened, "ports": [closed_port] });
    let closed = live.finish(53, server.change(&asked(close)));
    assert_eq!(live.running(), [closed.as_str()]);
    until_it_answers(local);
    assert_eq!(said_at(outside), Err(ErrorKind::ConnectionRefused));

    let revert = json!({ "op": op(54), "id": closed });
    let returned = live.finish(54, server.update_revert(&asked(revert)));
    assert_eq!(returned, opened);
    assert_eq!(live.running(), [opened.as_str()]);
    until_it_answers(outside);

    let remove = json!({ "op": op(55), "container": Which::Id(opened) });
    server.remove(&asked(remove)).unwrap();
    assert!(server.list().unwrap().containers.is_empty());
}

fn a_prepared_container_lets_its_port_go_when_it_is_stopped(live: &Live) {
    let image = format!("{REPOSITORY}:3.20");
    let place = ("127.0.0.1", 18083);
    let publish = format!("{}:{}:80", place.0, place.1);
    let id = live.cli(&["create", "--publish", &publish, &image, "sleep", "900"]);
    live.cli(&["init", &id]);
    let state = || live.cli(&["inspect", "--format", "{{.State.Status}}", &id]);
    assert_eq!(state(), "initialized");
    assert!(TcpListener::bind(place).is_err());
    let stop = json!({ "op": op(23), "id": id, "grace": 0 });
    live.server.stop(&asked(stop)).unwrap();
    assert_eq!(state(), "exited");
    drop(TcpListener::bind(place).unwrap());
    live.cli(&["rm", &id]);
}

fn said_at(place: (&str, u16)) -> Result<String, ErrorKind> {
    let mut stream = TcpStream::connect(place).map_err(|error| error.kind())?;
    let patience = Some(Duration::from_secs(2));
    stream.set_read_timeout(patience).unwrap();
    let mut said = String::new();
    let read = stream.read_to_string(&mut said);
    read.map_err(|error| error.kind())?;
    Ok(said.trim().to_owned())
}

fn until_it_answers(place: (&str, u16)) {
    let started = Instant::now();
    while said_at(place) != Ok("answers".to_owned()) {
        assert!(started.elapsed() < PATIENCE, "{:?}", said_at(place));
        thread::sleep(Duration::from_millis(200));
    }
}

fn service() -> Keeper {
    Keeper::begin(Arc::new(Live::open().server), Moment::clock()).unwrap()
}

fn a_port_is_refused_while_no_container_answers_on_it(live: &Live) {
    let place = ("127.0.0.1", 18084);
    let answers = || until_it_answers(place);
    let refuses_a_stranger = || {
        let started = Instant::now();
        let stranger = loop {
            match TcpListener::bind(place) {
                Ok(stranger) => break stranger,
                Err(error) => assert!(started.elapsed() < PATIENCE, "{error}"),
            }
            thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(said_at(place), Err(ErrorKind::ConnectionRefused));
        stranger
    };
    let server = &live.server;
    let network = json!({ "op": op(45), "name": "shop" });
    server.network_create(&asked(network)).unwrap();
    let script = "exec nc -lk -p 8080 -e echo answers";
    let mut wanted = spec("answering", &live.digest("3.20"), script);
    wanted["networks"] = json!([{ "name": "shop" }]);
    let port = json!({ "server_port": place.1, "container_port": 8080, "protocol": "tcp" });
    wanted["ports"] = json!([port]);
    let request = json!({ "op": op(40), "spec": wanted, "start": true });
    let id = server.create(&asked(request)).unwrap().id.unwrap();
    answers();
    let stop = json!({ "op": op(41), "id": id });
    server.stop(&asked(stop)).unwrap();
    drop(refuses_a_stranger());
    let start = json!({ "op": op(42), "id": id });
    server.start(&asked(start)).unwrap();
    answers();
    let update = json!({ "op": op(43), "id": id, "digest": live.digest("3.21") });
    let id = live.finish(43, server.update_start(&asked(update)));
    answers();

    live.cli(&["kill", id.as_str()]);
    let started = Instant::now();
    let is_patient = || assert!(started.elapsed() < PATIENCE);
    while !live.running().is_empty() {
        is_patient();
        thread::sleep(Duration::from_millis(100));
    }
    let mut keeper = service();
    let stranger = refuses_a_stranger();
    keeper.pass();
    assert!(live.running().is_empty());
    assert_eq!(said_at(place), Err(ErrorKind::ConnectionRefused));
    let problems = server.problems().unwrap();
    let is_told = |key: &str| problems.iter().any(|one| one.failure.key() == key);
    assert!(is_told("containers.failed.port_held"), "{problems:?}");
    drop(stranger);
    while live.running().is_empty() {
        is_patient();
        thread::sleep(Duration::from_millis(500));
        keeper.pass();
    }
    answers();

    let remove = json!({ "op": op(44), "container": Which::Id(id) });
    server.remove(&asked(remove)).unwrap();
    let _stranger = refuses_a_stranger();

    let flushed = Command::new("nft").args(["flush", "ruleset"]).status();
    assert!(flushed.unwrap().success());
    drop(TcpStream::connect(place).unwrap());
    service();
    assert_eq!(said_at(place), Err(ErrorKind::ConnectionRefused));
}

#[test]
#[ignore = "needs a server with a live engine, see tests/live.sh"]
fn a_container_is_made_updated_returned_and_a_foreign_one_is_taken_over() {
    let live = Live::open();
    let server = &live.server;
    let info = server.engine_info().unwrap();
    assert_eq!(info.kind, live.engine);
    assert!(!info.shares_ids, "{info:?}");

    server
        .volume_create(&asked(json!({ "op": op(1), "name": "content" })))
        .unwrap();
    server
        .network_create(&asked(json!({ "op": op(2), "name": "shop" })))
        .unwrap();
    let script = "echo \"$PASSWORD\" >>/content/passwords; exec sleep 900";
    let mut wanted = spec("magazine", &live.digest("3.20"), script);
    wanted["variables"] = json!([{ "name": "PASSWORD", "value": SECRET, "secret": true }]);
    wanted["volumes"] = json!([{ "name": "content", "target": "/content" }]);
    wanted["networks"] = json!([{ "name": "shop", "aliases": ["blog"] }]);
    wanted["ports"] = json!([{ "server_port": 18080, "container_port": 80, "protocol": "tcp" }]);
    let request = json!({ "op": op(3), "stack": "shop", "spec": wanted, "start": true });
    let done = server.create(&asked(request.clone())).unwrap();
    assert_eq!(server.create(&asked(request)).unwrap(), done);
    let first = done.id.unwrap();
    assert_eq!(live.running(), [first.as_str()]);
    the_bridge_of_a_network_is_not_among_the_addresses_of_the_server(&live);

    let neighbour = TcpListener::bind(("127.0.0.2", 18080)).unwrap();
    let update = json!({ "op": op(4), "id": first, "digest": live.digest("3.21") });
    let second = live.finish(4, server.update_start(&asked(update)));
    drop(neighbour);
    assert_eq!(live.running(), [second.as_str()]);
    let release = ["exec", second.as_str(), "cat", "/etc/alpine-release"];
    assert!(live.cli(&release).starts_with("3.21."));
    let passwords = ["exec", second.as_str(), "cat", "/content/passwords"];
    assert_eq!(live.cli(&passwords), format!("{SECRET}\n{SECRET}"));

    let revert = json!({ "op": op(5), "id": second });
    let returned = live.finish(5, server.update_revert(&asked(revert)));
    assert_eq!(returned, first);
    assert_eq!(live.running(), [first.as_str()]);

    let stop = json!({ "op": op(6), "id": first });
    server.stop(&asked(stop)).unwrap();
    assert!(live.running().is_empty());
    let start = json!({ "op": op(7), "id": first });
    server.start(&asked(start)).unwrap();
    assert_eq!(live.running(), [first.as_str()]);

    let script = "echo kept >/data/file; exec sleep 900";
    let image = format!("{REPOSITORY}:3.20");
    live.cli(&[
        "run",
        "--detach",
        "--name",
        "legacy",
        "--init",
        "--volume",
        "legacy:/data",
        "--publish",
        "18081:80",
        &image,
        "sh",
        "-c",
        script,
    ]);
    let inspect = ["inspect", "--format", "{{.Id}}", "legacy"];
    let legacy = ContainerId::new(live.cli(&inspect)).unwrap();
    let mut wanted = spec("legacy", &live.digest("3.20"), "exec sleep 900");
    wanted["volumes"] = json!([{ "name": "legacy", "target": "/data" }]);
    wanted["networks"] = json!([{ "name": "shop" }]);
    wanted["ports"] = json!([{ "server_port": 18081, "container_port": 80, "protocol": "tcp" }]);
    let adopt = json!({ "op": op(8), "id": legacy, "spec": wanted });
    let taken = live.finish(8, server.adopt(&asked(adopt)));
    assert_eq!(live.running().len(), 2);
    let places = live.cli(&["port", taken.as_str()]);
    assert_eq!(places, "80/tcp -> 127.0.0.1:18081");
    let script = "echo more >>/data/file && cat /data/file";
    let kept = ["exec", taken.as_str(), "sh", "-c", script];
    assert_eq!(live.cli(&kept), "kept\nmore");
    assert!(live.volume("legacy").unwrap().is_ours);
    let listed = server.list().unwrap();
    assert!(listed.containers.iter().all(|one| one.record.is_some()));

    for (number, id) in [(9, first), (10, taken)] {
        let container = Which::Id(id);
        let remove = json!({ "op": op(number), "container": container });
        server.remove(&asked(remove)).unwrap();
    }
    assert!(server.list().unwrap().containers.is_empty());
    for (number, name) in [(11, "content"), (12, "legacy")] {
        let remove = json!({ "op": op(number), "name": name });
        server.volume_remove(&asked(remove)).unwrap();
        assert!(live.volume(name).is_none());
    }

    the_ports_and_files_of_a_container_are_changed(&live);
    a_port_is_opened_on_an_address_of_the_server_and_closed_again(&live);

    let mut wanted = spec("waiting", &live.digest("3.20"), "exec sleep 900");
    wanted["networks"] = json!([{ "name": "shop" }]);
    wanted["ports"] = json!([{ "server_port": 18080, "container_port": 80, "protocol": "tcp" }]);
    let request = json!({ "op": op(18), "spec": wanted, "start": false });
    let waiting = server.create(&asked(request)).unwrap().id.unwrap();
    assert!(live.running().is_empty());
    let update = json!({ "op": op(19), "id": waiting, "digest": live.digest("3.21") });
    let updated = live.finish(19, server.update_start(&asked(update)));
    let start = json!({ "op": op(20), "id": updated });
    server.start(&asked(start)).unwrap();
    assert_eq!(live.running(), [updated.as_str()]);
    let revert = json!({ "op": op(21), "id": updated });
    let returned = live.finish(21, server.update_revert(&asked(revert)));
    assert_eq!(returned, waiting);
    assert_eq!(live.running(), [waiting.as_str()]);
    let remove = json!({ "op": op(22), "container": Which::Id(waiting) });
    server.remove(&asked(remove)).unwrap();
    assert!(server.list().unwrap().containers.is_empty());

    let networks = server.network_list().unwrap();
    let shop = networks.iter().find(|network| network.name == "shop");
    let remove = json!({ "op": op(13), "id": shop.unwrap().id });
    server.network_remove(&asked(remove)).unwrap();

    let made_by = format!("keel.operation={}", op(16).as_str());
    live.cli(&[
        "volume", "create", "--label", &made_by, "--label", "other=1", "again",
    ]);
    let again = json!({ "op": op(16), "name": "again" });
    server.volume_create(&asked(again)).unwrap();
    assert!(live.volume("again").unwrap().is_ours);
    let remove = json!({ "op": op(17), "name": "again" });
    server.volume_remove(&asked(remove)).unwrap();

    if live.engine == "podman" {
        a_prepared_container_lets_its_port_go_when_it_is_stopped(&live);
        let image = live.image_with_an_annotation();
        let mut wanted = spec("annotated", &live.digest("annotated"), "exec sleep 900");
        wanted["image"]["reference"] = json!(image);
        let request = json!({ "op": op(14), "spec": wanted });
        let made = server.create(&asked(request)).unwrap().id.unwrap();
        let format = "{{json .Config.Annotations}}";
        let annotations = live.cli(&["inspect", "--format", format, made.as_str()]);
        assert!(!annotations.contains("run.oci."), "{annotations}");
        let remove = json!({ "op": op(15), "container": { "id": made } });
        server.remove(&asked(remove)).unwrap();
    }

    a_port_is_refused_while_no_container_answers_on_it(&live);
}
