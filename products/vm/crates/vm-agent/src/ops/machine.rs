use std::path::PathBuf;
use std::time::Duration;

use keel::prelude::*;

use super::power::{SETTLING, StartGate};
use super::{CLASS, disk, power, seed, set};
use crate::errors::{EXISTS, FILES, IO, NOT_FOUND};
use crate::hypervisor::{Hypervisor, HypervisorError};
use crate::ledger::Ledger;
use crate::names::{MACHINE_FORGET, MACHINE_PUT, MACHINE_QUARANTINE};
use crate::policy::NodePolicy;
use crate::records::{MachineRecord, Machines, Ownership, Wanted};
use crate::spec::MachineSpec;
use crate::{MachineId, Parts, remains};

const ANSWER: Duration = Duration::from_secs(5);
const FORGETTING: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct Ports {
    pub starts: StartGate,
    pub patience: Duration,
    pub remains: Option<PathBuf>,
}

impl Ports {
    pub fn of_host() -> Self {
        Self {
            remains: Some(PathBuf::from("/")),
            ..Self::default()
        }
    }
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            starts: StartGate::default(),
            patience: SETTLING,
            remains: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct MachinePutArgs {
    pub operation: Id,
    pub machine: Id,
    pub epoch: i64,
    pub spec_rev: i64,
    pub spec: MachineSpec,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct MachineArgs {
    pub operation: Id,
    pub machine: Id,
    pub epoch: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct MachineKept {
    pub epoch: i64,
    pub spec_rev: i64,
    pub ownership: Ownership,
}

impl From<MachineRecord> for MachineKept {
    fn from(record: MachineRecord) -> Self {
        Self {
            epoch: record.epoch,
            spec_rev: record.spec_rev,
            ownership: record.ownership,
        }
    }
}

pub(crate) fn operations(parts: &Parts) -> Vec<AgentOp> {
    let [putting, keeping_off, forgetting] = [parts.clone(), parts.clone(), parts.clone()];
    let machine = |args: &MachineArgs| args.machine.to_string();
    vec![
        AgentOp::on_object::<MachinePutArgs, MachineKept>(
            MACHINE_PUT,
            |args| args.machine.to_string(),
            move |scope, args| put(&putting, scope, &args),
        )
        .answers_within(ANSWER),
        AgentOp::on_object::<MachineArgs, MachineKept>(
            MACHINE_QUARANTINE,
            machine,
            move |scope, args| quarantine(&keeping_off, scope, &args),
        )
        .answers_within(ANSWER),
        AgentOp::on_object::<MachineArgs, ()>(MACHINE_FORGET, machine, move |scope, args| {
            forget(&forgetting, scope, &args)
        })
        .answers_within(FORGETTING),
    ]
    .into_iter()
    .map(|op| op.policy(CLASS))
    .collect()
}

fn put(
    parts: &Parts,
    scope: &dyn AgentScope,
    args: &MachinePutArgs,
) -> Result<MachineKept, AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    Ledger::of(&policy, &parts.at_work).once(args.operation, MACHINE_PUT, args, || {
        args.spec.valid()?;
        args.spec.fits(&policy)?;
        let wanted = Wanted {
            epoch: args.epoch,
            spec_rev: args.spec_rev,
            spec: &args.spec,
            boot_id: parts.facts.boot_id(),
        };
        let id = MachineId::from(args.machine);
        let machines = Machines::of(&policy);
        let new = machines.known(id)?.is_none();
        let record = machines.put(
            id,
            wanted,
            || disk::adopted(&policy, args.machine, &args.spec),
            |known| disk::agreeing(&policy, known, &args.spec),
        )?;
        match disk::note(&policy, &record) {
            Err(error) if new || error.key() == FILES => return Err(error),
            Err(error) => {
                tracing::warn!(machine = %args.machine, %error, "whether the storages say which set of files the machine runs with is not known");
            }
            Ok(()) => {}
        }
        Ok(MachineKept::from(record))
    })
}

fn quarantine(
    parts: &Parts,
    scope: &dyn AgentScope,
    args: &MachineArgs,
) -> Result<MachineKept, AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    Ledger::of(&policy, &parts.at_work).once(args.operation, MACHINE_QUARANTINE, args, || {
        Machines::of(&policy)
            .quarantine(MachineId::from(args.machine), args.epoch)
            .map(MachineKept::from)
    })
}

fn forget(parts: &Parts, scope: &dyn AgentScope, args: &MachineArgs) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    let ledger = Ledger::of(&policy, &parts.at_work);
    ledger.once(args.operation, MACHINE_FORGET, args, || {
        let id = MachineId::from(args.machine);
        let machines = Machines::of(&policy);
        let record = machines.leaving(id, args.epoch)?;
        let hypervisor = (parts.hypervisor)(&policy);
        let described = if record.is_some() {
            defined(hypervisor.as_ref(), id)?
        } else {
            unknown(hypervisor.as_ref(), id)?;
            false
        };
        let mut places = Vec::new();
        if let Some(record) = &record {
            let storages = disk::storages(&policy, record)?.into_iter();
            places.extend(storages.map(|storage| (storage, record)));
        }
        for (storage, record) in &places {
            disk::vacated(storage, record)?;
        }
        machines.burn(id, args.epoch)?;
        if described {
            undefine(hypervisor.as_ref(), id)?;
        }
        if let Some(root) = &parts.machine.remains {
            remains::remove(root, id);
        }
        for (storage, record) in &places {
            seed::remove(storage, record)?;
            power::remove_variables(storage, record)?;
        }
        for (storage, record) in &places {
            set::left(parts, scope, storage, record)?;
            disk::tidied(parts, scope, storage, record.id, None)?;
            storage.machine(record.id).remove_empty(record)?;
        }
        if let Some(set) = record.as_ref().and_then(MachineRecord::unfinished) {
            set::ended(&ledger, set.id())?;
        }
        machines.remove(id)
    })
}

fn unknown(hypervisor: &dyn Hypervisor, id: MachineId) -> Result<(), AgentOpError> {
    match hypervisor.domain(id) {
        Err(HypervisorError::Missing) => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Err(AgentOpError::new(
            NOT_FOUND,
            "the hypervisor has the machine and the node no record of it, so it is left alone",
        )),
    }
}

fn undefine(hypervisor: &dyn Hypervisor, id: MachineId) -> Result<(), AgentOpError> {
    let undefined = hypervisor.undefine(id);
    match undefined {
        Ok(()) | Err(HypervisorError::Missing) => {}
        Err(ref error) if error.outcome_unknown() => {}
        Err(error) => return Err(error.into()),
    }
    if !defined(hypervisor, id)? {
        return Ok(());
    }
    match undefined {
        Err(error) if error.outcome_unknown() => Err(error.into()),
        _ => Err(AgentOpError::new(
            IO,
            "the hypervisor keeps the description of the machine",
        )),
    }
}

fn defined(hypervisor: &dyn Hypervisor, id: MachineId) -> Result<bool, AgentOpError> {
    match hypervisor.domain(id) {
        Ok(domain) if domain.state.active() => Err(AgentOpError::new(
            EXISTS,
            "the machine is not powered off, and only such a machine is forgotten",
        )),
        Ok(_) => Ok(true),
        Err(HypervisorError::Missing) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use super::*;
    use crate::files::power;
    use crate::hypervisor::{Domain, DomainReason, DomainState, Sent};
    use crate::records::Found;
    use crate::scope::{Scope, Site, spec};
    use crate::testing::{Break, FakeFacts, FakeHypervisor, HypervisorCall};

    const MACHINE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
    const DAMAGED: &str = "vm.machine.error.damaged";
    const EPOCH: &str = "vm.machine.error.epoch";

    struct Node {
        site: Site,
        hypervisor: FakeHypervisor,
    }

    fn machine() -> MachineId {
        MachineId::from(MACHINE.parse::<Id>().unwrap())
    }

    fn put_args(number: Id, epoch: i64, spec_rev: i64) -> Value {
        json!({
            "operation": number,
            "machine": MACHINE,
            "epoch": epoch,
            "specRev": spec_rev,
            "spec": spec(),
        })
    }

    fn args(number: Id, epoch: i64) -> Value {
        json!({ "operation": number, "machine": MACHINE, "epoch": epoch })
    }

    impl Node {
        fn new() -> Self {
            Self {
                site: Site::new(),
                hypervisor: FakeHypervisor::default(),
            }
        }

        fn with_machine(state: Option<DomainState>) -> Self {
            let node = Self::new();
            node.run(MACHINE_PUT, put_args(Id::generate(), 10, 1))
                .unwrap();
            if let Some(state) = state {
                node.describe(state);
            }
            node
        }

        fn describe(&self, state: DomainState) {
            let domain = Domain {
                id: machine(),
                name: "web".to_owned(),
                state,
                reason: DomainReason::Unknown,
                autostart: false,
            };
            self.hypervisor.insert(domain, &[]);
        }

        fn run(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
            self.run_under(&self.site.scope(), op, args)
        }

        fn run_under(&self, scope: &Scope, op: &str, args: Value) -> Result<Value, AgentOpError> {
            let hypervisor = self.hypervisor.clone();
            let parts = Parts {
                machine: Ports {
                    remains: Some(self.site.path("root")),
                    ..Ports::default()
                },
                ..Parts::new(
                    Arc::new(move |_| Box::new(hypervisor.clone())),
                    Arc::new(FakeFacts::default()),
                )
            };
            let operations = operations(&parts);
            let op = operations.iter().find(|known| known.name() == op).unwrap();
            op.run(scope, args)
        }

        fn found(&self) -> Found {
            let machines = Machines::of(&self.site.policy());
            machines.read(machine()).unwrap()
        }

        fn described(&self) -> bool {
            self.hypervisor.domain(machine()).is_ok()
        }
    }

    #[test]
    fn a_description_the_node_does_not_allow_is_refused_and_the_record_stays_as_it_was() {
        let node = Node::with_machine(None);
        let kept = node.site.files("machines");
        let narrow = json!({ "vcpus": 8, "memory_mib": 4096, "disk_mib": 40960 });
        let scope = node.site.scope_with(narrow);
        for (field, value, key, named) in [
            ("/vcpus", json!(9), "host.error.policy", "limits.vcpus"),
            ("/vcpus", json!(0), "host.error.policy", "limits.vcpus"),
            (
                "/memoryMib",
                json!(4097),
                "host.error.policy",
                "limits.memory_mib",
            ),
            (
                "/disks/0/sizeMib",
                json!(40961),
                "host.error.policy",
                "limits.disk_mib",
            ),
            (
                "/disks/0/storage",
                json!("secret"),
                "host.error.policy",
                "storages",
            ),
            (
                "/interfaces/0/bridge",
                json!("secret"),
                "host.error.policy",
                "bridges",
            ),
            (
                "/interfaces/0/vlan",
                json!(121),
                "host.error.policy",
                "bridges.br0.vlans",
            ),
            (
                "/memoryMib",
                json!(0),
                "host.error.policy",
                "limits.memory_mib",
            ),
            (
                "/disks/0/sizeMib",
                json!(0),
                "host.error.policy",
                "limits.disk_mib",
            ),
            ("/name", json!(""), "host.error.args", "spec.name"),
            (
                "/name",
                json!("secret\nname"),
                "host.error.args",
                "spec.name",
            ),
            (
                "/interfaces/0/mac",
                json!("53:54:00:aa:00:01"),
                "host.error.args",
                "spec.interfaces",
            ),
            (
                "/interfaces/0/mac",
                json!("52:54:00:AA:00:01"),
                "host.error.args",
                "spec.interfaces",
            ),
            (
                "/disks",
                json!([spec()["disks"][0], spec()["disks"][0]]),
                "host.error.args",
                "spec.disks",
            ),
        ] {
            let mut args = put_args(Id::generate(), 11, 2);
            *args["spec"].pointer_mut(field).unwrap() = value;
            let error = node.run_under(&scope, MACHINE_PUT, args).unwrap_err();
            assert_eq!(error.key(), key, "{field}: {error}");
            assert!(error.detail().contains(named), "{field}: {error}");
            assert!(!error.detail().contains("secret"), "{field}: {error}");
            assert_eq!(node.site.files("machines"), kept, "{field}");
        }
        let mut most = put_args(Id::generate(), 11, 2);
        most["spec"]["vcpus"] = json!(65);
        let error = node.run(MACHINE_PUT, most).unwrap_err();
        assert_eq!(error.key(), "host.error.policy");
        assert_eq!(node.site.files("machines"), kept);
        let fitting = put_args(Id::generate(), 11, 2);
        node.run_under(&scope, MACHINE_PUT, fitting).unwrap();
    }

    #[test]
    fn a_repeated_put_answers_the_same_and_changes_nothing() {
        let node = Node::new();
        let first = Id::generate();
        let answer = node.run(MACHINE_PUT, put_args(first, 10, 1)).unwrap();
        assert_eq!(
            answer,
            json!({ "epoch": 10, "specRev": 1, "ownership": "owned" })
        );
        node.run(MACHINE_PUT, put_args(Id::generate(), 11, 2))
            .unwrap();
        let kept = node.site.files("machines");
        let again = node.run(MACHINE_PUT, put_args(first, 10, 1)).unwrap();
        assert_eq!(again, answer);
        let other = node.run(MACHINE_PUT, put_args(first, 12, 1)).unwrap_err();
        assert_eq!(other.key(), "host.error.exists");
        fs::remove_dir_all(node.site.path("agent/vm/operations")).unwrap();
        let late = node.run(MACHINE_PUT, put_args(first, 10, 1)).unwrap_err();
        assert_eq!(late.key(), "vm.machine.error.epoch");
        assert_eq!(node.site.files("machines"), kept);
    }

    #[test]
    fn only_a_machine_that_is_off_and_ours_is_forgotten() {
        for state in [
            DomainState::Running,
            DomainState::Paused,
            DomainState::ShuttingDown,
            DomainState::Crashed,
            DomainState::Unknown,
        ] {
            let node = Node::with_machine(Some(state));
            let error = node
                .run(MACHINE_FORGET, args(Id::generate(), 10))
                .unwrap_err();
            assert_eq!(error.key(), "host.error.exists", "{state:?}");
            assert!(node.described());
            assert!(matches!(node.found(), Found::Kept(_)));
        }
        for state in [Some(DomainState::Stopped), None] {
            let node = Node::with_machine(state);
            let stale = node.run(MACHINE_FORGET, args(Id::generate(), 9));
            assert_eq!(stale.unwrap_err().key(), "vm.machine.error.epoch");
            assert_eq!(node.described(), state.is_some());
            let number = Id::generate();
            for number in [number, number, Id::generate()] {
                node.run(MACHINE_FORGET, args(number, 10)).unwrap();
                assert!(!node.described());
                assert_eq!(node.found(), Found::Absent);
            }
        }
        let node = Node::new();
        node.describe(DomainState::Stopped);
        let error = node
            .run(MACHINE_FORGET, args(Id::generate(), 10))
            .unwrap_err();
        assert_eq!(error.key(), "host.error.not_found");
        assert!(node.described());
        assert!(node.site.files("forgotten").is_empty());
    }

    #[test]
    fn a_forgotten_machine_takes_the_profile_libvirt_made_for_it_along() {
        let node = Node::with_machine(Some(DomainState::Stopped));
        let profiles = node.site.path("root/etc/apparmor.d/libvirt");
        fs::create_dir_all(&profiles).unwrap();
        let profile = profiles.join(format!("libvirt-{}", machine().uuid()));
        fs::write(&profile, "").unwrap();
        node.run(MACHINE_FORGET, args(Id::generate(), 10)).unwrap();
        assert!(!profile.exists());
    }

    #[test]
    fn a_forgotten_machine_comes_back_under_a_newer_epoch_alone_even_if_it_was_never_here() {
        for node in [Node::with_machine(None), Node::new()] {
            node.run(MACHINE_FORGET, args(Id::generate(), 10)).unwrap();
            let late = node.run(MACHINE_PUT, put_args(Id::generate(), 10, 1));
            assert_eq!(late.unwrap_err().key(), "vm.machine.error.epoch");
            assert_eq!(node.found(), Found::Absent);
            node.run(MACHINE_PUT, put_args(Id::generate(), 11, 1))
                .unwrap();
        }
    }

    #[test]
    fn a_damaged_record_lets_nothing_happen_to_the_machine() {
        let node = Node::with_machine(Some(DomainState::Stopped));
        let path = node
            .site
            .path("agent/vm/machines")
            .join(format!("{MACHINE}.json"));
        for bytes in [&b""[..], b"{"] {
            fs::write(&path, bytes).unwrap();
            for (op, args) in [
                (MACHINE_PUT, put_args(Id::generate(), 11, 2)),
                (MACHINE_QUARANTINE, args(Id::generate(), 11)),
                (MACHINE_FORGET, args(Id::generate(), 11)),
            ] {
                let error = node.run(op, args).unwrap_err();
                assert_eq!(error.key(), DAMAGED, "{op}");
                assert!(error.detail().contains(MACHINE), "{error}");
            }
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert!(node.described());
            let machines = Machines::of(&node.site.policy());
            let current = machines.current(machine(), 10).unwrap_err();
            assert_eq!(current.key(), DAMAGED);
        }
        let node = Node::with_machine(None);
        node.run(MACHINE_FORGET, args(Id::generate(), 10)).unwrap();
        node.run(MACHINE_PUT, put_args(Id::generate(), 11, 1))
            .unwrap();
        node.describe(DomainState::Stopped);
        let last = node
            .site
            .path("agent/vm/forgotten")
            .join(format!("{MACHINE}.json"));
        fs::write(&last, "").unwrap();
        for (op, args) in [
            (MACHINE_PUT, put_args(Id::generate(), 12, 2)),
            (MACHINE_FORGET, args(Id::generate(), 12)),
        ] {
            assert_eq!(node.run(op, args).unwrap_err().key(), DAMAGED, "{op}");
        }
        assert!(node.described());
    }

    #[test]
    fn an_unclear_end_of_an_undefine_is_cleared_by_a_second_look() {
        let lost = || HypervisorError::Timeout(Sent::Unknown);
        for (side, forgotten) in [(Break::After, true), (Break::Before, false)] {
            let node = Node::with_machine(Some(DomainState::Stopped));
            let number = Id::generate();
            node.hypervisor
                .fail_next(HypervisorCall::Undefine, lost(), side);
            let first = node.run(MACHINE_FORGET, args(number, 10));
            assert_eq!(first.is_ok(), forgotten, "{side:?}");
            if let Err(error) = first {
                assert_eq!(error.key(), "host.error.timeout");
                assert!(matches!(node.found(), Found::Kept(_)));
            }
            node.run(MACHINE_FORGET, args(number, 10)).unwrap();
            assert!(!node.described());
            assert_eq!(node.found(), Found::Absent);
        }
        let node = Node::with_machine(None);
        node.hypervisor.disconnect();
        let number = Id::generate();
        let unknown = node.run(MACHINE_FORGET, args(number, 10)).unwrap_err();
        assert_eq!(unknown.key(), "host.error.unreachable");
        assert!(matches!(node.found(), Found::Kept(_)));
        node.hypervisor.reconnect();
        node.run(MACHINE_FORGET, args(number, 10)).unwrap();
    }

    #[test]
    fn a_power_cut_at_any_step_of_a_change_is_mended_by_its_repeat() {
        let changes = |number| {
            [
                (MACHINE_PUT, put_args(number, 11, 2)),
                (MACHINE_QUARANTINE, args(number, 11)),
                (MACHINE_FORGET, args(number, 11)),
            ]
        };
        for at in 0..3 {
            let whole = Node::with_machine(Some(DomainState::Stopped));
            let (op, args) = changes(Id::generate())[at].clone();
            let answer = whole.run(op, args).unwrap();
            for steps in 0.. {
                let node = Node::with_machine(Some(DomainState::Stopped));
                let before = node.found();
                let (op, args) = changes(Id::generate())[at].clone();
                power::cut_after(steps);
                drop(node.run(op, args.clone()));
                let (cut, _) = power::restored();
                let after = node.found();
                assert!(after == before || after == whole.found(), "{op} {steps}");
                if op == MACHINE_FORGET && (after == Found::Absent || !node.described()) {
                    for epoch in [10, 11] {
                        let late = node.run(MACHINE_PUT, put_args(Id::generate(), epoch, 2));
                        let late = late.map_err(|error| error.key().to_owned());
                        assert_eq!(late, Err(EPOCH.to_owned()), "{steps} {epoch}");
                    }
                }
                assert_eq!(node.run(op, args).unwrap(), answer, "{op} {steps}");
                assert_eq!(node.found(), whole.found(), "{op} {steps}");
                assert_eq!(node.described(), whole.described(), "{op} {steps}");
                for folder in ["machines", "forgotten"] {
                    let names =
                        |node: &Node| node.site.files(folder).into_keys().collect::<Vec<_>>();
                    assert_eq!(names(&node), names(&whole), "{op} {steps}");
                }
                if !cut {
                    assert!(steps > 12, "{op} took {steps} steps");
                    break;
                }
            }
        }
    }

    #[test]
    fn a_quarantine_keeps_the_machine_running_and_needs_a_record() {
        let node = Node::with_machine(Some(DomainState::Running));
        let answer = node
            .run(MACHINE_QUARANTINE, args(Id::generate(), 10))
            .unwrap();
        assert_eq!(
            answer,
            json!({ "epoch": 10, "specRev": 1, "ownership": "quarantined" })
        );
        let state = node.hypervisor.domain(machine()).unwrap().state;
        assert_eq!(state, DomainState::Running);
        let node = Node::new();
        node.describe(DomainState::Running);
        let missing = node.run(MACHINE_QUARANTINE, args(Id::generate(), 10));
        assert_eq!(missing.unwrap_err().key(), "host.error.not_found");
    }

    #[test]
    fn a_quarantine_of_a_machine_that_is_not_here_yet_stops_the_put_that_comes_late() {
        let node = Node::new();
        let negative = node.run(MACHINE_QUARANTINE, args(Id::generate(), -1));
        assert_eq!(negative.unwrap_err().key(), "host.error.args");
        let missing = node.run(MACHINE_QUARANTINE, args(Id::generate(), 11));
        assert_eq!(missing.unwrap_err().key(), "host.error.not_found");
        for epoch in [10, 11] {
            let late = node.run(MACHINE_PUT, put_args(Id::generate(), epoch, 1));
            assert_eq!(late.unwrap_err().key(), EPOCH);
            assert_eq!(node.found(), Found::Absent);
        }
        node.run(MACHINE_PUT, put_args(Id::generate(), 12, 1))
            .unwrap();
    }

    #[test]
    fn no_answer_and_no_refusal_of_a_change_carries_a_path_of_the_node() {
        let node = Node::with_machine(None);
        let folder = node.site.path("agent/vm/machines");
        fs::remove_dir_all(&folder).unwrap();
        fs::write(&folder, "").unwrap();
        for (op, args) in [
            (MACHINE_PUT, put_args(Id::generate(), 11, 2)),
            (MACHINE_FORGET, args(Id::generate(), 11)),
        ] {
            let error = node.run(op, args).unwrap_err();
            assert_eq!(error.key(), "host.error.io", "{op}");
            let path = node.site.path("");
            assert!(!error.detail().contains(path.to_str().unwrap()), "{error}");
        }
        let operation = |op: &str| {
            let parts = Parts::of_host();
            let known = operations(&parts)
                .into_iter()
                .find(|known| known.name() == op);
            known.unwrap().access(&args(Id::generate(), 1)).unwrap()
        };
        let object = AgentAccess::Object(MACHINE.to_owned());
        assert_eq!(operation(MACHINE_FORGET), object);
        assert_eq!(operation(MACHINE_QUARANTINE), object);
    }
}
