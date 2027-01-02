mod change;
mod keep;
mod steps;
mod tend;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use keel_guard_rules::foreign::Signs;
use keel_guard_rules::loaded::{Opened, Phase, Table};
use keel_guard_rules::rules::{Protocol, Rules};
use keel_guard_rules::table::{Times, VersionId};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::faults::planned;
use crate::{
    Arrival, Bridges, Change, Changed, Connection, Facts, Forwarded, Guard, Interface, Keep, Kept,
    Listener, Refused, Release, Route, Seat, Ssh, System,
};

const ADMIN: &str = "198.51.100.10:50000";
const NEW_ADMIN: &str = "198.51.100.10:50001";
const PERSON: &str = "198.51.100.20:40000";
const EMPTY: &str = r#"{"nftables":[{"metainfo":{"json_schema_version":1}}]}"#;

#[derive(Clone)]
struct Kernel {
    id: VersionId,
    ends: Option<u32>,
}

struct World {
    now: u32,
    boot: u32,
    kernel: Option<Kernel>,
    opened: Vec<Opened>,
    facts: Result<Facts, String>,
    release: Result<Release, String>,
    signs: Signs,
    ruleset: Result<String, String>,
    seat: Result<Seat, String>,
    refuses: fn(&str) -> bool,
}

#[derive(Clone)]
struct Fake(Rc<RefCell<World>>);

fn port(number: u16) -> NonZeroU16 {
    NonZeroU16::new(number).unwrap()
}

fn id(text: &str) -> VersionId {
    VersionId::new(text).unwrap()
}

fn socket(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

fn listener(address: &str, protocol: Protocol) -> Listener {
    let address = socket(address);
    Listener {
        protocol,
        address: address.ip(),
        port: port(address.port()),
        program: None,
        unit: None,
        is_container: false,
        is_own_request: false,
    }
}

fn connection(to: u16, peer: &str) -> Connection {
    Connection {
        port: to,
        peer: socket(peer),
    }
}

fn interface(name: &str, network: &str) -> Interface {
    Interface {
        name: name.to_owned(),
        network: network.parse().unwrap(),
    }
}

fn route(network: &str, is_card: bool) -> Route {
    Route {
        network: network.parse().unwrap(),
        is_card,
    }
}

fn facts() -> Facts {
    Facts {
        listeners: ["0.0.0.0:22", "0.0.0.0:1500", "0.0.0.0:1501", "0.0.0.0:443"]
            .map(|address| listener(address, Protocol::Tcp))
            .into(),
        connections: vec![connection(1500, ADMIN), connection(22, PERSON)],
        ssh: Ssh {
            is_installed: true,
            is_running: true,
            is_unheard: false,
            ports: BTreeSet::from([port(22)]),
        },
        panel: BTreeSet::from([port(1500)]),
        nodes: BTreeSet::from([port(1501)]),
        interfaces: vec![
            interface("lo", "127.0.0.1/8"),
            interface("eth0", "192.0.2.1/24"),
            interface("docker0", "172.17.0.1/16"),
        ],
        routes: vec![
            route("0.0.0.0/0", true),
            route("192.0.2.0/24", true),
            route("172.17.0.0/16", false),
        ],
        bridges: Bridges {
            inner: BTreeSet::from(["docker0".to_owned()]),
            uplinks: BTreeSet::new(),
        },
        ..Facts::default()
    }
}

fn release(id: &str, version: &str) -> Release {
    Release {
        id: id.to_owned(),
        version: version.to_owned(),
        name: format!("{id} {version}"),
    }
}

impl Fake {
    fn new() -> Self {
        Self(Rc::new(RefCell::new(World {
            now: 0,
            boot: 1,
            kernel: None,
            opened: Vec::new(),
            facts: Ok(facts()),
            release: Ok(release("debian", "13")),
            signs: Signs::default(),
            ruleset: Ok(EMPTY.to_owned()),
            seat: Err("nobody sits here".to_owned()),
            refuses: |_| false,
        })))
    }
}

fn kernel_of(text: &str, now: u32) -> Option<Kernel> {
    let (_, rest) = text.split_once("chain version_")?;
    let (version, _) = rest.split_once(' ')?;
    Some(Kernel {
        id: id(version),
        ends: text.contains("set trial {").then_some(now + 120),
    })
}

fn step_of(text: &str) -> String {
    match kernel_of(text, 0) {
        None => "load nothing".to_owned(),
        Some(Kernel { id, ends: None }) => format!("load kept {}", id.as_str()),
        Some(Kernel { id, .. }) => format!("load trial {}", id.as_str()),
    }
}

impl System for Fake {
    fn release(&self) -> Result<Release, String> {
        self.0.borrow().release.clone()
    }

    fn boot(&self) -> Result<String, String> {
        Ok(self.0.borrow().boot.to_string())
    }

    fn table(&self) -> Result<Table, String> {
        let world = self.0.borrow();
        Ok(match &world.kernel {
            None => Table::Absent,
            Some(Kernel { id, ends }) => Table::Loaded {
                id: id.clone(),
                phase: match ends {
                    None => Phase::Confirmed,
                    Some(ends) if *ends > world.now => Phase::Trial {
                        left: ends - world.now,
                    },
                    Some(_) => Phase::Expired,
                },
                opened: world.opened.clone(),
            },
        })
    }

    fn ruleset(&self) -> Result<String, String> {
        self.0.borrow().ruleset.clone()
    }

    fn check(&self, text: &str) -> Result<(), String> {
        planned::before("check").map_err(|error| error.to_string())?;
        if (self.0.borrow().refuses)(&step_of(text).replace("load", "check")) {
            return Err("not today".to_owned());
        }
        Ok(())
    }

    fn load(&self, text: &str) -> Result<(), String> {
        let step = step_of(text);
        planned::before(&step).map_err(|error| error.to_string())?;
        let mut world = self.0.borrow_mut();
        if (world.refuses)(&step) {
            return Err("not today".to_owned());
        }
        world.kernel = kernel_of(text, world.now);
        world.opened.clear();
        Ok(())
    }

    fn signs(&self) -> Result<Signs, String> {
        Ok(self.0.borrow().signs)
    }

    fn facts(&self) -> Result<Facts, String> {
        self.0.borrow().facts.clone()
    }

    fn seat(&self, _: u32) -> Result<Seat, String> {
        self.0.borrow().seat.clone()
    }
}

struct Room {
    guard: Guard<Fake>,
    root: PathBuf,
    _temporary: TempDir,
}

fn open(service: &str) -> Value {
    json!({ "id": service, "what": { "service": service }, "from": "everyone" })
}

fn everyone(services: &[&str], ports: &[u16]) -> Rules {
    let named = services.iter().map(|name| open(name));
    let numbered = ports.iter().map(|port| {
        let range = json!([{ "from": port, "to": port }]);
        json!({
            "id": format!("port-{port}"),
            "what": { "ports": { "protocol": "tcp", "ports": range } },
            "from": "everyone",
        })
    });
    serde_json::from_value(named.chain(numbered).collect()).unwrap()
}

fn only(service: &str, network: &str) -> Value {
    json!({ "id": service, "what": { "service": service }, "from": { "only": [network] } })
}

fn usual() -> Rules {
    everyone(&["panel", "ssh", "nodes", "web"], &[])
}

fn narrow() -> Rules {
    everyone(&["panel", "ssh", "nodes"], &[])
}

fn wide() -> Rules {
    everyone(&["panel", "ssh", "nodes", "web"], &[8081])
}

fn arrival(peer: &str) -> Arrival {
    Arrival {
        peer: socket(peer),
        forwarded: None,
    }
}

fn through_proxy(address: &str, to: u16) -> Arrival {
    Arrival {
        peer: socket("127.0.0.1:60000"),
        forwarded: Some(Forwarded {
            address: address.parse().unwrap(),
            port: port(to),
        }),
    }
}

fn guard_at(root: PathBuf, system: Fake) -> Guard<Fake> {
    let owner = nix::unistd::geteuid().as_raw();
    Guard::new(system, BTreeSet::new())
        .at(root, owner)
        .timed(Times::default(), Duration::from_millis(50))
}

impl Room {
    fn another(&self) -> Guard<Fake> {
        guard_at(self.root.clone(), self.guard.system.clone())
    }

    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap().join("guard");
        Self {
            guard: guard_at(root.clone(), Fake::new()),
            root,
            _temporary: temporary,
        }
    }

    fn on() -> Self {
        let room = Self::new();
        room.change("a", usual()).unwrap();
        room.enter();
        room.keep("a").unwrap();
        assert_eq!(room.state(), "current=a | kept a");
        room
    }

    fn trying() -> Self {
        let room = Self::on();
        assert_eq!(
            room.change("b", narrow()).unwrap(),
            Changed::Trial { left: 120 }
        );
        assert_eq!(room.state(), "current=a next=b | trial b");
        room.enter();
        room
    }

    fn change(&self, name: &str, rules: Rules) -> Result<Changed, Refused> {
        self.guard.change(&self.ask(name, rules))
    }

    fn ask(&self, name: &str, rules: Rules) -> Change {
        let current = fs::read_link(self.root.join("current")).ok();
        let current = current.as_deref().and_then(Path::file_name);
        Change {
            id: id(name),
            over: current.map(|name| id(name.to_str().unwrap())),
            rules,
            arrival: Some(arrival(ADMIN)),
            accept: BTreeSet::new(),
        }
    }

    fn enter(&self) {
        self.with(|world| {
            let admin = socket(NEW_ADMIN);
            if let Ok(facts) = &mut world.facts {
                facts.connections.push(connection(1500, NEW_ADMIN));
            }
            world.opened.push(Opened {
                address: admin.ip(),
                from: admin.port(),
                to: 1500,
            });
        });
    }

    fn keep(&self, name: &str) -> Result<Kept, Refused> {
        self.guard.keep(&Keep {
            id: id(name),
            arrival: Some(arrival(NEW_ADMIN)),
        })
    }

    fn with<T>(&self, job: impl FnOnce(&mut World) -> T) -> T {
        job(&mut self.guard.system.0.borrow_mut())
    }

    fn facts(&self, job: impl FnOnce(&mut Facts)) {
        self.with(|world| job(world.facts.as_mut().unwrap()));
    }

    fn pass(&self, seconds: u32) {
        self.with(|world| world.now += seconds);
    }

    fn reboot(&self) {
        let ready = fs::read_to_string(self.root.join("current/rules.nft"));
        self.with(|world| {
            world.boot += 1;
            world.opened.clear();
            world.kernel = match ready {
                Ok(text) => kernel_of(&text, world.now),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => panic!("{error}"),
            };
        });
    }

    fn state(&self) -> String {
        let links = ["current", "next", "expired", "rebooted", "reverted"].iter();
        let links: Vec<String> = links
            .filter_map(|name| {
                let target = fs::read_link(self.root.join(name)).ok()?;
                let id = target.strip_prefix("versions").unwrap().display();
                Some(format!("{name}={id}"))
            })
            .collect();
        let kernel = match self.guard.system.table().unwrap() {
            Table::Absent => "nothing".to_owned(),
            Table::Loaded { id, phase, .. } => {
                let phase = match phase {
                    Phase::Confirmed => "kept",
                    Phase::Trial { .. } => "trial",
                    Phase::Expired => "expired",
                };
                format!("{phase} {}", id.as_str())
            }
            Table::Torn => "torn".to_owned(),
        };
        format!("{} | {kernel}", links.join(" "))
            .trim_start()
            .to_owned()
    }

    fn versions(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.root.join("versions"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}
