use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Arc;

use super::*;
use crate::errors::passing;
use crate::firewall::interface_name;
use crate::hypervisor::Sent;
use crate::names::{MACHINE_FORGET, MACHINE_PUT, MACHINE_QUARANTINE, NET_APPLY};
use crate::ops::machine;
use crate::records::Found;
use crate::scope::{Scope, Site, spec};
use crate::testing::{
    Break, FakeBridges, FakeFacts, FakeFirewall, FakeHypervisor, FakeNeighbours, HypervisorCall,
    blank_disk,
};

const MACHINE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
const DISK: &str = "01ARZ3NDEKTSV4RRFFQ69G5FD1.qcow2";
const VARIABLES: &str = "nvram.fd";
const THE_PANEL_WAITS: Duration = Duration::from_secs(60);
const CHANGES: [&str; 5] = [
    MACHINE_SHUTDOWN,
    MACHINE_STOP,
    MACHINE_RESET,
    MACHINE_REBOOT,
    MACHINE_RESUME,
];

struct Node {
    site: Site,
    parts: Parts,
    hypervisor: FakeHypervisor,
    facts: FakeFacts,
    firewall: FakeFirewall,
}

fn id() -> MachineId {
    MachineId::from(MACHINE.parse::<Id>().unwrap())
}

fn key<T: std::fmt::Debug>(outcome: Result<T, AgentOpError>) -> String {
    outcome.unwrap_err().key().to_owned()
}

fn unknown() -> HypervisorError {
    HypervisorError::Timeout(Sent::Unknown)
}

fn refused() -> HypervisorError {
    HypervisorError::Refused("no such processor".to_owned())
}

fn with_a_parent() -> Vec<u8> {
    let mut disk = blank_disk(20480);
    disk[8..20].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0, 112, 0, 0, 0, 8]);
    disk
}

impl Node {
    fn empty() -> Self {
        let hypervisor = FakeHypervisor::default();
        let facts = FakeFacts::default();
        let firewall = FakeFirewall::default();
        let connected = hypervisor.clone();
        let parts = Parts {
            machine: machine::Ports {
                patience: Duration::ZERO,
                ..machine::Ports::default()
            },
            net: net::Ports {
                bridges: Arc::new(FakeBridges::default()),
                firewall: Arc::new(firewall.clone()),
                neighbours: Arc::new(FakeNeighbours::default()),
            },
            ..Parts::new(
                Arc::new(move |_| Box::new(connected.clone())),
                Arc::new(facts.clone()),
            )
        };
        Self {
            site: Site::new(),
            parts,
            hypervisor,
            facts,
            firewall,
        }
    }

    fn new() -> Self {
        Self::of(&spec())
    }

    fn of(spec: &Value) -> Self {
        let node = Self::empty();
        node.add(MACHINE, spec);
        node
    }

    fn add(&self, machine: &str, spec: &Value) {
        self.put(machine, 10, 1, spec);
        self.add_disk(machine, 10);
        self.about(machine, NET_APPLY, Id::generate(), 10).unwrap();
    }

    fn add_disk(&self, machine: &str, epoch: i64) -> PathBuf {
        let machine = MachineId::from(machine.parse::<Id>().unwrap());
        let policy = self.site.policy();
        let record = Machines::of(&policy).current(machine, epoch).unwrap();
        let storage = Storage::open(&policy, "local").unwrap();
        let folder = storage.machine(machine.id()).set(record.files());
        folder.made().unwrap();
        let disk = disk::path(&policy, &record, record.spec.disks[0].id).unwrap();
        fs::write(&disk, blank_disk(20480)).unwrap();
        disk
    }

    fn put(&self, machine: &str, epoch: i64, spec_rev: i64, spec: &Value) {
        let put = json!({
            "operation": Id::generate(), "machine": machine, "epoch": epoch,
            "specRev": spec_rev, "spec": spec,
        });
        self.run(&self.site.scope(), MACHINE_PUT, put).unwrap();
    }

    fn folder(&self, machine: &str) -> PathBuf {
        self.site.path("local/machines").join(machine).join(machine)
    }

    fn run(&self, scope: &Scope, op: &str, args: Value) -> Result<Value, AgentOpError> {
        let operations = crate::operations(self.parts.clone());
        let op = operations.iter().find(|known| known.name() == op).unwrap();
        op.run(scope, args)
    }

    fn about(
        &self,
        machine: &str,
        op: &str,
        number: Id,
        epoch: i64,
    ) -> Result<Value, AgentOpError> {
        let args = json!({ "operation": number, "machine": machine, "epoch": epoch });
        self.run(&self.site.scope(), op, args)
    }

    fn change(&self, op: &str) -> Result<Value, AgentOpError> {
        self.about(MACHINE, op, Id::generate(), 10)
    }

    fn start(&self) -> Result<Value, AgentOpError> {
        self.change(MACHINE_START)
    }

    fn start_under(&self, scope: &Scope) -> Result<Value, AgentOpError> {
        let args = json!({ "operation": Id::generate(), "machine": MACHINE, "epoch": 10 });
        self.run(scope, MACHINE_START, args)
    }

    fn one_at_a_time(&self) -> Scope {
        let mut scope = self.site.scope();
        scope.0["starts"] = json!({ "at_once": 1, "pause_seconds": 60 });
        scope
    }

    fn state(&self) -> DomainState {
        self.hypervisor.domain(id()).unwrap().state
    }

    fn untouched(&self) -> bool {
        self.hypervisor.domain(id()) == Err(HypervisorError::Missing)
    }

    fn in_state(state: DomainState, reason: DomainReason) -> Self {
        let node = Self::new();
        node.hypervisor.insert(
            Domain {
                id: id(),
                name: xml::name(id()),
                state,
                reason,
                autostart: true,
            },
            &[],
        );
        node
    }
}

#[test]
fn a_machine_starts_once_however_often_it_is_asked_and_never_with_the_node() {
    let node = Node::new();
    let number = Id::generate();
    for number in [number, number, Id::generate()] {
        let started = node.about(MACHINE, MACHINE_START, number, 10).unwrap();
        assert_eq!(started, json!({ "machineType": "pc-q35-11.1" }));
        assert_eq!(node.hypervisor.starts(id()), 1);
    }
    let description = node.hypervisor.description(id(), true).unwrap();
    let port = format!("<target dev=\"{}\"/>", interface_name(id(), 0));
    assert!(description.contains(&port), "{description}");
    assert!(!description.contains("seed.iso"));
    let node = Node::in_state(DomainState::Stopped, DomainReason::Unknown);
    node.start().unwrap();
    let seen = node.hypervisor.domain(id()).unwrap();
    assert_eq!((seen.state, seen.autostart), (DomainState::Running, false));
}

#[test]
fn a_machine_that_is_not_ours_or_no_longer_fits_the_policy_does_not_start() {
    let node = Node::new();
    let stale = node.about(MACHINE, MACHINE_START, Id::generate(), 9);
    assert_eq!(key(stale), "vm.machine.error.epoch");
    let mut scopes = [
        node.site.scope_with(json!({ "vcpus": 1 })),
        node.site.scope(),
        node.site.scope(),
    ];
    scopes[1].0["storages"] = json!({});
    scopes[2].0["bridges"] = json!({ "br0": { "untagged": true } });
    for scope in scopes {
        assert_eq!(key(node.start_under(&scope)), "host.error.policy");
    }
    node.change(MACHINE_QUARANTINE).unwrap();
    assert_eq!(key(node.start()), "vm.machine.error.epoch");
    assert!(node.untouched());
}

#[test]
fn nothing_reaches_libvirt_before_the_disks_the_network_and_the_node_are_in_order() {
    type Spoil = fn(&Node);
    let broken: [(Spoil, &str, &str); 11] = [
        (
            |node| fs::remove_file(node.folder(MACHINE).join(DISK)).unwrap(),
            "host.error.not_found",
            "no such disk",
        ),
        (
            |node| fs::write(node.folder(MACHINE).join(DISK), "a disk").unwrap(),
            "host.error.io",
            "not a qcow2 disk",
        ),
        (
            |node| fs::write(node.folder(MACHINE).join(DISK), with_a_parent()).unwrap(),
            "host.error.io",
            "a parent",
        ),
        (
            |node| {
                let disk = node.folder(MACHINE).join(DISK);
                let elsewhere = node.site.path("elsewhere.qcow2");
                fs::rename(&disk, &elsewhere).unwrap();
                symlink(&elsewhere, &disk).unwrap();
            },
            "host.error.io",
            "symbolic links",
        ),
        (
            |node| fs::write(node.site.path("local/.keel-storage"), "other").unwrap(),
            "host.error.io",
            "mark of another storage",
        ),
        (
            |node| node.firewall.flush(),
            "host.error.unavailable",
            "vm.net.apply",
        ),
        (
            |node| node.facts.change(|facts| facts.bridges.clear()),
            "host.error.unavailable",
            "no bridge br0",
        ),
        (
            |node| {
                node.facts.change(|facts| {
                    facts.bridges.get_mut("br0").unwrap().default_vlan = Some(10);
                });
            },
            "host.error.unavailable",
            "vlan_default_pvid 1",
        ),
        (
            |node| node.hypervisor.confine(None),
            "host.error.unavailable",
            "without AppArmor",
        ),
        (
            |node| node.facts.change(|facts| facts.arch = "riscv64".to_owned()),
            "host.error.unavailable",
            "x86_64",
        ),
        (
            |node| {
                let mut spec = spec();
                spec["firmware"] = json!("bios");
                node.put(MACHINE, 10, 2, &spec);
                node.facts.change(|facts| facts.arch = "aarch64".to_owned());
            },
            "host.error.args",
            "firmware",
        ),
    ];
    for (spoil, expected, detail) in broken {
        let node = Node::new();
        spoil(&node);
        let refused = node.start().unwrap_err();
        assert_eq!(refused.key(), expected, "{refused}");
        assert!(refused.detail().contains(detail), "{refused}");
        assert!(node.untouched(), "{refused}");
    }
}

#[test]
fn the_header_of_a_disk_is_read_when_no_process_can_write_it_any_more() {
    let node = Node::in_state(DomainState::Running, DomainReason::Unknown);
    let disk = node.folder(MACHINE).join(DISK);
    node.hypervisor
        .before_call(HypervisorCall::Domain, 1, move |calls| {
            fs::write(disk, with_a_parent()).unwrap();
            calls.power_off(id(), DomainReason::Guest);
        });
    let ended = node.start().unwrap_err();
    assert_eq!(ended.key(), "host.error.io");
    assert!(ended.detail().contains("a parent"), "{ended}");
    assert_eq!(node.hypervisor.starts(id()), 0);
}

#[test]
fn rules_that_fall_while_the_machine_is_described_keep_it_off() {
    let node = Node::new();
    let scope = node.one_at_a_time();
    let firewall = node.firewall.clone();
    node.hypervisor
        .before_call(HypervisorCall::ForbidAutostart, 1, move |_| {
            firewall.flush();
        });
    assert_eq!(key(node.start_under(&scope)), "host.error.unavailable");
    assert_eq!(node.hypervisor.starts(id()), 0);
    node.change(NET_APPLY).unwrap();
    node.start_under(&scope).unwrap();
}

#[test]
fn only_a_refusal_of_libvirt_says_that_the_machine_did_not_start() {
    let lost = || HypervisorError::Disconnected {
        sent: Sent::Unknown,
        detail: "gone".to_owned(),
    };
    for error in [refused(), HypervisorError::WrongState, unknown(), lost()] {
        let node = Node::new();
        let calls = &node.hypervisor;
        calls.fail_next(HypervisorCall::Start, error, Break::After);
        node.start().unwrap();
        assert_eq!(calls.starts(id()), 1);
    }
    for error in [refused(), HypervisorError::WrongState] {
        let node = Node::new();
        let number = Id::generate();
        let calls = &node.hypervisor;
        calls.fail_next(HypervisorCall::Start, error, Break::Before);
        for _ in 0..2 {
            let ended = node.about(MACHINE, MACHINE_START, number, 10);
            assert_eq!(key(ended), "vm.machine.error.refused");
            assert_eq!(node.state(), DomainState::Stopped);
        }
        node.start().unwrap();
    }
    for error in [unknown(), lost(), HypervisorError::Timeout(Sent::No)] {
        let node = Node::new();
        let number = Id::generate();
        let calls = &node.hypervisor;
        calls.fail_next(HypervisorCall::Start, error, Break::Before);
        let ended = node.about(MACHINE, MACHINE_START, number, 10);
        assert_eq!(key(ended), "host.error.unreachable");
        assert_eq!(node.state(), DomainState::Stopped);
        calls.start(id()).unwrap();
        node.about(MACHINE, MACHINE_START, number, 10).unwrap();
        assert_eq!(calls.starts(id()), 1);
    }
    let node = Node::new();
    let number = Id::generate();
    let start = || node.about(MACHINE, MACHINE_START, number, 10);
    let calls = &node.hypervisor;
    calls.fail_next(HypervisorCall::Start, refused(), Break::Before);
    calls.before_call(HypervisorCall::Start, 1, |calls| {
        calls.fail_next(HypervisorCall::Domain, unknown(), Break::Before);
    });
    assert_eq!(key(start()), "host.error.unreachable");
    calls.start(id()).unwrap();
    start().unwrap();
    assert_eq!(calls.starts(id()), 1);
}

#[test]
fn an_unknown_end_is_waited_for_and_a_known_one_is_not() {
    type Later = fn(&FakeHypervisor);
    let cases: [(HypervisorCall, &str, DomainState, Later); 2] = [
        (
            HypervisorCall::Start,
            MACHINE_START,
            DomainState::Stopped,
            |calls| calls.start(id()).unwrap(),
        ),
        (
            HypervisorCall::Destroy,
            MACHINE_STOP,
            DomainState::Running,
            |calls| calls.power_off(id(), DomainReason::Host),
        ),
    ];
    for (call, op, state, later) in cases {
        for (error, waits) in [(unknown(), true), (refused(), false)] {
            let mut node = Node::in_state(state, DomainReason::Unknown);
            node.parts.machine.patience = Duration::from_secs(10);
            node.hypervisor.fail_next(call, error, Break::Before);
            node.hypervisor.before_call(call, 1, move |calls| {
                calls.before_call(HypervisorCall::Domain, 2, later);
            });
            let ended = node.change(op);
            assert_eq!(ended.is_ok(), waits, "{op}: {ended:?}");
        }
    }
}

#[test]
fn a_machine_with_a_process_is_neither_refused_nor_started_again() {
    for reason in [
        DomainReason::Host,
        DomainReason::NoSpace,
        DomainReason::DiskError,
    ] {
        let node = Node::in_state(DomainState::Paused, reason);
        node.start().unwrap();
        assert_eq!(node.state(), DomainState::Paused);
        node.change(MACHINE_RESUME).unwrap();
        assert_eq!(node.state(), DomainState::Running);
    }
    for state in [
        DomainState::Paused,
        DomainState::ShuttingDown,
        DomainState::Crashed,
        DomainState::Unknown,
    ] {
        let node = Node::in_state(state, DomainReason::Unknown);
        let number = Id::generate();
        let start = || node.about(MACHINE, MACHINE_START, number, 10);
        assert_eq!(key(start()), "host.error.busy", "{state:?}");
        assert_eq!(node.state(), state);
        node.change(MACHINE_STOP).unwrap();
        start().unwrap();
        assert_eq!(node.hypervisor.starts(id()), 1);
    }
}

#[test]
fn a_change_whose_end_is_unknown_is_cleared_by_a_look_or_by_its_repeat() {
    let off = || Node::in_state(DomainState::Stopped, DomainReason::Unknown);
    let on = || Node::in_state(DomainState::Running, DomainReason::Unknown);
    let paused = || Node::in_state(DomainState::Paused, DomainReason::Host);
    type Case = (HypervisorCall, &'static str, fn() -> Node);
    let cases: [Case; 7] = [
        (HypervisorCall::Define, MACHINE_START, off),
        (HypervisorCall::ForbidAutostart, MACHINE_START, off),
        (HypervisorCall::Destroy, MACHINE_STOP, on),
        (HypervisorCall::Resume, MACHINE_RESUME, paused),
        (HypervisorCall::Shutdown, MACHINE_SHUTDOWN, on),
        (HypervisorCall::Reset, MACHINE_RESET, on),
        (HypervisorCall::Reboot, MACHINE_REBOOT, on),
    ];
    for (call, op, node) in cases {
        let told_by_the_state = !matches!(
            call,
            HypervisorCall::Shutdown | HypervisorCall::Reset | HypervisorCall::Reboot
        );
        for (side, clear) in [(Break::After, told_by_the_state), (Break::Before, false)] {
            let node = node();
            let number = Id::generate();
            node.hypervisor.fail_next(call, unknown(), side);
            let first = node.about(MACHINE, op, number, 10);
            assert_eq!(first.is_ok(), clear, "{op} {side:?}: {first:?}");
            if let Err(error) = first {
                assert!(passing(error.key()), "{op}: {error}");
            }
            node.about(MACHINE, op, number, 10).unwrap();
        }
    }
    let node = on();
    node.hypervisor
        .fail_next(HypervisorCall::Shutdown, unknown(), Break::After);
    let number = Id::generate();
    let shutdown = || node.about(MACHINE, MACHINE_SHUTDOWN, number, 10);
    assert_eq!(key(shutdown()), "host.error.timeout");
    node.hypervisor.power_off(id(), DomainReason::Guest);
    shutdown().unwrap();
}

#[test]
fn a_quarantined_machine_may_only_end_and_a_stale_call_changes_nothing() {
    for op in CHANGES {
        let node = Node::in_state(DomainState::Running, DomainReason::Unknown);
        let stale = node.about(MACHINE, op, Id::generate(), 9);
        assert_eq!(key(stale), "vm.machine.error.epoch", "{op}");
        node.change(MACHINE_QUARANTINE).unwrap();
        let ends = matches!(op, MACHINE_SHUTDOWN | MACHINE_STOP);
        let ended = node.change(op).map_err(|error| error.key().to_owned());
        assert_eq!(ended.is_ok(), ends, "{op}: {ended:?}");
        if let Err(error) = ended {
            assert_eq!(error, "vm.machine.error.epoch", "{op}");
        }
        let stopped = node.state() == DomainState::Stopped;
        assert_eq!(stopped, op == MACHINE_STOP, "{op}");
    }
    for op in CHANGES {
        for node in [
            Node::new(),
            Node::in_state(DomainState::Stopped, DomainReason::Guest),
        ] {
            let ends = matches!(op, MACHINE_SHUTDOWN | MACHINE_STOP);
            assert_eq!(node.change(op).is_ok(), ends, "{op}");
        }
    }
}

#[test]
fn eight_machines_at_once_take_four_places_and_all_of_them_run_after_the_pauses() {
    let node = Node::empty();
    let machines: Vec<String> = (0..8)
        .map(|end| format!("{}{end}", &MACHINE[..25]))
        .collect();
    for machine in &machines {
        node.add(machine, &spec());
    }
    let mut scope = node.site.scope();
    scope.0["starts"] = json!({ "at_once": 4, "pause_seconds": 1 });
    let mut waiting: Vec<(String, Id)> = machines
        .into_iter()
        .map(|machine| (machine, Id::generate()))
        .collect();
    let mut rounds = Vec::new();
    while !waiting.is_empty() {
        let answers: Vec<_> = thread::scope(|threads| {
            let starts: Vec<_> = waiting
                .iter()
                .map(|(machine, number)| {
                    let args = json!({ "operation": number, "machine": machine, "epoch": 10 });
                    let scope = Scope(scope.0.clone());
                    let node = &node;
                    threads.spawn(move || node.run(&scope, MACHINE_START, args))
                })
                .collect();
            starts
                .into_iter()
                .map(|start| start.join().unwrap())
                .collect()
        });
        let mut answers = answers.into_iter();
        let before = waiting.len();
        waiting.retain(|(_, number)| match answers.next().unwrap() {
            Ok(_) => false,
            Err(error) => {
                assert_eq!(error.key(), "host.error.busy");
                let journal = node.site.files("operations");
                assert!(!journal.contains_key(&format!("{number}.json")));
                true
            }
        });
        rounds.push(before - waiting.len());
        if !waiting.is_empty() {
            assert_eq!(key(node.start_under(&scope)), "host.error.busy");
            thread::sleep(Duration::from_millis(1100));
        }
    }
    assert_eq!(rounds, [4, 4]);
}

#[test]
fn a_call_that_starts_nothing_gives_its_place_back_at_once() {
    let node = Node::new();
    let scope = node.one_at_a_time();
    node.firewall.flush();
    for _ in 0..2 {
        assert_eq!(key(node.start_under(&scope)), "host.error.unavailable");
    }
    node.change(NET_APPLY).unwrap();
    node.start_under(&scope).unwrap();
    assert_eq!(key(node.start_under(&scope)), "host.error.busy");
}

#[test]
fn a_start_libvirt_refused_keeps_its_place_for_the_pause() {
    let node = Node::new();
    let scope = node.one_at_a_time();
    node.hypervisor
        .fail_next(HypervisorCall::Start, refused(), Break::Before);
    assert_eq!(key(node.start_under(&scope)), "vm.machine.error.refused");
    assert_eq!(key(node.start_under(&scope)), "host.error.busy");
}

#[test]
fn a_machine_keeps_its_exact_type_when_the_node_learns_a_newer_one() {
    let node = Node::new();
    node.start().unwrap();
    node.change(MACHINE_STOP).unwrap();
    node.hypervisor.upgrade("12.0");
    let mut renamed = spec();
    renamed["name"] = json!("web <x> & \"'");
    node.put(MACHINE, 10, 2, &renamed);
    let started = node.start().unwrap();
    assert_eq!(started["machineType"], "pc-q35-11.1");
    let description = node.hypervisor.description(id(), true).unwrap();
    assert!(description.contains("machine=\"pc-q35-11.1\""));
    let machines = Machines::of(&node.site.policy());
    let Found::Kept(record) = machines.read(id()).unwrap() else {
        panic!("the record is there");
    };
    assert_eq!(record.machine_type.as_deref(), Some("pc-q35-11.1"));
}

#[test]
fn the_uefi_variables_are_made_once_beside_the_disk_and_go_with_the_machine() {
    let node = Node::new();
    let template = node.site.path("template.fd");
    fs::write(&template, "").unwrap();
    node.hypervisor.take_variables_from(&template);
    assert_eq!(key(node.start()), "host.error.io");
    fs::write(&template, "variables").unwrap();
    node.start().unwrap();
    let variables = node.folder(MACHINE).join(VARIABLES);
    assert_eq!(fs::read(&variables).unwrap(), b"variables");
    let mode = fs::metadata(&variables).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o640);
    node.change(MACHINE_STOP).unwrap();
    fs::write(&variables, "of the guest").unwrap();
    fs::write(node.folder(MACHINE).join("seed.iso"), "").unwrap();
    node.start().unwrap();
    assert_eq!(fs::read(&variables).unwrap(), b"of the guest");
    let description = node.hypervisor.description(id(), true).unwrap();
    assert!(description.contains("seed.iso"));
    node.change(MACHINE_STOP).unwrap();
    fs::remove_file(node.folder(MACHINE).join(DISK)).unwrap();
    node.change(MACHINE_FORGET).unwrap();
    assert!(!node.folder(MACHINE).parent().unwrap().exists());
}

#[test]
fn every_file_a_machine_runs_with_comes_from_the_set_of_its_record_whatever_else_lies_beside_it() {
    let node = Node::new();
    let template = node.site.path("template.fd");
    fs::write(&template, "variables").unwrap();
    node.hypervisor.take_variables_from(&template);
    let set = Id::generate();
    let policy = node.site.policy();
    Machines::of(&policy).amended(id(), |record| {
        record.retired = vec![record.set];
        record.set = set;
    });
    assert_eq!(key(node.start()), "host.error.not_found");
    assert!(node.untouched());

    node.put(MACHINE, 11, 2, &spec());
    let folder = node.site.path("local/machines").join(MACHINE);
    let folder = folder.join(set.to_string());
    let disk = node.add_disk(MACHINE, 11);
    assert_eq!(disk, folder.join(DISK));
    let record = Machines::of(&policy).current(id(), 11).unwrap();
    let seed = seed::path(&policy, &record).unwrap();
    fs::write(&seed, "").unwrap();
    for op in [NET_APPLY, MACHINE_START] {
        node.about(MACHINE, op, Id::generate(), 11).unwrap();
    }
    let described = node.hypervisor.description(id(), true).unwrap();
    let written = |path: &Path| path.to_str().unwrap().to_owned();
    let of_disks: Vec<&str> = (described.split("<source file=\"").skip(1))
        .map(|rest| rest.split('"').next().unwrap())
        .collect();
    assert_eq!(of_disks, [written(&disk), written(&seed)]);
    let variables = folder.join(VARIABLES);
    assert!(described.contains(&format!(">{}</nvram>", written(&variables))));
    assert_eq!(fs::read(variables).unwrap(), b"variables");
    assert!(!node.folder(MACHINE).join(VARIABLES).exists());
}

#[test]
fn every_call_holds_the_lock_of_its_machine_and_is_answered_before_the_panel_gives_up() {
    let operations = operations(&Parts::of_host());
    let names: Vec<&str> = operations.iter().map(AgentOp::name).collect();
    assert_eq!(names, [&[MACHINE_START][..], &CHANGES].concat());
    for op in operations {
        let args = json!({ "operation": Id::generate(), "machine": MACHINE, "epoch": 1 });
        let object = AgentAccess::Object(MACHINE.to_owned());
        assert_eq!(op.access(&args).unwrap(), object);
        assert!(op.answer_limit().unwrap() < THE_PANEL_WAITS);
    }
}
