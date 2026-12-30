use std::fs::{self, Permissions};
use std::os::unix::fs::{FileExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use keel::sdk::serde_json;

use super::*;
use crate::files::power;
use crate::hypervisor::Hypervisor;
use crate::names::{
    DISK_CREATE, DISK_TRASH, MACHINE_FORGET, MACHINE_PUT, MACHINE_QUARANTINE, MACHINE_START,
    STORAGE_PREPARE,
};
use crate::scope::{Scope, Site, spec};
use crate::testing::{
    FakeFacts, FakeHypervisor, FakeJobs, FakeVolumes, WithQemuImg, blank_disk, new_directory,
};

const MACHINE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
const DISK: &str = "01ARZ3NDEKTSV4RRFFQ69G5FD1";
const SECOND: &str = "01ARZ3NDEKTSV4RRFFQ69G5FD2";
const NEW: &str = "01ARZ3NDEKTSV4RRFFQ69G5FD3";
const BESIDE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FD4";
const DRAFT: &str = "01ARZ3NDEKTSV4RRFFQ69G5FE1";
const UNKNOWN: &str = "01ARZ3NDEKTSV4RRFFQ69G5FE2";
const IMAGE: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const BOTH: [&str; 2] = ["local", "second"];
const DATA: &[u8] = b"what the client wrote";
const AT: u64 = 4096;

struct Node {
    site: Site,
    hypervisor: FakeHypervisor,
    volumes: FakeVolumes,
    jobs: FakeJobs,
}

struct Running<'a> {
    scope: Scope,
    jobs: &'a dyn AgentJobs,
}

impl AgentScope for Running<'_> {
    fn product(&self) -> &str {
        self.scope.product()
    }

    fn policy(&self) -> &Value {
        self.scope.policy()
    }

    fn resolve(&self, root: &str, path: &str) -> Result<PathBuf, AgentOpError> {
        self.scope.resolve(root, path)
    }

    fn caller_uid(&self) -> u32 {
        self.scope.caller_uid()
    }

    fn jobs(&self) -> &dyn AgentJobs {
        self.jobs
    }
}

fn about(number: Id) -> Value {
    json!({ "operation": number, "machine": MACHINE, "epoch": 10 })
}

fn described(number: Id, spec_rev: i64, disks: [&str; 2], size_mib: u64) -> Value {
    let mut spec = spec();
    spec["interfaces"] = json!([]);
    spec["disks"] = json!([
        { "id": disks[0], "storage": "local", "sizeMib": size_mib },
        { "id": disks[1], "storage": "second", "sizeMib": size_mib },
    ]);
    let mut args = about(number);
    args["specRev"] = json!(spec_rev);
    args["spec"] = spec;
    args
}

fn made(set: Id) -> Value {
    let mut args = about(set);
    args["set"] = json!(set);
    args["disks"] = json!([
        { "disk": NEW, "storage": "local", "sizeMib": 10240, "from": { "image": { "digest": IMAGE } } },
        { "disk": BESIDE, "storage": "second", "sizeMib": 10240, "from": "empty" },
    ]);
    args["variables"] = json!("fresh");
    args["seed"] = json!({
        "instance": set, "hostname": "web", "addresses": [], "secrets": { "keys": [] },
    });
    args["sealed"] = json!(false);
    args
}

fn onto(number: Id, set: Id) -> Value {
    let mut args = described(number, 2, [NEW, BESIDE], 10240);
    args["set"] = json!(set);
    args
}

fn set_of(args: &Value) -> Id {
    args["set"].as_str().unwrap().parse().unwrap()
}

fn dropped(set: impl Serialize) -> Value {
    let mut args = about(Id::generate());
    args["set"] = json!(set);
    args
}

fn key<T: std::fmt::Debug>(outcome: Result<T, AgentOpError>) -> String {
    outcome.unwrap_err().key().to_owned()
}

fn machine() -> MachineId {
    MachineId::from(MACHINE.parse::<Id>().unwrap())
}

fn job_of(number: Id) -> String {
    crate::job_id(number, "disk")
}

fn file_of(disk: &str) -> String {
    format!("{disk}.qcow2")
}

fn listed(path: &Path) -> BTreeSet<String> {
    let entries = fs::read_dir(path).unwrap();
    entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

fn of(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn written(disk: &Path) {
    let disk = File::options().write(true).open(disk).unwrap();
    disk.write_all_at(DATA, AT).unwrap();
}

fn data(disk: &Path) -> Vec<u8> {
    fs::read(disk).unwrap()[AT as usize..].to_vec()
}

fn size(disk: &Path) -> u64 {
    qcow2::size(&File::open(disk).unwrap()).unwrap() >> disk::MIB
}

impl Node {
    fn new() -> Self {
        let node = Self {
            site: Site::new(),
            hypervisor: FakeHypervisor::default(),
            volumes: FakeVolumes::default(),
            jobs: FakeJobs::default(),
        };
        new_directory(&node.site.path("second"));
        node.run(STORAGE_PREPARE, json!({ "storage": "second" }))
            .unwrap();
        let image = node.at("local", "images").join(file_of(IMAGE));
        fs::write(&image, blank_disk(2252)).unwrap();
        let hour = Duration::from_secs(60 * 60);
        let long_ago = SystemTime::now() - hour;
        let written_then = File::options().write(true).open(&image).unwrap();
        written_then.set_modified(long_ago).unwrap();
        fs::set_permissions(image, Permissions::from_mode(0o444)).unwrap();
        node.run(
            MACHINE_PUT,
            described(Id::generate(), 1, [DISK, SECOND], 20480),
        )
        .unwrap();
        for (disk, path) in [DISK, SECOND].iter().zip(node.former()) {
            let mut args = about(Id::generate());
            args["disk"] = json!(disk);
            args["sizeMib"] = json!(20480);
            args["from"] = json!("empty");
            node.run(DISK_CREATE, args).unwrap();
            written(&path);
        }
        let seed = node.folder("local").join(MACHINE).join(SEED);
        fs::write(seed, "a secret").unwrap();
        node
    }

    fn with_a_set() -> (Self, Id) {
        let node = Self::new();
        let set = Id::generate();
        node.run(SET_MAKE, made(set)).unwrap();
        (node, set)
    }

    fn run(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
        self.under(&WithQemuImg(self.jobs.clone()), op, args)
    }

    fn slowly(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
        self.under(&self.jobs, op, args)
    }

    fn under(&self, jobs: &dyn AgentJobs, op: &str, args: Value) -> Result<Value, AgentOpError> {
        let hypervisor = self.hypervisor.clone();
        let parts = Parts {
            disk: disk::Ports {
                volumes: Arc::new(self.volumes.clone()),
                patience: Duration::ZERO,
            },
            ..Parts::new(
                Arc::new(move |_| Box::new(hypervisor.clone())),
                Arc::new(FakeFacts::default()),
            )
        };
        let known = crate::operations(parts);
        let op = known.iter().find(|known| known.name() == op).unwrap();
        let scope = self.site.scope_of(&BOTH);
        let answer = op.run(&Running { scope, jobs }, args);
        if let Err(error) = &answer {
            let path = self.site.path("");
            assert!(!error.detail().contains(path.to_str().unwrap()), "{error}");
        }
        answer
    }

    fn at(&self, storage: &str, part: &str) -> PathBuf {
        self.site.path(storage).join(part)
    }

    fn folder(&self, storage: &str) -> PathBuf {
        self.at(storage, "machines").join(MACHINE)
    }

    fn work(&self, storage: &str, set: Id) -> PathBuf {
        self.at(storage, "work").join(set.to_string())
    }

    fn former(&self) -> [PathBuf; 2] {
        [("local", DISK), ("second", SECOND)]
            .map(|(storage, disk)| self.folder(storage).join(MACHINE).join(file_of(disk)))
    }

    fn thrown(&self, number: Id) -> [PathBuf; 2] {
        [("local", DISK), ("second", SECOND)].map(|(storage, disk)| {
            let entry = self
                .at(storage, "trash")
                .join(format!("{MACHINE}-{number}"));
            entry.join(MACHINE).join(file_of(disk))
        })
    }

    fn policy(&self) -> NodePolicy {
        NodePolicy::of(&self.site.scope_of(&BOTH)).unwrap()
    }

    fn record(&self) -> MachineRecord {
        let machines = Machines::of(&self.policy());
        machines.known(machine()).unwrap().unwrap()
    }

    fn file_of_the_record(&self) -> PathBuf {
        let records = self.site.path("agent/vm/machines");
        records.join(format!("{MACHINE}.json"))
    }

    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        let mut places = BOTH.map(|storage| self.site.path(storage)).to_vec();
        places.push(self.file_of_the_record());
        while let Some(place) = places.pop() {
            if place.is_dir() {
                places.extend(listed(&place).iter().map(|name| place.join(name)));
                found.insert(place, Vec::new());
            } else {
                let bytes = fs::read(&place).unwrap();
                found.insert(place, bytes);
            }
        }
        found
    }

    fn noted(&self, storage: &str) -> Value {
        let note = fs::read(self.folder(storage).join("set.json")).unwrap();
        serde_json::from_slice::<Value>(&note).unwrap()["set"].clone()
    }

    fn has_one_whole_set_in_use(&self) -> MachineRecord {
        let record = self.record();
        let disks = disk::sound(&self.policy(), &record).unwrap();
        let set = record.set.to_string();
        assert_eq!(disks.len(), 2);
        assert!(
            disks
                .iter()
                .all(|disk| disk.parent().unwrap().ends_with(&set))
        );
        record
    }

    fn runs_with(&self, set: Id, number: Id) {
        let record = self.has_one_whole_set_in_use();
        assert_eq!((record.set, record.spec_rev), (set, 2));
        assert_eq!((record.making, record.retired), (None, Vec::new()));
        for (storage, files) in [
            ("local", of(&[&file_of(NEW), SEED])),
            ("second", of(&[&file_of(BESIDE)])),
        ] {
            let folder = self.folder(storage);
            assert_eq!(listed(&folder), of(&[&set.to_string(), "set.json"]));
            assert_eq!(listed(&folder.join(set.to_string())), files);
            assert_eq!(mode(&folder.join(set.to_string())), 0o711);
            assert_eq!(self.noted(storage), json!(set));
        }
        for disk in self.thrown(number) {
            assert_eq!(data(&disk), DATA);
            assert_eq!(listed(disk.parent().unwrap()).len(), 1);
        }
        self.has_nothing_at_work();
    }

    fn runs_as_before(&self) {
        let record = self.has_one_whole_set_in_use();
        assert_eq!((record.set, record.making), (machine().id(), None));
        for (storage, disk) in BOTH.iter().zip(self.former()) {
            assert_eq!(listed(&self.folder(storage)), of(&[MACHINE, "set.json"]));
            assert_eq!(data(&disk), DATA);
        }
        self.has_nothing_at_work();
    }

    fn has_nothing_at_work(&self) {
        for storage in BOTH {
            assert_eq!(listed(&self.at(storage, "work")), BTreeSet::new());
        }
        assert!(self.jobs.started().is_empty());
    }

    fn starts(&self) {
        let xml = format!(
            "<domain><name>web</name><uuid>{}</uuid><devices>\
             <disk type='file'><source file='{}'/><target dev='vda'/></disk>\
             </devices></domain>",
            machine().uuid(),
            self.former()[0].display()
        );
        self.hypervisor.define(&xml).unwrap();
        self.hypervisor.start(machine()).unwrap();
    }

    fn has_another_machine_that_makes(&self, set: Id) -> MachineId {
        let wanted = Wanted {
            epoch: 1,
            spec_rev: 1,
            spec: &serde_json::from_value(spec()).unwrap(),
            boot_id: None,
        };
        let id = Id::generate();
        let machines = Machines::of(&self.policy());
        machines
            .put(MachineId::from(id), wanted, || Ok(id), |_| Ok(()))
            .unwrap();
        machines.amended(MachineId::from(id), |record| record.making = Some(set));
        MachineId::from(id)
    }

    fn drafted(&self, size_mib: u64) -> PathBuf {
        let draft = self.at("local", "work").join(DRAFT);
        fs::create_dir(&draft).unwrap();
        fs::set_permissions(&draft, Permissions::from_mode(0o700)).unwrap();
        let disk = draft.join(file_of(NEW));
        fs::write(&disk, blank_disk(size_mib)).unwrap();
        fs::write(draft.join(VARIABLES), "of the machine before").unwrap();
        written(&disk);
        disk
    }
}

fn of_a_draft(set: Id, size_mib: u64) -> Value {
    let draft = json!({ "draft": { "operation": DRAFT } });
    let mut args = made(set);
    args["disks"][0]["from"] = draft.clone();
    args["disks"][0]["sizeMib"] = json!(size_mib);
    args["variables"] = draft;
    args
}

#[test]
fn a_power_cut_at_any_step_of_the_switch_leaves_one_whole_set_in_use_and_a_repeat_finishes_it() {
    for steps in 0.. {
        let (node, set) = Node::with_a_set();
        let number = Id::generate();
        power::cut_after(steps);
        let first = node.run(SET_SWITCH, onto(number, set));
        let (cut, _) = power::restored();
        assert!(first.is_ok() || cut, "{steps}");
        let record = node.has_one_whole_set_in_use();
        assert_eq!(record.making.is_none(), record.set == set, "{steps}");
        if record.making.is_some() {
            let started = node.run(MACHINE_START, about(Id::generate()));
            assert_eq!(key(started), "vm.machine.error.set", "{steps}");
        }
        for (former, thrown) in node.former().iter().zip(node.thrown(number)) {
            assert_ne!(former.exists(), thrown.exists(), "{steps}");
            assert!(former.exists() || record.set == set, "{steps}");
            let kept = if former.exists() { former } else { &thrown };
            assert_eq!(data(kept), DATA, "{steps}");
        }
        let answer = node.run(SET_SWITCH, onto(number, set)).unwrap();
        assert_eq!(answer, json!({ "writtenMib": 1 }), "{steps}");
        node.runs_with(set, number);
        if !cut {
            assert!(steps > 50, "{steps}");
            break;
        }
    }
}

#[test]
fn a_power_cut_at_any_step_of_the_making_leaves_the_machine_alone_and_a_repeat_or_a_drop_ends_it() {
    for (steps, repeated) in (0..).flat_map(|steps| [(steps, true), (steps, false)]) {
        let node = Node::new();
        let set = Id::generate();
        power::cut_after(steps);
        let first = node.run(SET_MAKE, made(set));
        let (cut, _) = power::restored();
        assert!(first.is_ok() || cut, "{steps}");
        for disk in node.former() {
            assert_eq!(data(&disk), DATA, "{steps}");
        }
        if repeated {
            node.run(SET_MAKE, made(set)).unwrap();
            assert_eq!(node.record().making, Some(set), "{steps}");
            let work = BOTH.map(|storage| node.work(storage, set));
            assert_eq!(listed(&work[0]), of(&[&file_of(NEW), SEED]), "{steps}");
            assert_eq!(listed(&work[1]), of(&[&file_of(BESIDE)]), "{steps}");
            let disks = [work[0].join(file_of(NEW)), work[1].join(file_of(BESIDE))];
            assert_eq!(disks.each_ref().map(|disk| size(disk)), [10240; 2]);
            assert_eq!(disks.each_ref().map(|disk| mode(disk)), [0o640; 2]);
            assert_eq!([mode(&work[0]), mode(&work[1])], [0o700; 2]);
            assert!(node.jobs.started().is_empty(), "{steps}");
        }
        node.run(SET_DROP, dropped(set)).unwrap();
        node.runs_as_before();
        if !cut && !repeated {
            assert!(steps > 60, "{steps}");
            break;
        }
    }
}

#[test]
fn a_switch_to_a_description_with_another_first_disk_brings_the_seed_and_the_variables_beside_it() {
    for steps in 0.. {
        let node = Node::new();
        node.drafted(5120);
        let set = Id::generate();
        node.run(SET_MAKE, of_a_draft(set, 10240)).unwrap();
        let seed = fs::read(node.work("local", set).join(SEED)).unwrap();
        let number = Id::generate();
        let mut args = onto(number, set);
        args["spec"]["disks"].as_array_mut().unwrap().reverse();
        power::cut_after(steps);
        let first = node.run(SET_SWITCH, args.clone());
        let (cut, _) = power::restored();
        assert!(first.is_ok() || cut, "{steps}");
        node.run(SET_SWITCH, args).unwrap();
        assert_eq!(node.has_one_whole_set_in_use().set, set, "{steps}");
        let [local, second] = BOTH.map(|storage| node.folder(storage).join(set.to_string()));
        assert_eq!(listed(&local), of(&[&file_of(NEW)]), "{steps}");
        let beside = of(&[&file_of(BESIDE), VARIABLES, SEED]);
        assert_eq!(listed(&second), beside, "{steps}");
        assert_eq!(fs::read(second.join(SEED)).unwrap(), seed, "{steps}");
        let variables = fs::read(second.join(VARIABLES)).unwrap();
        assert_eq!(variables, b"of the machine before", "{steps}");
        assert_eq!(
            [SEED, VARIABLES].map(|name| mode(&second.join(name))),
            [0o640; 2]
        );
        node.has_nothing_at_work();
        if !cut {
            assert!(steps > 50, "{steps}");
            break;
        }
    }
}

#[test]
fn a_new_disk_may_lie_in_a_storage_the_machine_was_never_in() {
    let node = Node::new();
    let mut alone = described(Id::generate(), 2, [DISK, SECOND], 20480);
    alone["spec"]["disks"].as_array_mut().unwrap().pop();
    node.run(MACHINE_PUT, alone).unwrap();
    fs::remove_dir_all(node.folder("second")).unwrap();

    let dropped_one = Id::generate();
    node.run(SET_MAKE, made(dropped_one)).unwrap();
    node.run(SET_DROP, dropped(dropped_one)).unwrap();
    assert!(!node.folder("second").exists());
    node.has_nothing_at_work();

    let [set, number] = [Id::generate(), Id::generate()];
    node.run(SET_MAKE, made(set)).unwrap();
    let mut args = onto(number, set);
    args["specRev"] = json!(3);
    node.run(SET_SWITCH, args).unwrap();
    assert_eq!(node.has_one_whole_set_in_use().set, set);
    for storage in BOTH {
        let folder = node.folder(storage);
        assert_eq!(listed(&folder), of(&[&set.to_string(), "set.json"]));
        assert_eq!(node.noted(storage), json!(set));
    }
    let [former, never] = node.thrown(number);
    assert_eq!((data(&former).as_slice(), never.exists()), (DATA, false));
    node.has_nothing_at_work();
}

#[test]
fn a_power_cut_at_any_step_of_the_drop_and_a_repeat_leave_nothing_of_a_set_half_switched_to() {
    for steps in 0.. {
        let (node, set) = Node::with_a_set();
        let entered = node.folder("second").join(set.to_string());
        fs::rename(node.work("second", set), entered).unwrap();
        let args = dropped(set);
        power::cut_after(steps);
        let first = node.run(SET_DROP, args.clone());
        let (cut, _) = power::restored();
        assert!(first.is_ok() || cut, "{steps}");
        assert_eq!(node.has_one_whole_set_in_use().set, machine().id());
        node.run(SET_DROP, args).unwrap();
        node.run(SET_DROP, dropped(set)).unwrap();
        node.runs_as_before();
        if !cut {
            assert!(steps > 20, "{steps}");
            break;
        }
    }
}

#[test]
fn a_switch_that_is_refused_moves_nothing() {
    type Change = fn(&Node, Id, &mut Value);
    let cases: [(&str, Change, &str); 13] = [
        (
            "the machine runs",
            |node, _, _| node.starts(),
            "host.error.exists",
        ),
        (
            "a disk of the description is not in the set",
            |_, _, args| {
                let more = json!({ "id": DISK, "storage": "local", "sizeMib": 10240 });
                args["spec"]["disks"].as_array_mut().unwrap().push(more);
            },
            "vm.set.error.gone",
        ),
        (
            "a disk of the set is not in the description",
            |_, _, args| drop(args["spec"]["disks"].as_array_mut().unwrap().pop()),
            "vm.set.error.gone",
        ),
        (
            "a disk of another size",
            |_, _, args| args["spec"]["disks"][1]["sizeMib"] = json!(10241),
            "vm.set.error.gone",
        ),
        (
            "a set that was not made to the end",
            |node, set, _| fs::remove_file(node.work("local", set).join(SEED)).unwrap(),
            "vm.set.error.gone",
        ),
        (
            "a set nobody makes",
            |_, _, args| args["set"] = json!(UNKNOWN),
            "vm.set.error.gone",
        ),
        (
            "more than the policy gives",
            |_, _, args| args["spec"]["vcpus"] = json!(65),
            "host.error.policy",
        ),
        (
            "a description the node does not take",
            |_, _, args| args["spec"]["name"] = json!("a/b"),
            "host.error.args",
        ),
        (
            "the revision the node has, of another description",
            |_, _, args| args["specRev"] = json!(1),
            "vm.machine.error.revision",
        ),
        (
            "an old epoch",
            |_, _, args| args["epoch"] = json!(9),
            "vm.machine.error.epoch",
        ),
        (
            "a former disk is open",
            |node, _, _| node.volumes.open_by_a_process(&node.former()[1]),
            "host.error.busy",
        ),
        (
            "a new disk is open",
            |node, set, _| {
                let disk = node.work("second", set).join(file_of(BESIDE));
                node.volumes.open_by_a_process(&disk);
            },
            "host.error.busy",
        ),
        (
            "a storage says that the machine runs with this set already",
            |node, set, _| {
                let note = json!({ "version": 1, "machine": MACHINE, "set": set });
                fs::write(node.folder("second").join("set.json"), note.to_string()).unwrap();
            },
            "vm.machine.error.files",
        ),
    ];
    for (case, change, expected) in cases {
        let (node, set) = Node::with_a_set();
        let mut args = onto(Id::generate(), set);
        change(&node, set, &mut args);
        let before = node.files();
        assert_eq!(key(node.run(SET_SWITCH, args)), expected, "{case}");
        assert!(node.files() == before, "{case}");
    }
}

#[test]
fn a_switch_to_the_set_in_use_is_refused_with_a_description_the_node_has_not_applied() {
    let (node, set) = (0..)
        .find_map(|steps| {
            let (node, set) = Node::with_a_set();
            power::cut_after(steps);
            let cut = node.run(SET_SWITCH, onto(Id::generate(), set));
            power::restored();
            assert!(cut.is_err(), "{steps}");
            (node.record().set == set).then_some((node, set))
        })
        .unwrap();
    for (spec_rev, name) in [(3, "web"), (3, "other"), (2, "other")] {
        let mut args = onto(Id::generate(), set);
        args["specRev"] = json!(spec_rev);
        args["spec"]["name"] = json!(name);
        let before = node.files();
        let refused = key(node.run(SET_SWITCH, args));
        assert_eq!(refused, "vm.machine.error.revision", "{spec_rev} {name}");
        assert!(node.files() == before, "{spec_rev} {name}");
    }

    let later = described(Id::generate(), 3, [NEW, BESIDE], 10240);
    node.run(MACHINE_PUT, later).unwrap();
    assert_eq!(node.record().retired, [machine().id()]);
    let number = Id::generate();
    let answer = node.run(SET_SWITCH, onto(number, set)).unwrap();
    assert_eq!(answer, json!({ "writtenMib": 1 }));
    let record = node.has_one_whole_set_in_use();
    assert_eq!((record.set, record.spec_rev), (set, 3));
    assert!(record.retired.is_empty());
    for disk in node.thrown(number) {
        assert_eq!(data(&disk), DATA);
    }
}

#[test]
fn a_set_the_node_cannot_make_is_refused_before_anything_is_written() {
    type Change = fn(&Node, &mut Value);
    let cases: [(&str, Change, &str); 18] = [
        (
            "a storage of the policy the set does not need does not open",
            |node, args| {
                args["disks"][1]["storage"] = json!("local");
                let second = node.site.path("second");
                fs::rename(&second, second.with_extension("away")).unwrap();
            },
            "host.error.io",
        ),
        (
            "such a storage names a set the record has never run with",
            |node, args| {
                args["disks"][1]["storage"] = json!("local");
                let note = json!({ "version": 1, "machine": MACHINE, "set": UNKNOWN });
                fs::write(node.folder("second").join("set.json"), note.to_string()).unwrap();
            },
            "vm.machine.error.files",
        ),
        (
            "a draft that is a set another machine is given",
            |node, args| {
                node.drafted(5120);
                node.has_another_machine_that_makes(DRAFT.parse().unwrap());
                *args = of_a_draft(set_of(args), 10240);
            },
            "host.error.args",
        ),
        (
            "a draft, and a record that does not say what it makes",
            |node, args| {
                node.drafted(5120);
                let other = node.has_another_machine_that_makes(Id::generate());
                let record = node.file_of_the_record();
                let record = record.with_file_name(format!("{}.json", other.id()));
                fs::write(record, "{").unwrap();
                *args = of_a_draft(set_of(args), 10240);
            },
            "vm.machine.error.damaged",
        ),
        (
            "a set under another number",
            |_, args| args["set"] = json!(UNKNOWN),
            "host.error.args",
        ),
        (
            "no disk",
            |_, args| args["disks"] = json!([]),
            "host.error.args",
        ),
        (
            "one disk twice",
            |_, args| args["disks"][1]["disk"] = json!(NEW),
            "host.error.args",
        ),
        (
            "a set made of itself",
            |_, args| {
                let itself = json!({ "draft": { "operation": args["operation"] } });
                args["variables"] = itself;
            },
            "host.error.args",
        ),
        (
            "an image without a digest",
            |_, args| args["disks"][0]["from"] = json!({ "image": { "digest": "../x" } }),
            "host.error.args",
        ),
        (
            "a sealed seed with secrets",
            |_, args| args["sealed"] = json!(true),
            "host.error.args",
        ),
        (
            "a storage the policy does not name",
            |_, args| args["disks"][0]["storage"] = json!("third"),
            "host.error.policy",
        ),
        (
            "a disk over the limit",
            |_, args| args["disks"][0]["sizeMib"] = json!(8_388_609),
            "host.error.policy",
        ),
        (
            "an old epoch",
            |_, args| args["epoch"] = json!(9),
            "vm.machine.error.epoch",
        ),
        (
            "the machine runs",
            |node, _| node.starts(),
            "host.error.exists",
        ),
        (
            "the set the machine runs with",
            |_, args| {
                args["operation"] = json!(MACHINE);
                args["set"] = json!(MACHINE);
            },
            "host.error.exists",
        ),
        (
            "another set is being made",
            |node, _| drop(node.run(SET_MAKE, made(Id::generate())).unwrap()),
            "vm.machine.error.set",
        ),
        (
            "files the record does not name",
            |node, args| {
                let set = set_of(args);
                new_directory(&node.work("second", set));
                fs::write(node.work("second", set).join("notes"), "of a person").unwrap();
            },
            "host.error.not_found",
        ),
        (
            "former sets that do not leave",
            |node, _| {
                let retired: Vec<Id> = (0..8).map(|_| Id::generate()).collect();
                let machines = Machines::of(&node.policy());
                machines.amended(machine(), |record| record.retired = retired);
                fs::remove_file(&node.former()[1]).unwrap();
            },
            "host.error.busy",
        ),
    ];
    for (case, change, expected) in cases {
        let node = Node::new();
        let mut args = made(Id::generate());
        change(&node, &mut args);
        let record = fs::read(node.file_of_the_record()).unwrap();
        assert_eq!(key(node.run(SET_MAKE, args)), expected, "{case}");
        let after = fs::read(node.file_of_the_record()).unwrap();
        assert_eq!(after, record, "{case}");
        let draft = node.at("local", "work").join(DRAFT);
        assert!(!draft.exists() || listed(&draft).len() == 2, "{case}");
    }
}

#[test]
fn a_machine_that_was_given_up_gets_no_other_set_and_loses_the_one_that_was_begun() {
    let (node, set) = Node::with_a_set();
    let given_up = |mut args: Value| {
        args["epoch"] = json!(11);
        args
    };
    node.run(MACHINE_QUARANTINE, given_up(about(Id::generate())))
        .unwrap();
    for (op, args) in [
        (SET_MAKE, made(Id::generate())),
        (SET_SWITCH, onto(Id::generate(), set)),
    ] {
        let before = node.files();
        let refused = node.run(op, given_up(args));
        assert_eq!(key(refused), "vm.machine.error.epoch", "{op}");
        assert!(node.files() == before, "{op}");
    }
    node.run(SET_DROP, given_up(dropped(set))).unwrap();
    node.runs_as_before();
}

#[test]
fn only_the_set_that_is_being_made_is_dropped() {
    let (node, set) = Node::with_a_set();
    let older = fs::read(node.file_of_the_record()).unwrap();
    let strangers = node.at("local", "work").join(UNKNOWN);
    new_directory(&strangers);
    fs::write(strangers.join(file_of(NEW)), DATA).unwrap();
    let refused = |args: Value, expected: &str| {
        let before = node.files();
        assert_eq!(key(node.run(SET_DROP, args)), expected);
        assert!(node.files() == before, "{expected}");
    };
    refused(dropped(MACHINE), "host.error.exists");
    refused(dropped(UNKNOWN), "vm.machine.error.set");

    let number = Id::generate();
    node.run(SET_SWITCH, onto(number, set)).unwrap();
    refused(dropped(set), "host.error.exists");
    refused(dropped(UNKNOWN), "host.error.not_found");
    node.run(SET_DROP, dropped(Id::generate())).unwrap();

    fs::write(node.file_of_the_record(), older).unwrap();
    refused(dropped(set), "vm.machine.error.files");
    assert!(strangers.join(file_of(NEW)).exists());
}

#[test]
fn a_draft_becomes_a_disk_of_the_set_and_grows_to_its_size_with_the_data_and_the_variables() {
    for steps in [None, Some(20), Some(30), Some(40), Some(50)] {
        let node = Node::new();
        node.drafted(5120);
        let set = Id::generate();
        if let Some(steps) = steps {
            power::cut_after(steps);
            let cut = node.run(SET_MAKE, of_a_draft(set, 10240));
            assert!(power::restored().0 && cut.is_err(), "{steps}");
        }
        node.run(SET_MAKE, of_a_draft(set, 10240)).unwrap();
        let work = node.work("local", set);
        assert_eq!(listed(&work), of(&[&file_of(NEW), VARIABLES, SEED]));
        let disk = work.join(file_of(NEW));
        assert_eq!((size(&disk), data(&disk).as_slice()), (10240, DATA));
        assert_eq!([mode(&disk), mode(&work.join(VARIABLES))], [0o640; 2]);
        let variables = fs::read(work.join(VARIABLES)).unwrap();
        assert_eq!(variables, b"of the machine before");
        assert_eq!(listed(&node.at("local", "work")), of(&[&set.to_string()]));
        node.run(SET_SWITCH, onto(Id::generate(), set)).unwrap();
        assert_eq!(node.has_one_whole_set_in_use().set, set);
        node.has_nothing_at_work();
    }
}

#[test]
fn a_draft_that_is_bigger_absent_open_shared_a_link_or_leans_on_another_file_is_not_taken() {
    type Change = fn(&Node, &Path);
    let cases: [(&str, u64, Change, &str); 8] = [
        ("a bigger one", 20480, |_, _| {}, "vm.disk.error.shrink"),
        (
            "none",
            5120,
            |_, disk| fs::remove_file(disk).unwrap(),
            "host.error.not_found",
        ),
        (
            "an open one",
            5120,
            |node, disk| node.volumes.open_by_a_process(disk),
            "host.error.busy",
        ),
        (
            "one that others may write",
            5120,
            |_, disk| fs::set_permissions(disk, Permissions::from_mode(0o666)).unwrap(),
            "host.error.io",
        ),
        (
            "a link to a disk of the machine",
            5120,
            |node, disk| {
                fs::remove_file(disk).unwrap();
                symlink(&node.former()[0], disk).unwrap();
            },
            "host.error.io",
        ),
        (
            "a second name of a disk of the machine",
            5120,
            |node, disk| {
                fs::remove_file(disk).unwrap();
                fs::hard_link(&node.former()[0], disk).unwrap();
            },
            "host.error.io",
        ),
        (
            "one with a parent",
            5120,
            |_, disk| {
                let file = File::options().write(true).open(disk).unwrap();
                file.write_all_at(&[200], 15).unwrap();
            },
            "host.error.io",
        ),
        (
            "variables without a byte",
            5120,
            |_, disk| fs::write(disk.with_file_name(VARIABLES), "").unwrap(),
            "host.error.io",
        ),
    ];
    for (case, size_mib, change, expected) in cases {
        let node = Node::new();
        let disk = node.drafted(size_mib);
        change(&node, &disk);
        let set = Id::generate();
        let refused = node.run(SET_MAKE, of_a_draft(set, 10240));
        assert_eq!(key(refused), expected, "{case}");
        let switched = node.run(SET_SWITCH, onto(Id::generate(), set));
        assert!(switched.is_err(), "{case}");
        fs::remove_dir_all(node.at("local", "work").join(DRAFT)).unwrap();
        node.run(SET_DROP, dropped(set)).unwrap();
        node.runs_as_before();
    }
}

#[test]
fn a_disk_smaller_than_its_image_is_refused_and_a_drop_clears_the_way_for_a_start() {
    let node = Node::new();
    let set = Id::generate();
    let mut args = made(set);
    args["disks"][0]["sizeMib"] = json!(2251);
    assert_eq!(key(node.run(SET_MAKE, args)), "vm.disk.error.shrink");
    let held_back = || {
        let started = node.run(MACHINE_START, about(Id::generate()));
        started.is_err_and(|error| error.key() == "vm.machine.error.set")
    };
    assert!(held_back());
    node.run(SET_DROP, dropped(set)).unwrap();
    assert!(!held_back());
    node.runs_as_before();
}

#[test]
fn a_job_that_takes_long_or_was_killed_is_taken_up_by_a_repeat_and_stopped_by_a_drop() {
    let node = Node::new();
    let [set, other] = [Id::generate(), Id::generate()];
    for _ in 0..2 {
        assert_eq!(key(node.slowly(SET_MAKE, made(set))), "host.error.busy");
    }
    assert_eq!(node.jobs.started().len(), 1);
    node.jobs.finish(&job_of(set), JobPhase::Failed);
    node.run(SET_MAKE, made(set)).unwrap();
    let work = node.work("local", set);
    assert_eq!(listed(&work), of(&[&file_of(NEW), SEED]));
    node.run(SET_DROP, dropped(set)).unwrap();
    node.runs_as_before();

    assert_eq!(key(node.slowly(SET_MAKE, made(other))), "host.error.busy");
    let args = dropped(other);
    let drop = || node.run(SET_DROP, args.clone());
    assert_eq!(key(drop()), "host.error.busy");
    assert_eq!(node.record().making, Some(other));
    node.jobs.finish(&job_of(other), JobPhase::Cancelled);
    drop().unwrap();
    node.runs_as_before();
}

#[test]
fn a_repeat_leaves_the_job_of_the_next_disk_alone_when_the_first_one_is_ready() {
    for storage in BOTH {
        let node = Node::new();
        let set = Id::generate();
        let mut args = made(set);
        args["disks"][0]["sizeMib"] = json!(2252);
        args["disks"][1]["storage"] = json!(storage);
        for _ in 0..3 {
            let answer = node.slowly(SET_MAKE, args.clone());
            assert_eq!(key(answer), "host.error.busy", "{storage}");
            assert_eq!(node.jobs.started().len(), 1, "{storage}");
        }
        assert!(node.work("local", set).join(file_of(NEW)).exists());
        let work = node.work(storage, set);
        fs::write(work.join("disk.qcow2"), blank_disk(10240)).unwrap();
        node.jobs.finish(&job_of(set), JobPhase::Succeeded);
        node.slowly(SET_MAKE, args).unwrap();
        assert_eq!(size(&work.join(file_of(BESIDE))), 10240, "{storage}");
        assert!(node.jobs.started().is_empty(), "{storage}");
    }
}

#[test]
fn a_set_that_was_dropped_is_not_made_again_and_its_making_does_not_hold_the_node() {
    let node = Node::new();
    let held = || crate::hold().held(&node.site.scope_of(&BOTH)).unwrap();
    let refused = |set: Id| {
        assert_eq!(key(node.run(SET_MAKE, made(set))), "vm.set.error.gone");
        node.runs_as_before();
        assert_eq!(held(), [format!("machines of KeelVM: 1 ({MACHINE})")]);
    };
    let begun = Id::generate();
    assert_eq!(key(node.slowly(SET_MAKE, made(begun))), "host.error.busy");
    node.jobs.finish(&job_of(begun), JobPhase::Failed);
    assert_eq!(held().len(), 2);
    node.run(SET_DROP, dropped(begun)).unwrap();
    refused(begun);

    let unrecorded = Id::generate();
    let away = node.site.path("away");
    fs::rename(node.site.path("second"), &away).unwrap();
    assert_eq!(key(node.run(SET_MAKE, made(unrecorded))), "host.error.io");
    fs::rename(&away, node.site.path("second")).unwrap();
    node.run(SET_DROP, dropped(unrecorded)).unwrap();
    refused(unrecorded);

    let whole = Id::generate();
    node.run(SET_MAKE, made(whole)).unwrap();
    node.run(SET_DROP, dropped(whole)).unwrap();
    refused(whole);
}

#[test]
fn a_machine_that_is_forgotten_takes_the_set_that_was_being_made_along() {
    let (node, _) = Node::with_a_set();
    node.run(DISK_TRASH, about(Id::generate())).unwrap();
    node.run(MACHINE_FORGET, about(Id::generate())).unwrap();
    assert!(!node.file_of_the_record().exists());
    for storage in BOTH {
        assert_eq!(listed(&node.at(storage, "machines")), BTreeSet::new());
    }
    node.has_nothing_at_work();
}

#[test]
fn a_power_cut_at_any_step_of_the_forgetting_and_a_repeat_leave_no_making_that_holds_the_node() {
    for steps in 0.. {
        let node = Node::new();
        let held = || crate::hold().held(&node.site.scope_of(&BOTH)).unwrap();
        let set = Id::generate();
        assert_eq!(key(node.slowly(SET_MAKE, made(set))), "host.error.busy");
        node.jobs.finish(&job_of(set), JobPhase::Failed);
        node.run(DISK_TRASH, about(Id::generate())).unwrap();
        for trash in BOTH.map(|storage| node.at(storage, "trash")) {
            for entry in listed(&trash) {
                fs::remove_dir_all(trash.join(entry)).unwrap();
            }
        }
        assert_eq!(held().len(), 2, "{steps}");
        let args = about(Id::generate());
        power::cut_after(steps);
        let first = node.run(MACHINE_FORGET, args.clone());
        let (cut, _) = power::restored();
        assert!(first.is_ok() || cut, "{steps}");
        node.run(MACHINE_FORGET, args).unwrap();
        assert_eq!(held(), Vec::<String>::new(), "{steps}");
        let again = node.run(SET_MAKE, made(set));
        assert_eq!(key(again), "vm.set.error.gone", "{steps}");
        if !cut {
            assert!(steps > 12, "{steps}");
            break;
        }
    }
}

#[test]
fn a_machine_whose_set_is_being_made_holds_the_node_and_files_at_work_alone_do_not() {
    let (node, set) = Node::with_a_set();
    let held = || crate::hold().held(&node.site.scope_of(&BOTH)).unwrap();
    assert_eq!(node.record().making, Some(set));
    assert_eq!(held(), [format!("machines of KeelVM: 1 ({MACHINE})")]);
    let machines = BOTH.map(|storage| node.at(storage, "machines"));
    for place in machines {
        fs::remove_dir_all(place.join(MACHINE)).unwrap();
    }
    fs::remove_file(node.file_of_the_record()).unwrap();
    assert!(node.work("local", set).join(SEED).exists());
    assert!(held().is_empty());
}
