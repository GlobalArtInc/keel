mod change;
mod closed;
mod creation;
mod fake;
mod held;
mod keeper;
mod operations;
mod podman;
mod steps;

use std::fs::{self, Permissions};
use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use fake::{DIGESTS, Fake, REMAP, REPOSITORY};
use keel_containers_agent::{
    BusyPorts, Create, Interface, NameServer, Paths, Refused, Server, System,
};
use keel_containers_engine::Kind;
use keel_containers_rules::names::{ContainerId, OperationId};
use keel_containers_rules::policy::{Policy, Span};
use keel_containers_rules::ports::{Protocol, Published, Taken};
use nix::unistd::geteuid;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const SECRET: &str = "hunter2-correct-horse";
const STACKS: &str = "/srv/containers";

#[derive(Clone, Default)]
struct Ports {
    interfaces: Arc<Mutex<Option<Vec<Interface>>>>,
    busy: Arc<Mutex<Vec<Taken>>>,
    guarded: Arc<Mutex<Vec<Published>>>,
    closed: Arc<Mutex<Vec<Taken>>>,
    is_broken: Arc<AtomicBool>,
    is_ending: Arc<AtomicBool>,
    is_off: Arc<AtomicBool>,
    is_deaf: Arc<AtomicBool>,
    is_restarting: Arc<AtomicBool>,
    is_raising: Arc<AtomicBool>,
    restarted: Arc<Mutex<Vec<Kind>>>,
    refreshed: Arc<Mutex<Vec<Kind>>>,
    revision: Arc<Mutex<Option<u64>>>,
    loaded: Arc<Mutex<Vec<String>>>,
    is_unloadable: Arc<AtomicBool>,
    is_meddled_with: Arc<AtomicBool>,
}

impl System for Ports {
    fn addresses_of(&self, _: &str) -> Result<Vec<IpAddr>, String> {
        Ok(vec![IpAddr::from([192, 0, 2, 10])])
    }

    fn interfaces(&self) -> Result<Vec<Interface>, String> {
        let interfaces = self.interfaces.lock().unwrap().clone();
        interfaces.ok_or_else(|| "the interfaces are not read".to_owned())
    }

    fn busy_ports(&self) -> Result<BusyPorts, String> {
        if self.is_deaf.load(Ordering::SeqCst) {
            return Err("the listeners are not read".to_owned());
        }
        Ok(BusyPorts {
            service: Vec::new(),
            listening: self.busy.lock().unwrap().clone(),
        })
    }

    fn guard_ports(&self, published: &[Published], closed: &[Taken]) -> Result<(), String> {
        if self.is_broken.load(Ordering::SeqCst) {
            return Err("nft is not run".to_owned());
        }
        *self.guarded.lock().unwrap() = published.to_vec();
        *self.closed.lock().unwrap() = closed.to_vec();
        Ok(())
    }

    fn close_ports(&self, closed: &[Taken], lifted: &[Taken]) -> Result<(), String> {
        let mut kept = self.closed.lock().unwrap();
        kept.retain(|one| !lifted.iter().any(|by| by.is_in_the_way_of(one)));
        kept.extend_from_slice(closed);
        Ok(())
    }

    fn restart_engine(&self, engine: Kind) -> Result<(), String> {
        self.restarted.lock().unwrap().push(engine);
        Ok(())
    }

    fn refresh_engine(&self, engine: Kind) -> Result<(), String> {
        self.refreshed.lock().unwrap().push(engine);
        Ok(())
    }

    fn has_guards(&self) -> Result<bool, String> {
        Ok(!self.guarded.lock().unwrap().is_empty())
    }

    fn is_engine_on(&self, _: Kind) -> Result<bool, String> {
        Ok(!self.is_off.load(Ordering::SeqCst))
    }

    fn restarts_at_boot(&self) -> Result<bool, String> {
        Ok(self.is_restarting.load(Ordering::SeqCst))
    }

    fn is_podman_raising(&self) -> Result<bool, String> {
        Ok(self.is_raising.load(Ordering::SeqCst))
    }

    fn is_going_down(&self, _: Kind) -> Result<bool, String> {
        Ok(self.is_ending.load(Ordering::SeqCst))
    }

    fn policy_revision(&self) -> Result<Option<u64>, String> {
        Ok(*self.revision.lock().unwrap())
    }

    fn load_profile(&self, text: &str) -> Result<(), String> {
        if self.is_unloadable.load(Ordering::SeqCst) {
            return Err("the parser is not run".to_owned());
        }
        self.loaded.lock().unwrap().push(text.to_owned());
        let others = u64::from(self.is_meddled_with.load(Ordering::SeqCst));
        if let Some(revision) = self.revision.lock().unwrap().as_mut() {
            *revision += 1 + others;
        }
        Ok(())
    }
}

struct Room {
    temporary: tempfile::TempDir,
    fake: Fake,
    ports: Ports,
}

impl Room {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let top = temporary.path().canonicalize().unwrap();
        let room = Self {
            fake: Fake::serve(&top.join("engine.sock")),
            ports: Ports::default(),
            temporary,
        };
        room.fake.world().base = room.base();
        room.make(STACKS, 0o700);
        room.make("/etc", 0o755);
        room.make(&format!("/var/lib/docker/{REMAP}.{REMAP}"), 0o700);
        let lent = format!("dockremap:{REMAP}:65536\n");
        for (file, text) in [
            ("passwd", "root:x:0:0::/:/bin/sh\n"),
            ("group", "root:x:0:\n"),
            ("subuid", lent.as_str()),
            ("subgid", lent.as_str()),
        ] {
            fs::write(room.base().join("etc").join(file), text).unwrap();
        }
        room
    }

    fn furnish(&self) {
        let mut world = self.fake.world();
        world.put_volume("content");
        world.networks.insert("shop".to_owned(), "a".repeat(64));
    }

    fn top(&self) -> PathBuf {
        self.temporary.path().canonicalize().unwrap()
    }

    fn base(&self) -> PathBuf {
        self.top().join("base")
    }

    fn state(&self) -> PathBuf {
        self.base().join("var/lib/keel-containers")
    }

    fn make(&self, path: &str, mode: u32) {
        let mut whole = self.top();
        for part in ["base"].into_iter().chain(path.split('/')) {
            whole.push(part);
            if !whole.exists() {
                fs::create_dir(&whole).unwrap();
                fs::set_permissions(&whole, Permissions::from_mode(0o755)).unwrap();
            }
        }
        fs::set_permissions(whole, Permissions::from_mode(mode)).unwrap();
    }

    fn listens_as(&self, program: &str, started: u64) {
        let pid = std::process::id();
        let folder = format!("/proc/{pid}");
        self.make(&folder, 0o755);
        let stat = format!("{pid} ({program}) S {}{started} 0 0\n", "0 ".repeat(18));
        fs::write(self.base().join(&folder[1..]).join("stat"), stat).unwrap();
    }

    fn server(&self) -> Server {
        let engine = match self.fake.world().is_podman {
            true => "podman",
            false => "docker",
        };
        self.server_with(json!({ "engine": engine }))
    }

    fn server_with(&self, mut policy: Value) -> Server {
        policy["site_users"] = json!({ "from": REMAP, "to": REMAP + 65_535 });
        self.server_on(policy, Span::new(REMAP, REMAP + 65_535))
    }

    fn server_on(&self, policy: Value, uid_range: Option<Span>) -> Server {
        let paths = Paths {
            state: self.state(),
            base: self.base(),
            docker: self.top().join("engine.sock"),
            podman: self.top().join("engine.sock"),
            owner: geteuid().as_raw(),
        };
        let policy = Policy::parse(&policy).unwrap();
        Server::open(policy, uid_range, paths, Box::new(self.ports.clone())).unwrap()
    }

    fn kept(&self) -> String {
        let mut kept = String::new();
        read_every_file(&self.state(), &mut kept);
        kept
    }
}

fn read_every_file(directory: &Path, kept: &mut String) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            read_every_file(&path, kept);
        } else {
            kept.push_str(&String::from_utf8_lossy(&fs::read(path).unwrap()));
        }
    }
}

fn listens(address: &str, port: u16) -> Taken {
    Taken {
        address: address.parse().unwrap(),
        port,
        protocol: Protocol::Tcp,
    }
}

fn op(number: usize) -> OperationId {
    OperationId::new(format!("01JFZ3QK5V8N2M4R6T7W9XY{number:03}")).unwrap()
}

fn asked<T: DeserializeOwned>(request: Value) -> T {
    serde_json::from_value(request).unwrap()
}

fn key<T>(answer: Result<T, Refused>) -> String {
    match answer {
        Ok(_) => "yes".to_owned(),
        Err(refused) => refused.key().trim_start_matches("containers.").to_owned(),
    }
}

fn plain(name: &str) -> Value {
    json!({
        "name": name,
        "image": { "reference": format!("{REPOSITORY}:6"), "digest": DIGESTS[0] },
        "restart": "always",
    })
}

fn spec() -> Value {
    let mut spec = plain("magazine");
    for (field, value) in [
        (
            "variables",
            json!([
                { "name": "NODE_ENV", "value": "production" },
                { "name": "PASSWORD", "value": SECRET, "secret": true },
            ]),
        ),
        (
            "volumes",
            json!([{ "name": "content", "target": "/var/lib/content" }]),
        ),
        ("networks", json!([{ "name": "shop", "aliases": ["blog"] }])),
        (
            "ports",
            json!([{ "server_port": 18080, "container_port": 80, "protocol": "tcp" }]),
        ),
    ] {
        spec[field] = value;
    }
    spec
}

fn create(number: usize) -> Create {
    asked(json!({ "op": op(number), "stack": "shop", "spec": spec(), "start": true }))
}

fn shop() -> Room {
    let room = Room::new();
    room.furnish();
    room
}

fn shop_on_podman() -> Room {
    let room = Room::new();
    room.make(podman::STORAGE, 0o700);
    room.fake.world().is_podman = true;
    room.furnish();
    room
}

fn own(room: &Room) -> ContainerId {
    room.server().create(&create(1)).unwrap().id.unwrap()
}

fn id(text: &str) -> ContainerId {
    ContainerId::new(text).unwrap()
}

fn alone(inspect: &mut Value) {
    inspect["HostConfig"]["NetworkMode"] = json!("none");
    inspect["NetworkSettings"]["Networks"] = json!({ "none": { "NetworkID": "" } });
}

fn hold_the_socket(inspect: &mut Value) {
    alone(inspect);
    let socket = json!({
        "Type": "bind", "Source": "/run/docker.sock", "Target": "/run/docker.sock",
    });
    inspect["Mounts"] = json!([fake::mounted(&socket)]);
}

fn hold_the_socket_and_the_volume(inspect: &mut Value) {
    hold_the_socket(inspect);
    let volume = json!({ "Type": "volume", "Source": "content", "Target": "/x" });
    let mounts = inspect["Mounts"].as_array_mut().unwrap();
    mounts.push(fake::mounted(&volume));
}

#[test]
fn a_new_port_of_the_name_server_restarts_podman_once_and_leaves_docker_alone() {
    for (room, expected) in [(shop_on_podman(), vec![Kind::Podman]), (shop(), vec![])] {
        let file = NameServer::under(room.base()).file();
        for _ in 0..2 {
            room.server().move_name_server();
            assert_eq!(*room.ports.refreshed.lock().unwrap(), expected);
            assert_eq!(file.exists(), !expected.is_empty());
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_engine_tells_of_itself_once_until_it_is_started_anew() {
    const TOLD: [&str; 3] = ["version", "info", "libpod/info"];
    let room = shop_on_podman();
    let look = || room.server().list().map(drop);
    let reads = || {
        let reads = std::mem::take(&mut room.fake.world().reads);
        let count = |path: &str| reads.iter().filter(|read| *read == path).count();
        (count("_ping"), TOLD.map(count))
    };
    let look_twice = || {
        look().unwrap();
        look().unwrap();
        reads()
    };
    assert_eq!(look_twice(), (2, [2, 2, 2]));
    for started in [7, 8] {
        room.listens_as("podman", started);
        assert_eq!(look_twice(), (2, [1, 1, 1]), "{started}");
        assert_eq!(look_twice(), (2, [0, 0, 0]), "{started}");
    }
    for (path, started) in TOLD.into_iter().zip(9..) {
        room.listens_as("podman", started);
        room.fake.world().silent = Some(path.to_owned());
        assert!(look().is_err(), "{path}");
        room.fake.world().silent = None;
        reads();
        let (_, told) = look_twice();
        let missed = TOLD.iter().position(|told| *told == path).unwrap();
        assert_eq!(told[missed], 1, "{path}");
        assert_eq!(look_twice(), (2, [0, 0, 0]), "{path}");
    }
    room.listens_as("systemd", 12);
    assert_eq!(look_twice(), (2, [2, 2, 2]));
}

#[test]
fn a_server_serves_many_calls_at_once() {
    fn is_shared<T: Send + Sync>() {}
    is_shared::<Server>();
}
