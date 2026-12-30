use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use ipnet::IpNet;
use keel::prelude::*;
use keel_guard_agent::{
    Bridges, Connection, Facts, Guard, Listener, Release, Route, Seat, Ssh, System,
};
use keel_guard_rules::foreign::Signs;
use keel_guard_rules::loaded::{Opened, Phase, Table};
use keel_guard_rules::rules::Protocol;
use keel_guard_rules::table::{Times, VersionId};
use tempfile::TempDir;

use crate::duty::{Watch, Watched, tend};
use crate::ops::all;

const NEW_ADMIN: &str = "198.51.100.10:50001";
const TRIAL: u32 = 120;

thread_local! {
    static CURRENT: RefCell<Option<(PathBuf, Fake)>> = const { RefCell::new(None) };
}

#[derive(Clone, Default)]
pub(crate) struct Fake(Rc<RefCell<Kernel>>);

#[derive(Default)]
struct Kernel {
    loaded: Option<(VersionId, bool)>,
    loads: usize,
    refuses: bool,
    has_ufw: bool,
    opened: Vec<Opened>,
    facts: Facts,
}

pub(crate) struct World {
    kernel: Fake,
    watch: Arc<Watch>,
    _temporary: TempDir,
}

pub(crate) struct Scope(pub(crate) Value);

impl AgentScope for Scope {
    fn product(&self) -> &str {
        crate::ID
    }

    fn policy(&self) -> &Value {
        &self.0
    }

    fn resolve(&self, _: &str, _: &str) -> Result<PathBuf, AgentOpError> {
        Err(AgentOpError::new("host.error.policy", "no roots"))
    }

    fn caller_uid(&self) -> u32 {
        990
    }
}

struct Itself(Scope);

impl AgentSelf for Itself {
    fn scope(&self) -> &dyn AgentScope {
        &self.0
    }

    fn call(&self, op: &str, _: Value) -> Result<Value, AgentOpError> {
        Err(AgentOpError::new("host.error.unavailable", op))
    }

    fn uptime(&self) -> Duration {
        Duration::from_secs(3600)
    }

    fn stopping(&self) -> bool {
        false
    }
}

fn facts() -> Facts {
    let port = |number: u16| number.try_into().unwrap();
    let listeners = [22, 1500, 1501].map(|number| Listener {
        protocol: Protocol::Tcp,
        address: "0.0.0.0".parse().unwrap(),
        port: port(number),
        program: None,
        unit: None,
        is_container: false,
        is_own_request: false,
    });
    let connection = |port, peer: &str| Connection {
        port,
        peer: peer.parse().unwrap(),
    };
    Facts {
        listeners: listeners.into(),
        connections: vec![
            connection(1500, "198.51.100.10:50000"),
            connection(1500, NEW_ADMIN),
            connection(22, "198.51.100.20:40000"),
        ],
        ssh: Ssh {
            is_installed: true,
            is_running: true,
            is_unheard: false,
            ports: BTreeSet::from([port(22)]),
        },
        panel: BTreeSet::from([port(1500)]),
        nodes: BTreeSet::from([port(1501)]),
        routes: vec![Route {
            network: "0.0.0.0/0".parse().unwrap(),
            is_card: true,
        }],
        bridges: Bridges::default(),
        ..Facts::default()
    }
}

impl World {
    pub(crate) fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap().join("guard");
        let kernel = Fake::default();
        kernel.0.borrow_mut().facts = facts();
        CURRENT.set(Some((root, kernel.clone())));
        Self {
            kernel,
            watch: Arc::default(),
            _temporary: temporary,
        }
    }

    pub(crate) fn guards() -> fn(BTreeSet<IpNet>) -> Guard<Fake> {
        |always_from| {
            let (root, kernel) = CURRENT.with_borrow(Clone::clone).unwrap();
            let owner = fs::metadata(root.parent().unwrap()).unwrap().uid();
            Guard::new(kernel, always_from)
                .at(root, owner)
                .timed(Times::default(), Duration::from_millis(50))
        }
    }

    pub(crate) fn ask(&self, class: &Value, op: &str, args: Value) -> Result<Value, AgentOpError> {
        all(Self::guards(), &self.watch)
            .iter()
            .find(|one| one.name() == op)
            .unwrap()
            .run(&Scope(class.clone()), args)
    }

    pub(crate) fn turn_on(&self) {
        let manage = json!({ "firewall": "manage" });
        let rules: Value = ["panel", "ssh", "nodes"]
            .iter()
            .map(|name| json!({ "id": name, "what": { "service": name }, "from": "everyone" }))
            .collect();
        let change = json!({ "id": "a", "rules": rules, "arrival": { "peer": NEW_ADMIN } });
        self.ask(&manage, "guard.firewall.change", change).unwrap();
        self.enter(1500);
        let keep = json!({ "id": "a", "arrival": { "peer": NEW_ADMIN } });
        self.ask(&manage, "guard.firewall.keep", keep).unwrap();
    }

    pub(crate) fn enter(&self, to: u16) {
        self.kernel.0.borrow_mut().opened.push(Opened {
            address: "198.51.100.10".parse().unwrap(),
            from: 50001,
            to,
        });
    }

    pub(crate) fn hear(&self, address: &str, program: &str, is_container: bool) {
        self.listen(Protocol::Tcp, address, program, is_container);
    }

    pub(crate) fn hear_datagrams(&self, address: &str, program: &str) {
        self.listen(Protocol::Udp, address, program, false);
    }

    fn listen(&self, protocol: Protocol, address: &str, program: &str, is_container: bool) {
        let address: SocketAddr = address.parse().unwrap();
        self.kernel.0.borrow_mut().facts.listeners.push(Listener {
            protocol,
            address: address.ip(),
            port: address.port().try_into().unwrap(),
            program: Some(program.to_owned()),
            unit: None,
            is_container,
            is_own_request: false,
        });
    }

    pub(crate) fn tend(&self, class: &Value) -> Watched {
        let duty = tend(Self::guards(), Arc::clone(&self.watch));
        duty.run(&Itself(Scope(class.clone())));
        self.watch.last().unwrap()
    }

    pub(crate) fn flush(&self) {
        self.kernel.0.borrow_mut().loaded = None;
    }

    pub(crate) fn refuse_to_load(&self) {
        self.kernel.0.borrow_mut().refuses = true;
    }

    pub(crate) fn meet_another_firewall(&self) {
        self.kernel.0.borrow_mut().has_ufw = true;
    }

    pub(crate) fn is_filtered(&self) -> bool {
        self.kernel.0.borrow().loaded.is_some()
    }

    pub(crate) fn loads(&self) -> usize {
        self.kernel.0.borrow().loads
    }
}

impl System for Fake {
    fn release(&self) -> Result<Release, String> {
        Ok(Release {
            id: "debian".to_owned(),
            version: "13".to_owned(),
            name: "Debian 13".to_owned(),
        })
    }

    fn boot(&self) -> Result<String, String> {
        Ok("1".to_owned())
    }

    fn table(&self) -> Result<Table, String> {
        let kernel = self.0.borrow();
        Ok(match &kernel.loaded {
            None => Table::Absent,
            Some((id, is_trial)) => Table::Loaded {
                id: id.clone(),
                phase: if *is_trial {
                    Phase::Trial { left: TRIAL }
                } else {
                    Phase::Confirmed
                },
                opened: kernel.opened.clone(),
            },
        })
    }

    fn ruleset(&self) -> Result<String, String> {
        Ok(r#"{"nftables":[{"metainfo":{"json_schema_version":1}}]}"#.to_owned())
    }

    fn check(&self, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn load(&self, text: &str) -> Result<(), String> {
        let mut kernel = self.0.borrow_mut();
        kernel.loads += 1;
        if kernel.refuses {
            return Err("not today".to_owned());
        }
        kernel.opened.clear();
        kernel.loaded = text.split_once("chain version_").map(|(_, rest)| {
            let (id, _) = rest.split_once(' ').unwrap();
            (VersionId::new(id).unwrap(), text.contains("set trial {"))
        });
        Ok(())
    }

    fn signs(&self) -> Result<Signs, String> {
        Ok(Signs {
            ufw: self.0.borrow().has_ufw,
            ..Signs::default()
        })
    }

    fn facts(&self) -> Result<Facts, String> {
        Ok(self.0.borrow().facts.clone())
    }

    fn seat(&self, _: u32) -> Result<Seat, String> {
        Err("nobody sits here".to_owned())
    }
}
