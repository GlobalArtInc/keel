use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Permissions};
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt, symlink};
use std::path::Path;
use std::time::SystemTime;

use keel::sdk::serde_json;
use rustix::fs::FlockOperation;
use rustix::io::Errno;

use super::*;
use crate::files::power;
use crate::hypervisor::Sent;
use crate::names::{
    HOST_INVENTORY, HOST_PROBE, MACHINE_FORGET, MACHINE_PUT, MACHINE_QUARANTINE, SEED_WRITE,
};
use crate::ops::host::{HostInventory, HostProbe};
use crate::records::Found;
use crate::scope::{Scope, Site, spec};
use crate::testing::{
    Break, FakeFacts, FakeHypervisor, FakeJobs, FakeVolumes, HypervisorCall, WithQemuImg,
    blank_disk, new_directory,
};

const MACHINE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
const OTHER: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA2";
const SET: &str = "01ARZ3NDEKTSV4RRFFQ69G5FE1";
const BESIDE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FE2";
const NOWHERE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FE3";
const DISK: &str = "01ARZ3NDEKTSV4RRFFQ69G5FD1";
const SECOND: &str = "01ARZ3NDEKTSV4RRFFQ69G5FD2";
const IMAGE: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const DATA: &[u8] = b"what the client wrote";
const AT: u64 = 4096;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const BOTH: [&str; 2] = ["local", "second"];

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

fn sized(number: Id, size_mib: u64) -> Value {
    json!({ "operation": number, "machine": MACHINE, "epoch": 10, "disk": DISK, "sizeMib": size_mib })
}

fn of_image(number: Id, size_mib: u64) -> Value {
    let mut args = sized(number, size_mib);
    args["from"] = json!({ "image": { "digest": IMAGE } });
    args
}

fn of_nothing(number: Id, size_mib: u64) -> Value {
    let mut args = sized(number, size_mib);
    args["from"] = json!("empty");
    args
}

fn about(number: Id) -> Value {
    json!({ "operation": number, "machine": MACHINE, "epoch": 10 })
}

fn alone(number: Id, disk: &str) -> Value {
    let mut args = about(number);
    args["disk"] = json!(disk);
    args
}

fn key<T: std::fmt::Debug>(outcome: Result<T, AgentOpError>) -> String {
    outcome.unwrap_err().key().to_owned()
}

fn machine() -> MachineId {
    MachineId::from(MACHINE.parse::<Id>().unwrap())
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

fn listed(path: &Path) -> BTreeSet<String> {
    let entries = fs::read_dir(path).unwrap();
    entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

fn tree(path: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut places = vec![path.to_owned()];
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

fn two_disks() -> Value {
    let mut spec = spec();
    spec["disks"] = json!([
        { "id": DISK, "storage": "local", "sizeMib": 20480 },
        { "id": SECOND, "storage": "second", "sizeMib": 20480 },
    ]);
    spec
}

fn two_disks_again() -> Value {
    let mut put = about(Id::generate());
    put["specRev"] = json!(2);
    put["spec"] = two_disks();
    put
}

impl Node {
    fn new() -> Self {
        let node = Self {
            site: Site::new(),
            hypervisor: FakeHypervisor::default(),
            volumes: FakeVolumes::default(),
            jobs: FakeJobs::default(),
        };
        node.put(MACHINE);
        Machines::of(&node.site.policy()).switched(machine(), SET.parse().unwrap());
        fs::remove_dir_all(node.folder()).unwrap();
        let image = node.image();
        fs::write(&image, blank_disk(2252)).unwrap();
        fs::set_permissions(image, Permissions::from_mode(0o444)).unwrap();
        node
    }

    fn with_disk() -> Self {
        let node = Self::new();
        node.run(DISK_CREATE, of_image(Id::generate(), 20480))
            .unwrap();
        node.written(DATA);
        node
    }

    fn with_two_storages() -> Self {
        let node = Self::with_disk();
        new_directory(&node.site.path("second"));
        node.wide(STORAGE_PREPARE, json!({ "storage": "second" }))
            .unwrap();
        node.wide(MACHINE_PUT, two_disks_again()).unwrap();
        let mut made = of_nothing(Id::generate(), 20480);
        made["disk"] = json!(SECOND);
        node.wide(DISK_CREATE, made).unwrap();
        node
    }

    fn wide(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
        let jobs = WithQemuImg(self.jobs.clone());
        self.under(self.site.scope_of(&BOTH), &jobs, op, args)
    }

    fn in_storage(&self, storage: &str) -> PathBuf {
        self.site.path(storage).join("machines").join(MACHINE)
    }

    fn laid(&self, storage: &str, set: &str) -> PathBuf {
        let set = self.in_storage(storage).join(set);
        if !set.exists() {
            new_directory(&set);
        }
        let disk = set.join(format!("{NOWHERE}.qcow2"));
        fs::write(&disk, vec![1; 3 << MIB]).unwrap();
        fs::write(set.join("seed.iso"), "a secret").unwrap();
        disk
    }

    fn in_trash(&self, storage: &str, number: Id) -> PathBuf {
        let trash = self.site.path(storage).join("trash");
        trash.join(format!("{MACHINE}-{number}"))
    }

    fn names(&self, storage: &str, set: &str) {
        let note = json!({ "version": 1, "machine": MACHINE, "set": set });
        fs::write(self.in_storage(storage).join("set.json"), note.to_string()).unwrap();
    }

    fn retired(&self) -> Vec<Id> {
        let record = Machines::of(&self.site.policy()).current(machine(), 10);
        record.unwrap().retired
    }

    fn amended(&self, change: impl FnOnce(&mut MachineRecord)) {
        Machines::of(&self.site.policy()).amended(machine(), change);
    }

    fn record(&self) -> PathBuf {
        let records = self.site.path("agent/vm/machines");
        records.join(format!("{MACHINE}.json"))
    }

    fn strange(&self) -> Vec<String> {
        let answer = self.run(HOST_INVENTORY, json!({ "limit": 10 })).unwrap();
        let found: HostInventory = serde_json::from_value(answer).unwrap();
        let mut machines = found.machines.into_iter();
        machines
            .find(|seen| seen.id == machine().id())
            .map_or(Vec::new(), |seen| seen.strange)
    }

    fn put(&self, machine: &str) {
        self.described(machine, 1, &[(DISK, 20480)]);
    }

    fn described(&self, machine: &str, spec_rev: i64, disks: &[(&str, u64)]) {
        let mut spec = spec();
        spec["interfaces"] = json!([]);
        let disks = disks
            .iter()
            .map(|(id, size_mib)| json!({ "id": id, "storage": "local", "sizeMib": size_mib }));
        spec["disks"] = disks.collect();
        let args = json!({
            "operation": Id::generate(), "machine": machine, "epoch": 10, "specRev": spec_rev,
            "spec": spec,
        });
        self.run(MACHINE_PUT, args).unwrap();
    }

    fn run(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
        self.under(self.site.scope(), &WithQemuImg(self.jobs.clone()), op, args)
    }

    fn slowly(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
        self.under(self.site.scope(), &self.jobs, op, args)
    }

    fn under(
        &self,
        scope: Scope,
        jobs: &dyn AgentJobs,
        op: &str,
        args: Value,
    ) -> Result<Value, AgentOpError> {
        let hypervisor = self.hypervisor.clone();
        let parts = Parts {
            disk: Ports {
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
        let answer = op.run(&Running { scope, jobs }, args);
        if let Err(error) = &answer {
            let path = self.site.path("");
            assert!(!error.detail().contains(path.to_str().unwrap()), "{error}");
        }
        answer
    }

    fn storage(&self, name: &str) -> PathBuf {
        self.site.path("local").join(name)
    }

    fn image(&self) -> PathBuf {
        self.storage(&format!("images/{IMAGE}.qcow2"))
    }

    fn folder(&self) -> PathBuf {
        self.storage("machines").join(MACHINE)
    }

    fn set(&self) -> PathBuf {
        self.folder().join(SET)
    }

    fn disk(&self) -> PathBuf {
        self.set().join(format!("{DISK}.qcow2"))
    }

    fn draft(&self, number: Id) -> PathBuf {
        self.storage("work")
            .join(number.to_string())
            .join("disk.qcow2")
    }

    fn written(&self, data: &[u8]) {
        let disk = File::options().write(true).open(self.disk()).unwrap();
        disk.write_all_at(data, AT).unwrap();
    }

    fn data(&self) -> Vec<u8> {
        fs::read(self.disk()).unwrap()[AT as usize..].to_vec()
    }

    fn size(&self) -> u64 {
        qcow2::size(&File::open(self.disk()).unwrap()).unwrap() >> MIB
    }

    fn starts(&self) {
        let xml = format!(
            "<domain><name>web</name><uuid>{}</uuid><devices>\
             <disk type='file'><source file='/elsewhere'/><target dev='vda'/></disk>\
             <disk type='file'><source file='{}'/><target dev='vdb'/></disk>\
             </devices></domain>",
            machine().uuid(),
            self.disk().display()
        );
        self.hypervisor.define(&xml).unwrap();
        self.hypervisor.start(machine()).unwrap();
    }

    fn told(&self) -> Option<u64> {
        self.hypervisor.disk_bytes(machine(), "vdb")
    }

    fn holds_one_disk_of(&self, size_mib: u64) {
        assert_eq!(
            listed(&self.folder()),
            [SET, "set.json"].map(str::to_owned).into()
        );
        assert_eq!(self.noted("local"), SET);
        assert_eq!(listed(&self.set()), [format!("{DISK}.qcow2")].into());
        assert_eq!((self.size(), mode(&self.disk())), (size_mib, 0o640));
        self.has_no_draft();
    }

    fn noted(&self, storage: &str) -> String {
        let bytes = fs::read(self.in_storage(storage).join("set.json")).unwrap();
        let note: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            (&note["version"], &note["machine"]),
            (&json!(1), &json!(MACHINE))
        );
        text(&note["set"])
    }

    fn has_no_draft(&self) {
        assert_eq!(listed(&self.storage("work")), BTreeSet::new());
        assert!(self.jobs.started().is_empty());
    }

    fn aged(&self, name: &str, age: Duration) {
        let entry = File::open(self.storage("trash").join(name)).unwrap();
        entry.set_modified(SystemTime::now() - age).unwrap();
    }

    fn usage(&self) -> StorageUsage {
        let answer = self.run(DISK_USAGE, json!({ "storage": "local" })).unwrap();
        serde_json::from_value(answer).unwrap()
    }
}

#[test]
fn a_disk_is_made_of_an_image_or_of_nothing_and_a_repeat_leaves_it_as_it_is() {
    for args in [of_image, of_nothing] {
        let node = Node::new();
        let number = Id::generate();
        node.run(DISK_CREATE, args(number, 20480)).unwrap();
        node.holds_one_disk_of(20480);
        assert_eq!((mode(&node.folder()), mode(&node.set())), (0o711, 0o711));
        node.written(DATA);
        for number in [number, Id::generate()] {
            node.run(DISK_CREATE, args(number, 20480)).unwrap();
        }
        assert_eq!(node.data(), DATA);
        node.described(MACHINE, 2, &[(DISK, 20481)]);
        let other = node.run(DISK_CREATE, args(Id::generate(), 20481));
        assert_eq!(key(other), "host.error.exists");
        node.holds_one_disk_of(20480);
        assert_eq!(fs::read(node.image()).unwrap(), blank_disk(2252));
    }
}

#[test]
fn a_disk_the_record_the_image_or_the_policy_does_not_allow_is_not_made() {
    let node = Node::new();
    let changed = |field: &str, value: Value| {
        let mut args = of_image(Id::generate(), 20480);
        args[field] = value;
        key(node.run(DISK_CREATE, args))
    };
    let image = |digest: &str| json!({ "image": { "digest": digest } });
    for (field, value, expected) in [
        ("epoch", json!(9), "vm.machine.error.epoch"),
        ("machine", json!(OTHER), "host.error.not_found"),
        ("disk", json!(OTHER), "host.error.not_found"),
        ("sizeMib", json!(0), "host.error.policy"),
        ("sizeMib", json!(8_388_609), "host.error.policy"),
        ("sizeMib", json!(u64::MAX), "host.error.policy"),
        ("sizeMib", json!(20479), "host.error.args"),
        ("sizeMib", json!(20481), "host.error.args"),
        ("from", image(&IMAGE.replace('e', "f")), "host.error.io"),
        ("from", image(&IMAGE.to_uppercase()), "host.error.args"),
        ("from", image("../../etc/shadow"), "host.error.args"),
    ] {
        assert_eq!(changed(field, value.clone()), expected, "{field} {value}");
        assert!(!node.folder().exists());
        node.has_no_draft();
    }
    node.described(MACHINE, 2, &[(DISK, 2251)]);
    assert_eq!(changed("sizeMib", json!(2251)), "vm.disk.error.shrink");
    node.has_no_draft();
    node.described(MACHINE, 3, &[(DISK, 2252)]);
    node.run(DISK_CREATE, of_image(Id::generate(), 2252))
        .unwrap();
    node.holds_one_disk_of(2252);
}

#[test]
fn the_disks_of_a_machine_that_was_given_up_are_neither_made_nor_grown_and_still_leave() {
    let node = Node::with_disk();
    let number = Id::generate();
    let begun = node.slowly(DISK_GROW, sized(number, 40960));
    assert_eq!(key(begun), "host.error.busy");
    node.jobs.finish(&job_of(number), JobPhase::Succeeded);
    node.run(MACHINE_QUARANTINE, about(Id::generate())).unwrap();
    for (op, args) in [
        (DISK_CREATE, of_image(Id::generate(), 20480)),
        (DISK_GROW, sized(number, 40960)),
        (DISK_GROW, sized(Id::generate(), 20480)),
    ] {
        assert_eq!(key(node.run(op, args)), "vm.machine.error.epoch", "{op}");
    }
    node.holds_one_disk_of(20480);
    assert_eq!(node.data(), DATA);
    assert_eq!(node.usage().machines.len(), 1);
    node.run(DISK_TRASH, about(Id::generate())).unwrap();
    assert!(!node.folder().exists());
}

#[test]
fn an_image_that_is_gone_for_a_while_does_not_use_up_the_number_of_a_disk() {
    let node = Node::new();
    let number = Id::generate();
    let begun = node.slowly(DISK_CREATE, of_image(number, 20480));
    assert_eq!(key(begun), "host.error.busy");
    node.jobs.finish(&job_of(number), JobPhase::Succeeded);
    let aside = node.site.path("aside");
    fs::rename(node.image(), &aside).unwrap();
    let made = || node.run(DISK_CREATE, of_image(number, 20480));
    assert_eq!(key(made()), "host.error.io");
    fs::rename(&aside, node.image()).unwrap();
    made().unwrap();
    node.holds_one_disk_of(20480);
}

#[test]
fn a_power_cut_at_any_step_of_the_making_and_a_repeat_give_one_disk_nobody_else_writes() {
    for args in [of_image, of_nothing] {
        for steps in 0.. {
            let node = Node::new();
            let args = args(Id::generate(), 20480);
            power::cut_after(steps);
            let made = node.run(DISK_CREATE, args.clone());
            let (cut, _) = power::restored();
            assert!(made.is_ok() || cut, "{steps}");
            if node.disk().exists() {
                assert_eq!((node.size(), mode(&node.disk())), (20480, 0o640), "{steps}");
            }
            node.run(DISK_CREATE, args).unwrap();
            node.holds_one_disk_of(20480);
            if !cut {
                assert!(steps > 40, "{steps}");
                break;
            }
        }
    }
}

#[test]
fn a_power_cut_at_any_step_of_the_growth_leaves_the_old_disk_or_the_new_one_with_the_data() {
    for steps in 0.. {
        let node = Node::with_disk();
        let args = sized(Id::generate(), 40960);
        power::cut_after(steps);
        let grown = node.run(DISK_GROW, args.clone());
        let (cut, _) = power::restored();
        assert!(grown.is_ok() || cut, "{steps}");
        assert!([20480, 40960].contains(&node.size()), "{steps}");
        assert_eq!((node.data().as_slice(), mode(&node.disk())), (DATA, 0o640));
        node.run(DISK_GROW, args).unwrap();
        node.holds_one_disk_of(40960);
        assert_eq!(node.data(), DATA);
        if !cut {
            assert!(steps > 30, "{steps}");
            break;
        }
    }
}

#[test]
fn a_job_that_takes_long_is_found_again_and_one_that_failed_is_begun_anew() {
    let node = Node::new();
    let [number, second] = [Id::generate(), Id::generate()];
    for _ in 0..2 {
        let answer = node.slowly(DISK_CREATE, of_image(number, 20480));
        assert_eq!(key(answer), "host.error.busy");
    }
    let started = node.jobs.started();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].user, JobUser::Temporary);
    assert_eq!(started[0].network, JobNetwork::None);
    let draft = node.draft(number);
    assert_eq!(started[0].files[0].path, draft);
    assert_eq!(
        (mode(&draft), mode(draft.parent().unwrap())),
        (0o666, 0o700)
    );
    assert!(!node.folder().exists());

    node.jobs.finish(&job_of(number), JobPhase::Failed);
    let answer = node.slowly(DISK_CREATE, of_image(number, 20480));
    assert_eq!(key(answer), "host.error.busy");
    qcow2::resize(
        &File::options().write(true).open(&draft).unwrap(),
        20480 << 20,
    )
    .unwrap();
    node.jobs.finish(&job_of(number), JobPhase::Succeeded);
    node.run(DISK_CREATE, of_image(second, 20480)).unwrap();
    let made = fs::metadata(node.disk()).unwrap().ino();
    node.slowly(DISK_CREATE, of_image(number, 20480)).unwrap();
    assert_eq!(fs::metadata(node.disk()).unwrap().ino(), made);
    node.holds_one_disk_of(20480);
}

fn job_of(number: Id) -> String {
    crate::job_id(number, "disk")
}

#[test]
fn a_disk_written_while_a_bigger_one_was_made_is_grown_from_what_it_holds_now() {
    let node = Node::with_disk();
    let number = Id::generate();
    let answer = node.slowly(DISK_GROW, sized(number, 40960));
    assert_eq!(key(answer), "host.error.busy");
    let draft = File::options()
        .write(true)
        .open(node.draft(number))
        .unwrap();
    qcow2::resize(&draft, 40960 << 20).unwrap();
    node.jobs.finish(&job_of(number), JobPhase::Succeeded);
    node.written(b"WHAT the client wrote");
    node.run(DISK_GROW, sized(number, 40960)).unwrap();
    assert_eq!(node.data(), b"WHAT the client wrote");
    node.holds_one_disk_of(40960);
}

#[test]
fn a_disk_grows_and_never_shrinks_and_one_a_process_has_open_waits() {
    let node = Node::with_disk();
    let grown = |size| node.run(DISK_GROW, sized(Id::generate(), size));
    assert_eq!(key(grown(20479)), "vm.disk.error.shrink");
    assert_eq!(key(grown(8_388_609)), "host.error.policy");
    node.volumes.open_by_a_process(&node.disk());
    assert_eq!(key(grown(40960)), "host.error.busy");
    node.volumes.closed_again(&node.disk());
    node.holds_one_disk_of(20480);
    for _ in 0..2 {
        grown(40960).unwrap();
        node.holds_one_disk_of(40960);
    }
    assert_eq!(node.data(), DATA);
    fs::remove_file(node.disk()).unwrap();
    assert_eq!(key(grown(40960)), "host.error.not_found");
}

#[test]
fn the_disk_of_a_running_machine_is_grown_by_the_hypervisor_and_an_unknown_outcome_is_looked_up() {
    let node = Node::with_disk();
    node.starts();
    let number = Id::generate();
    let lost = HypervisorError::Timeout(Sent::Unknown);
    node.hypervisor
        .fail_next(HypervisorCall::ResizeDisk, lost, Break::After);
    let answer = node.run(DISK_GROW, sized(number, 40960));
    assert_eq!(key(answer), "host.error.timeout");
    assert_eq!(node.told(), Some(40960 << 20));
    let disk = File::options().write(true).open(node.disk()).unwrap();
    qcow2::resize(&disk, 40960 << 20).unwrap();
    let again = HypervisorError::Refused("asked a second time".to_owned());
    node.hypervisor
        .fail_next(HypervisorCall::ResizeDisk, again, Break::Before);
    node.run(DISK_GROW, sized(number, 40960)).unwrap();
    assert_eq!(
        key(node.run(DISK_GROW, sized(Id::generate(), 20480))),
        "vm.disk.error.shrink"
    );
    assert_eq!(
        key(node.run(DISK_GROW, sized(Id::generate(), 81920))),
        "host.error.io"
    );
    node.hypervisor.fail_next(
        HypervisorCall::ResizeDisk,
        HypervisorError::WrongState,
        Break::Before,
    );
    let number = Id::generate();
    let off = node.run(DISK_GROW, sized(number, 81920));
    assert_eq!(key(off), "host.error.busy");
    node.run(DISK_GROW, sized(number, 81920)).unwrap();
    assert_eq!(node.told(), Some(81920 << 20));
    assert_eq!(node.data(), DATA);
}

#[test]
fn a_storage_without_room_or_clones_refuses_and_keeps_the_disk_and_no_draft() {
    let node = Node::with_disk();
    for (error, expected) in [
        (Errno::NOSPC, "host.error.io"),
        (Errno::OPNOTSUPP, "vm.disk.error.clones"),
        (Errno::XDEV, "vm.disk.error.clones"),
    ] {
        node.volumes.refuse_clones(Some(error));
        let number = Id::generate();
        assert_eq!(key(node.run(DISK_GROW, sized(number, 40960))), expected);
        node.holds_one_disk_of(20480);
        assert_eq!(node.data(), DATA);
        node.volumes.refuse_clones(None);
        if error == Errno::NOSPC {
            node.run(DISK_GROW, sized(number, 20481)).unwrap_err();
        }
    }
}

#[test]
fn nothing_is_read_or_written_through_a_link_or_under_a_second_name() {
    let node = Node::new();
    let elsewhere = node.site.path("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let made = |number| node.run(DISK_CREATE, of_image(number, 20480));
    let number = Id::generate();
    for (level, kept) in [
        (node.folder(), false),
        (node.storage("work").join(number.to_string()), false),
        (node.storage("work"), true),
        (node.storage("images"), true),
        (node.storage("machines"), true),
        (node.image(), true),
        (node.site.path("local"), true),
    ] {
        let aside = node.site.path("aside");
        if kept {
            fs::rename(&level, &aside).unwrap();
        }
        symlink(if kept { &aside } else { &elsewhere }, &level).unwrap();
        assert_eq!(key(made(number)), "host.error.io", "{level:?}");
        fs::remove_file(&level).unwrap();
        if kept {
            fs::rename(&aside, &level).unwrap();
        }
    }
    new_directory(&node.folder());
    symlink(&elsewhere, node.set()).unwrap();
    assert_eq!(key(made(number)), "host.error.io");
    fs::remove_file(node.set()).unwrap();
    assert_eq!(listed(&elsewhere), BTreeSet::new());
    let second = node.storage("images/second");
    fs::hard_link(node.image(), &second).unwrap();
    assert_eq!(key(made(number)), "host.error.io");
    fs::remove_file(second).unwrap();
    made(number).unwrap();
    node.holds_one_disk_of(20480);

    let second = node.site.path("second");
    fs::hard_link(node.disk(), &second).unwrap();
    let grown = node.run(DISK_GROW, sized(Id::generate(), 40960));
    assert_eq!(key(grown), "host.error.io");
    fs::remove_file(node.disk()).unwrap();
    symlink(&second, node.disk()).unwrap();
    let grown = node.run(DISK_GROW, sized(Id::generate(), 40960));
    assert_eq!(key(grown), "host.error.io");
    assert_eq!(key(made(Id::generate())), "host.error.io");
}

#[test]
fn a_disk_that_leans_on_another_file_is_neither_cloned_nor_grown() {
    let node = Node::with_disk();
    let mut head = blank_disk(20480);
    head[15] = 200;
    File::options()
        .write(true)
        .open(node.disk())
        .unwrap()
        .write_all_at(&head, 0)
        .unwrap();
    let grown = node.run(DISK_GROW, sized(Id::generate(), 40960));
    assert_eq!(key(grown), "host.error.io");
    assert!(node.jobs.started().is_empty());
}

#[test]
fn a_machine_goes_to_the_trash_without_its_seed_and_its_drafts_and_stays_there_for_a_day() {
    let node = Node::with_disk();
    let seed = json!({
        "operation": Id::generate(), "machine": MACHINE, "epoch": 10, "sealed": false,
        "sources": {
            "instance": OTHER, "hostname": "web", "addresses": [], "secrets": { "keys": [] },
        },
    });
    node.run(SEED_WRITE, seed).unwrap();
    fs::write(node.set().join(".seed.iso.tmp"), "a secret").unwrap();
    let mut other = of_image(Id::generate(), 20480);
    other["machine"] = json!(OTHER);
    node.put(OTHER);
    let draft = Id::generate();
    for args in [sized(draft, 40960), other.clone()] {
        let op = if args["from"].is_null() {
            DISK_GROW
        } else {
            DISK_CREATE
        };
        assert_eq!(key(node.slowly(op, args)), "host.error.busy");
    }
    let number = Id::generate();
    let thrown = || node.run(DISK_TRASH, about(number));
    assert_eq!(key(thrown()), "host.error.busy");
    node.jobs.finish(&job_of(draft), JobPhase::Cancelled);
    node.volumes.open_by_a_process(&node.disk());
    assert_eq!(key(thrown()), "host.error.busy");
    assert!(node.disk().exists());
    node.volumes.closed_again(&node.disk());
    for epoch in [9, 11] {
        for (op, mut args) in [
            (DISK_TRASH, about(Id::generate())),
            (DISK_TRASH, alone(Id::generate(), DISK)),
            (DISK_GROW, sized(Id::generate(), 40960)),
        ] {
            args["epoch"] = json!(epoch);
            assert_eq!(key(node.run(op, args)), "vm.machine.error.epoch", "{op}");
        }
    }
    assert_eq!((node.size(), node.data().as_slice()), (20480, DATA));
    node.written(&vec![1; 3 << MIB]);
    let disk = File::options().write(true).open(node.disk()).unwrap();
    disk.set_len(64 << MIB).unwrap();
    let occupied = 3..64;
    let mib = || {
        let found = node.usage().machines;
        assert_eq!((found.len(), found[0].machine), (2, machine().id()));
        (found[0].disks_mib, found[0].trash_mib)
    };
    let (disks, trash) = mib();
    assert!(occupied.contains(&disks) && trash == 0, "{disks} {trash}");
    thrown().unwrap();
    node.run(DISK_TRASH, about(Id::generate())).unwrap();

    assert!(!node.folder().exists());
    assert_eq!(
        listed(&node.storage("work")),
        [text(&other["operation"])].into()
    );
    let name = format!("{MACHINE}-{number}");
    let entry = node.storage("trash").join(&name);
    assert_eq!(listed(&entry), [SET, "set.json"].map(str::to_owned).into());
    assert_eq!(listed(&entry.join(SET)), [format!("{DISK}.qcow2")].into());
    let found = node.usage();
    assert!(found.whole && found.trash_mib > 0 && found.used_mib >= found.trash_mib);
    let (disks, trash) = mib();
    assert!(occupied.contains(&trash) && disks == 0, "{disks} {trash}");

    node.aged(&name, DAY - Duration::from_secs(60));
    node.usage();
    assert!(entry.exists());
    node.aged(&name, DAY);
    assert_eq!(node.usage().trash_mib, 0);
    assert_eq!(listed(&node.storage("trash")), BTreeSet::new());
}

fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

#[test]
fn a_power_cut_at_any_step_on_the_way_to_the_trash_loses_nothing_and_a_repeat_finishes() {
    for whole in [true, false] {
        for steps in 0.. {
            let node = Node::with_disk();
            fs::write(node.set().join("seed.iso"), "a secret").unwrap();
            let then = SystemTime::now() - DAY * 30;
            File::open(node.folder())
                .unwrap()
                .set_modified(then)
                .unwrap();
            let number = Id::generate();
            let args = if whole {
                about(number)
            } else {
                alone(number, DISK)
            };
            power::cut_after(steps);
            let thrown = node.run(DISK_TRASH, args.clone());
            let (cut, _) = power::restored();
            assert!(thrown.is_ok() || cut, "{steps}");
            node.run(DISK_TRASH, args).unwrap();
            node.usage();
            let entry = node.storage("trash").join(format!("{MACHINE}-{number}"));
            let place = if whole { entry.join(SET) } else { entry };
            assert_eq!(listed(&place), [format!("{DISK}.qcow2")].into(), "{steps}");
            assert_eq!(node.folder().exists(), !whole);
            if !whole {
                assert_eq!(listed(&node.set()), ["seed.iso".to_owned()].into());
            }
            if !cut {
                assert!(steps > 15, "{steps}");
                break;
            }
        }
    }
}

#[test]
fn one_disk_goes_to_the_trash_alone_and_the_machine_keeps_the_rest() {
    let node = Node::with_disk();
    node.described(MACHINE, 2, &[(DISK, 20480), (SECOND, 20480)]);
    let of_second = |mut args: Value| {
        args["disk"] = json!(SECOND);
        args
    };
    let made = of_second(of_nothing(Id::generate(), 20480));
    node.run(DISK_CREATE, made).unwrap();
    fs::write(node.set().join("seed.iso"), "a seed").unwrap();
    let [first, second] = [Id::generate(), Id::generate()];
    for args in [sized(first, 40960), of_second(sized(second, 40960))] {
        assert_eq!(key(node.slowly(DISK_GROW, args)), "host.error.busy");
    }
    node.jobs.finish(&job_of(first), JobPhase::Succeeded);
    let number = Id::generate();
    node.run(DISK_TRASH, alone(number, DISK)).unwrap();
    let [disk, other] = [DISK, SECOND].map(|id| format!("{id}.qcow2"));
    let rest: BTreeSet<_> = [other.clone(), "seed.iso".to_owned()].into();
    assert_eq!(listed(&node.set()), rest);
    assert_eq!(listed(&node.storage("work")), [second.to_string()].into());
    let name = format!("{MACHINE}-{number}");
    let entry = node.storage("trash").join(&name);
    assert_eq!((listed(&entry), mode(&entry)), ([disk].into(), 0o700));
    assert_eq!(node.usage().machines[0].trash_mib, 1);

    node.run(DISK_CREATE, of_image(Id::generate(), 20480))
        .unwrap();
    node.run(DISK_TRASH, alone(number, DISK)).unwrap();
    assert!(node.disk().exists());
    node.described(MACHINE, 3, &[(SECOND, 20480)]);
    for _ in 0..2 {
        node.run(DISK_TRASH, alone(Id::generate(), DISK)).unwrap();
        assert_eq!(listed(&node.set()), rest);
    }
    node.aged(&name, DAY);
    node.usage();
    assert!(!entry.exists());
    assert_eq!(listed(&node.storage("trash")).len(), 1);
}

#[test]
fn a_full_volume_spends_its_reserve_on_the_trash_and_gets_it_back_with_the_room() {
    let node = Node::with_disk();
    let reserve = || fs::metadata(node.storage(".keel-reserve")).unwrap().len() >> MIB;
    let made = || node.run(DISK_CREATE, of_image(Id::generate(), 20480));
    let number = Id::generate();
    power::no_room_in_the_trash_for(3);
    node.run(DISK_TRASH, about(number)).unwrap();
    assert_eq!(reserve(), 1);
    node.aged(&format!("{MACHINE}-{number}"), DAY);
    power::no_room_in_the_trash_for(1);
    assert_eq!(node.usage().trash_mib, 0);
    assert_eq!(listed(&node.storage("trash")), BTreeSet::new());
    assert_eq!(reserve(), 4);
    for args in [about(Id::generate()), alone(Id::generate(), DISK)] {
        made().unwrap();
        power::no_room_in_the_trash_for(5);
        let thrown = || node.run(DISK_TRASH, args.clone());
        assert_eq!(key(thrown()), "host.error.io");
        node.holds_one_disk_of(20480);
        thrown().unwrap();
        assert!(!node.disk().exists());
    }
}

#[test]
fn one_call_at_a_time_is_at_work_on_the_trash_and_the_others_do_not_wait_long() {
    let node = Node::with_disk();
    let taken = File::open(node.storage("trash")).unwrap();
    rustix::fs::flock(&taken, FlockOperation::LockExclusive).unwrap();
    let number = Id::generate();
    let thrown = || node.run(DISK_TRASH, about(number));
    assert_eq!(key(thrown()), "host.error.busy");
    node.holds_one_disk_of(20480);
    assert!(node.usage().whole);
    drop(taken);
    thrown().unwrap();
}

#[test]
fn a_machine_is_forgotten_after_its_disks_and_takes_its_drafts_along() {
    let node = Node::with_disk();
    let known = || !node.site.files("machines").is_empty();
    let grown = Id::generate();
    assert_eq!(
        key(node.slowly(DISK_GROW, sized(grown, 40960))),
        "host.error.busy"
    );
    let refused = node.run(MACHINE_FORGET, about(Id::generate()));
    assert_eq!(key(refused), "host.error.exists");
    assert!(known() && node.draft(grown).exists());
    node.jobs.finish(&job_of(grown), JobPhase::Succeeded);
    fs::remove_file(node.disk()).unwrap();

    let made = Id::generate();
    let begun = node.slowly(DISK_CREATE, of_image(made, 20480));
    assert_eq!(key(begun), "host.error.busy");
    let number = Id::generate();
    let forgotten = || node.run(MACHINE_FORGET, about(number));
    assert_eq!(key(forgotten()), "host.error.busy");
    assert!(known());
    node.jobs.finish(&job_of(made), JobPhase::Cancelled);
    forgotten().unwrap();
    assert!(!known());
    node.has_no_draft();
}

#[test]
fn a_machine_whose_disks_left_one_by_one_leaves_no_folder_but_one_with_something_in_it() {
    for foreign in [None, Some(""), Some(SET)] {
        let node = Node::with_disk();
        node.run(DISK_TRASH, alone(Id::generate(), DISK)).unwrap();
        let notes = foreign.map(|place| node.folder().join(place).join("notes"));
        if let Some(notes) = &notes {
            fs::write(notes, "of an administrator").unwrap();
        }
        node.run(MACHINE_FORGET, about(Id::generate())).unwrap();
        assert!(notes.as_ref().is_none_or(|notes| notes.exists()));
        assert_eq!(node.folder().exists(), notes.is_some());
        let again = node.run(DISK_TRASH, about(Id::generate()));
        if notes.is_some() {
            assert_eq!(key(again), "host.error.not_found");
        } else {
            again.unwrap();
        }
    }
}

#[test]
fn a_storage_root_took_out_of_the_policy_holds_no_machine_back_and_one_that_does_not_open_does() {
    let node = Node::with_disk();
    let under = |storages: &[&str], op: &str, args: &Value| {
        let jobs = WithQemuImg(node.jobs.clone());
        node.under(node.site.scope_of(storages), &jobs, op, args.clone())
    };
    let [lost, volume] = ["lost", "volume"].map(|name| node.site.path(name));
    new_directory(&lost);
    let both = ["local", "lost"];
    under(&both, STORAGE_PREPARE, &json!({ "storage": "lost" })).unwrap();
    let mut spec = spec();
    spec["disks"] = json!([
        { "id": DISK, "storage": "local", "sizeMib": 20480 },
        { "id": SECOND, "storage": "lost", "sizeMib": 20480 },
    ]);
    let mut put = about(Id::generate());
    put["specRev"] = json!(2);
    put["spec"] = spec;
    under(&both, MACHINE_PUT, &put).unwrap();
    let mut made = of_nothing(Id::generate(), 20480);
    made["disk"] = json!(SECOND);
    under(&both, DISK_CREATE, &made).unwrap();

    fs::rename(&lost, &volume).unwrap();
    new_directory(&lost);
    let calls = [
        (DISK_TRASH, alone(Id::generate(), SECOND)),
        (DISK_TRASH, about(Id::generate())),
        (MACHINE_FORGET, about(Id::generate())),
    ];
    for (op, args) in &calls {
        assert_eq!(key(under(&both, op, args)), "host.error.io", "{op} {args}");
    }
    assert!(node.disk().exists() && !node.site.files("machines").is_empty());
    for (op, args) in &calls {
        under(&["local"], op, args).unwrap();
        let one = args["disk"] == json!(SECOND);
        assert_eq!(node.disk().exists(), one, "{op} {args}");
    }
    assert!(node.site.files("machines").is_empty());
    let left = volume.join(format!("machines/{MACHINE}/{SET}/{SECOND}.qcow2"));
    assert!(left.exists());
}

#[test]
fn a_machine_goes_with_every_set_it_has_and_not_while_a_disk_of_any_of_them_is_open() {
    let node = Node::with_two_storages();
    assert_eq!(BOTH.map(|storage| node.noted(storage)), [SET, SET]);
    let disks = BOTH.map(|storage| {
        node.laid(storage, SET);
        node.laid(storage, BESIDE)
    });
    let used = node.wide(DISK_USAGE, json!({ "storage": "second" }));
    let used: StorageUsage = serde_json::from_value(used.unwrap()).unwrap();
    assert!((6..=8).contains(&used.machines[0].disks_mib), "{used:?}");
    let number = Id::generate();
    let thrown = || node.wide(DISK_TRASH, about(number));
    let before = tree(&node.site.path("local/machines"));
    for disk in &disks {
        node.volumes.open_by_a_process(disk);
        assert_eq!(key(thrown()), "host.error.busy");
        assert_eq!(tree(&node.site.path("local/machines")), before);
        assert!(disks.iter().all(|disk| disk.exists()));
        node.volumes.closed_again(disk);
    }
    let forgotten = node.wide(MACHINE_FORGET, about(Id::generate()));
    assert_eq!(key(forgotten), "host.error.exists");
    thrown().unwrap();
    for storage in BOTH {
        assert!(!node.in_storage(storage).exists());
        let trash = node.site.path(storage).join("trash");
        let left = tree(&trash.join(format!("{MACHINE}-{number}")));
        let ends = |end: &str| left.keys().filter(|path| path.ends_with(end)).count();
        assert_eq!(
            (ends(&format!("{NOWHERE}.qcow2")), ends("seed.iso")),
            (2, 0)
        );
    }
}

#[test]
fn a_machine_with_a_disk_in_a_set_it_does_not_run_with_is_not_forgotten() {
    let node = Node::with_disk();
    let disk = node.laid("local", BESIDE);
    node.run(DISK_TRASH, alone(Id::generate(), DISK)).unwrap();
    let forgotten = node.run(MACHINE_FORGET, about(Id::generate()));
    assert_eq!(key(forgotten), "host.error.exists");
    assert!(disk.exists() && node.record().exists());
}

#[test]
fn a_repeat_finishes_what_went_to_the_trash_in_part_and_was_put_again_since() {
    type Change = fn(&Node);
    let made_again: Change = |node| {
        let made = of_image(Id::generate(), 20480);
        node.wide(DISK_CREATE, made).unwrap();
    };
    let cases: [(&str, Change, &[&str], Option<&str>); 3] = [
        ("nothing more", |_| {}, &[SET, "set.json"], None),
        (
            "a file of somebody else",
            |node| fs::write(node.folder().join("notes"), "of an administrator").unwrap(),
            &[SET, "notes", "set.json"],
            None,
        ),
        (
            "the same set",
            made_again,
            &[SET, "set.json"],
            Some("host.error.exists"),
        ),
    ];
    for (case, change, expected, refused) in cases {
        let node = Node::with_two_storages();
        let number = Id::generate();
        let thrown = |number| node.wide(DISK_TRASH, about(number));
        let taken = File::open(node.site.path("second/trash")).unwrap();
        rustix::fs::flock(&taken, FlockOperation::LockExclusive).unwrap();
        assert_eq!(key(thrown(number)), "host.error.busy", "{case}");
        assert!(!node.folder().exists() && node.in_storage("second").exists());
        node.wide(MACHINE_PUT, two_disks_again()).unwrap();
        assert_eq!(listed(&node.folder()), ["set.json".to_owned()].into());
        change(&node);
        drop(taken);
        let answer = thrown(number).map_err(|error| error.key().to_owned());
        assert_eq!(answer.err().as_deref(), refused, "{case}");
        assert!(!node.in_storage("second").exists(), "{case}");
        let first = node.in_trash("local", number);
        let names = expected.iter().map(|name| (*name).to_owned());
        assert_eq!(listed(&first), names.collect(), "{case}");
        let disks = [
            first.join(SET).join(format!("{DISK}.qcow2")),
            node.in_trash("second", number)
                .join(format!("{SET}/{SECOND}.qcow2")),
        ];
        assert!(disks.iter().all(|disk| disk.exists()), "{case}");
        let left = [node.folder(), node.disk()].map(|path| path.exists());
        assert_eq!(left, [refused.is_some(); 2], "{case}");
        thrown(Id::generate()).unwrap();
        assert!(!node.folder().exists(), "{case}");
    }
}

#[test]
fn a_machine_with_snapshots_is_neither_thrown_away_nor_forgotten() {
    let node = Node::with_disk();
    let snapshots = node.folder().join("snapshots");
    new_directory(&snapshots);
    assert_eq!(node.strange(), Vec::<String>::new());
    new_directory(&snapshots.join(BESIDE));
    assert_eq!(node.strange(), ["snapshots"]);
    let before = tree(&node.folder());
    let whole = || node.run(DISK_TRASH, about(Id::generate()));
    assert_eq!(key(whole()), "host.error.exists");
    assert_eq!(tree(&node.folder()), before);
    node.run(DISK_TRASH, alone(Id::generate(), DISK)).unwrap();
    let forgotten = || node.run(MACHINE_FORGET, about(Id::generate()));
    assert_eq!(key(forgotten()), "host.error.exists");
    assert!(node.record().exists());
    fs::remove_dir(snapshots.join(BESIDE)).unwrap();
    forgotten().unwrap();
    assert!(!node.folder().exists() && !node.record().exists());
}

#[test]
fn a_retired_set_goes_to_the_trash_and_a_power_cut_at_any_step_loses_no_disk() {
    for steps in 0.. {
        let node = Node::with_disk();
        let disk = node.laid("local", BESIDE);
        node.amended(|record| record.retired = vec![BESIDE.parse().unwrap()]);
        let number = Id::generate();
        let grown = || node.run(DISK_GROW, sized(number, 20480));
        if steps == 0 {
            node.volumes.open_by_a_process(&disk);
            node.run(DISK_GROW, sized(Id::generate(), 20480)).unwrap();
            assert!(disk.exists() && listed(&node.storage("trash")).is_empty());
            node.volumes.closed_again(&disk);
        }
        power::cut_after(steps);
        let first = grown();
        let (cut, _) = power::restored();
        assert!(first.is_ok() || cut, "{steps}");
        let known = |found: Found| match found {
            Found::Kept(record) => record.retired,
            other => panic!("{steps}: {other:?}"),
        };
        let retired = || known(Machines::of(&node.site.policy()).read(machine()).unwrap());
        let thrown = node.storage("trash").join(format!("{MACHINE}-{number}"));
        let gone = thrown.join(BESIDE).join(format!("{NOWHERE}.qcow2"));
        assert_ne!(disk.exists(), gone.exists(), "{steps}");
        assert!(gone.exists() || retired().len() == 1, "{steps}");
        grown().unwrap();
        assert!(gone.exists() && retired().is_empty(), "{steps}");
        assert_eq!(listed(&thrown.join(BESIDE)).len(), 1, "{steps}");
        node.holds_one_disk_of(20480);
        assert_eq!(node.data(), DATA);
        if !cut {
            assert!(steps > 15, "{steps}");
            break;
        }
    }
}

#[test]
fn a_retired_set_leaves_all_the_storages_or_none() {
    type Change = fn(&Node, &Path);
    let cases: [(&str, Change, bool); 4] = [
        ("nothing in the way", |_, _| {}, true),
        (
            "a disk in use is not there",
            |node, _| fs::remove_file(node.disk()).unwrap(),
            false,
        ),
        (
            "a disk of the second storage is open",
            |node, disk| node.volumes.open_by_a_process(disk),
            false,
        ),
        (
            "the second storage names an unknown set",
            |node, _| node.names("second", NOWHERE),
            false,
        ),
    ];
    for (case, change, leaves) in cases {
        let node = Node::with_two_storages();
        let disks = BOTH.map(|storage| node.laid(storage, BESIDE));
        node.amended(|record| record.retired = vec![BESIDE.parse().unwrap()]);
        change(&node, &disks[1]);
        let files = || BOTH.map(|storage| tree(&node.in_storage(storage)));
        let before = files();
        node.wide(DISK_TRASH, alone(Id::generate(), NOWHERE))
            .unwrap();
        assert_eq!(files() == before, !leaves, "{case}");
        assert_eq!(disks.map(|disk| disk.exists()), [!leaves; 2], "{case}");
        assert_eq!(node.retired().is_empty(), leaves, "{case}");
    }
}

#[test]
fn a_storage_that_names_a_set_the_record_never_ran_with_refuses_a_put_and_a_disk() {
    let put = |epoch: i64| {
        let mut put = about(Id::generate());
        put["epoch"] = json!(epoch);
        put["specRev"] = json!(2);
        put["spec"] = spec();
        put
    };
    for making in [Some(BESIDE), None] {
        let node = Node::with_disk();
        node.amended(|record| record.making = making.map(|set| set.parse().unwrap()));
        node.names("local", BESIDE);
        let made = || node.run(DISK_CREATE, of_nothing(Id::generate(), 20480));
        let refused = "vm.machine.error.files";
        let record = fs::read(node.record()).unwrap();
        let before = tree(&node.folder());
        assert_eq!(key(node.run(MACHINE_PUT, put(9))), "vm.machine.error.epoch");
        assert_eq!(key(node.run(MACHINE_PUT, put(10))), refused);
        assert_eq!(key(made()), refused);
        assert_eq!(tree(&node.folder()), before);
        fs::remove_file(node.disk()).unwrap();
        assert_eq!(key(made()), refused);
        assert!(!node.disk().exists());
        assert_eq!(node.noted("local"), BESIDE);
        assert_eq!(fs::read(node.record()).unwrap(), record);
        node.has_no_draft();
    }
    let node = Node::with_disk();
    node.amended(|record| record.retired = vec![BESIDE.parse().unwrap()]);
    node.names("local", BESIDE);
    node.run(MACHINE_PUT, put(10)).unwrap();
    assert_eq!(node.noted("local"), SET);
}

#[test]
fn a_set_goes_by_a_whole_record_that_names_it_alone_and_what_nobody_names_is_shown() {
    type Change = fn(&mut MachineRecord);
    let cases: [(&str, Change, &[&str]); 5] = [
        ("unnamed", |record| record.retired.clear(), &[BESIDE]),
        (
            "given up",
            |record| record.ownership = Ownership::Quarantined,
            &[],
        ),
        (
            "at work",
            |record| record.making = Some(NOWHERE.parse().unwrap()),
            &[],
        ),
        (
            "old",
            |record| record.set = NOWHERE.parse().unwrap(),
            &[SET],
        ),
        (
            "old and without disks",
            |record| {
                record.set = NOWHERE.parse().unwrap();
                record.spec.disks.clear();
            },
            &[SET],
        ),
    ];
    for (case, change, strange) in cases {
        let node = Node::with_disk();
        node.laid("local", BESIDE);
        fs::write(node.folder().join("notes"), "of an administrator").unwrap();
        node.amended(|record| {
            record.retired = vec![BESIDE.parse().unwrap()];
            change(record);
        });
        let before = tree(&node.folder());
        node.run(DISK_TRASH, alone(Id::generate(), SECOND)).unwrap();
        assert_eq!(tree(&node.folder()), before, "{case}");
        assert_eq!(node.strange(), [strange, &["notes"]].concat(), "{case}");
    }
    for (record, expected) in [
        (Some("{"), "vm.machine.error.damaged"),
        (None, "host.error.not_found"),
    ] {
        let node = Node::with_disk();
        node.laid("local", BESIDE);
        match record {
            Some(text) => fs::write(node.record(), text).unwrap(),
            None => fs::remove_file(node.record()).unwrap(),
        }
        let before = tree(&node.folder());
        for args in [about(Id::generate()), alone(Id::generate(), DISK)] {
            assert_eq!(key(node.run(DISK_TRASH, args)), expected);
        }
        assert_eq!(tree(&node.folder()), before);
        assert_eq!(node.strange(), [SET, BESIDE]);
    }
}

#[test]
fn a_machine_whose_record_is_lost_comes_back_with_the_set_its_storages_agree_on_or_not_at_all() {
    type Change = fn(&Node, &mut Value);
    let refused = Some("vm.machine.error.files");
    let cases: [(&str, Change, Option<&str>); 8] = [
        ("as it was", |_, _| {}, None),
        (
            "another set beside",
            |node, _| drop(node.laid("local", BESIDE)),
            None,
        ),
        (
            "two sets are named",
            |node, _| {
                let [set, beside] = [SET, BESIDE].map(|set| node.in_storage("second").join(set));
                fs::rename(set, beside).unwrap();
                node.names("second", BESIDE);
            },
            refused,
        ),
        (
            "no set is named",
            |node, _| fs::remove_file(node.in_storage("second").join("set.json")).unwrap(),
            refused,
        ),
        (
            "the set is named in a way nobody reads",
            |node, _| {
                let note = json!({ "version": 2, "machine": MACHINE, "set": SET });
                fs::write(node.in_storage("second").join("set.json"), note.to_string()).unwrap();
            },
            refused,
        ),
        (
            "a disk more",
            |_, spec| {
                let disk = json!({ "id": NOWHERE, "storage": "local", "sizeMib": 20480 });
                spec["disks"].as_array_mut().unwrap().push(disk);
            },
            refused,
        ),
        (
            "a disk less",
            |_, spec| drop(spec["disks"].as_array_mut().unwrap().pop()),
            refused,
        ),
        (
            "a disk of another size",
            |_, spec| spec["disks"][1]["sizeMib"] = json!(20481),
            refused,
        ),
    ];
    for (case, change, expected) in cases {
        let node = Node::with_two_storages();
        fs::remove_file(node.record()).unwrap();
        let mut put = two_disks_again();
        change(&node, &mut put["spec"]);
        let files = || BOTH.map(|storage| tree(&node.in_storage(storage)));
        let before = files();
        let answer = node
            .wide(MACHINE_PUT, put)
            .map_err(|error| key::<()>(Err(error)));
        assert_eq!(answer.err().as_deref(), expected, "{case}");
        assert_eq!(files(), before, "{case}");
        assert_eq!(node.record().exists(), expected.is_none(), "{case}");
        if expected.is_none() {
            let record = Machines::of(&node.site.policy()).current(machine(), 10);
            assert_eq!(record.unwrap().set.to_string(), SET, "{case}");
        }
    }
}

#[test]
fn a_power_cut_at_any_step_of_the_first_put_leaves_one_its_repeat_finishes() {
    for steps in 0.. {
        let node = Node::new();
        fs::remove_file(node.record()).unwrap();
        let mut put = two_disks_again();
        put["spec"] = spec();
        power::cut_after(steps);
        let first = node.run(MACHINE_PUT, put.clone());
        let (cut, _) = power::restored();
        assert!(first.is_ok() || cut, "{steps}");
        assert!(node.record().exists() || !node.folder().exists(), "{steps}");
        node.run(MACHINE_PUT, put).unwrap();
        assert_eq!(node.noted("local"), MACHINE, "{steps}");
        assert_eq!(listed(&node.folder()).len(), 1, "{steps}");
        if !cut {
            assert!(steps > 15, "{steps}");
            break;
        }
    }
}

#[test]
fn only_a_machine_that_is_off_goes_to_the_trash_and_one_without_a_record_is_left_alone() {
    let node = Node::with_disk();
    node.starts();
    let thrown = node.run(DISK_TRASH, about(Id::generate()));
    assert_eq!(key(thrown), "host.error.exists");
    assert!(node.disk().exists());
    let mut other = about(Id::generate());
    other["machine"] = json!(OTHER);
    node.run(DISK_TRASH, other.clone()).unwrap();
    other["operation"] = json!(Id::generate());
    new_directory(&node.storage("machines").join(OTHER));
    assert_eq!(key(node.run(DISK_TRASH, other)), "host.error.not_found");
}

#[test]
fn the_trash_is_emptied_a_piece_at_a_time_and_what_the_node_did_not_put_there_stays() {
    let node = Node::new();
    let name = format!("{MACHINE}-{OTHER}");
    let trash = node.storage("trash");
    for level in ["", "inner", "inner/deeper"] {
        new_directory(&trash.join(&name).join(level));
    }
    for file in 0..20 {
        fs::write(trash.join(&name).join(file.to_string()), "x").unwrap();
    }
    fs::write(trash.join(&name).join("inner/deeper/file"), "x").unwrap();
    fs::create_dir(trash.join("of-an-administrator")).unwrap();
    let outside = node.site.path("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("kept"), "x").unwrap();
    symlink(&outside, trash.join(&name).join("link")).unwrap();
    for name in [&name, "of-an-administrator"] {
        node.aged(name, DAY * 2);
    }
    let storage = Storage::open(&node.site.policy(), "local").unwrap();
    storage.sweep(Budget::of(5, DAY));
    let going = format!(".going-{name}");
    let left = listed(&trash.join(&going)).len();
    assert!((17..=18).contains(&left), "{left}");
    for _ in 0..10 {
        storage.sweep(Budget::of(8, DAY));
    }
    assert_eq!(listed(&trash), ["of-an-administrator".to_owned()].into());
    assert!(node.usage().whole);
    let deep = trash.join("of-an-administrator/one/two/three");
    fs::create_dir_all(deep).unwrap();
    assert!(!node.usage().whole);
    assert_eq!(listed(&outside), ["kept".to_owned()].into());
}

#[test]
fn a_folder_taken_out_of_another_in_the_trash_still_counts_for_its_machine() {
    let node = Node::new();
    let trash = node.storage("trash");
    let name = format!("{MACHINE}-{OTHER}");
    let set = trash.join(&name).join(SET);
    for folder in [&trash.join(&name), &set, &set.join("inner")] {
        new_directory(folder);
    }
    fs::write(set.join("inner/file"), "x").unwrap();
    node.aged(&name, DAY);
    let storage = Storage::open(&node.site.policy(), "local").unwrap();
    let counted = MachineUsage {
        machine: machine().id(),
        disks_mib: 0,
        trash_mib: 1,
    };
    let mut seen = BTreeSet::new();
    for _ in 0..2 {
        storage.sweep(Budget::of(1, DAY));
        let left = listed(&trash);
        let nested = format!(".going-{MACHINE}-nested-");
        assert!(
            left.len() == 1 && left.iter().all(|name| name.starts_with(&nested)),
            "{left:?}"
        );
        assert_eq!(storage.usage(DAY).unwrap().machines, [counted]);
        seen.extend(left);
    }
    assert_eq!(seen.len(), 2);
    storage.sweep(Budget::of(1, DAY));
    assert_eq!(listed(&trash), BTreeSet::new());
}

#[test]
fn a_storage_is_prepared_once_and_a_power_cut_at_any_step_leaves_one_that_can_be_prepared() {
    let args = || json!({ "storage": "local" });
    for steps in 0.. {
        let node = Node::new();
        let local = node.site.path("local");
        fs::remove_dir_all(&local).unwrap();
        new_directory(&local);
        fs::create_dir(local.join("lost+found")).unwrap();
        power::cut_after(steps);
        let prepared = node.run(STORAGE_PREPARE, args());
        let (cut, _) = power::restored();
        assert!(prepared.is_ok() || cut, "{steps}");
        assert_eq!(
            Storage::open(&node.site.policy(), "local").is_ok(),
            local.join(".keel-storage").exists()
        );
        node.run(STORAGE_PREPARE, args()).unwrap();
        for (name, expected) in [
            ("machines", 0o711),
            ("images", 0o711),
            ("work", 0o700),
            ("trash", 0o700),
            (".keel-reserve", 0o600),
            (".keel-storage", 0o600),
        ] {
            assert_eq!(mode(&local.join(name)), expected, "{name}");
        }
        assert_eq!(listed(&local).len(), 7, "{steps}");
        node.has_no_draft();
        fs::write(local.join("machines/kept"), "x").unwrap();
        node.run(STORAGE_PREPARE, args()).unwrap();
        assert!(local.join("machines/kept").exists());
        if !cut {
            assert!(steps > 20, "{steps}");
            break;
        }
    }
}

#[test]
fn a_volume_with_something_on_it_of_another_storage_or_unfit_for_disks_is_not_prepared() {
    let node = Node::new();
    let local = node.site.path("local");
    let prepared = |name: &str| node.run(STORAGE_PREPARE, json!({ "storage": name }));
    assert_eq!(key(prepared("other")), "host.error.policy");
    let mark = local.join(".keel-storage");
    fs::write(&mark, "other").unwrap();
    assert_eq!(key(prepared("local")), "host.error.exists");
    fs::remove_file(&mark).unwrap();
    fs::write(local.join("music\n"), "x").unwrap();
    let refused = prepared("local").unwrap_err();
    assert_eq!(refused.key(), "host.error.exists");
    assert!(refused.detail().contains(r#""music\n""#), "{refused}");
    assert!(refused.detail().contains("images"), "{refused}");
    fs::remove_file(local.join("music\n")).unwrap();
    fs::remove_file(node.image()).unwrap();
    node.volumes.are_not_xfs();
    assert_eq!(key(prepared("local")), "vm.disk.error.clones");
    let node = Node::new();
    fs::remove_file(node.site.path("local/.keel-storage")).unwrap();
    fs::remove_file(node.image()).unwrap();
    node.volumes.refuse_clones(Some(Errno::OPNOTSUPP));
    let prepared = || node.run(STORAGE_PREPARE, json!({ "storage": "local" }));
    assert_eq!(key(prepared()), "vm.disk.error.clones");
    node.has_no_draft();
    fs::set_permissions(node.site.path("local"), Permissions::from_mode(0o777)).unwrap();
    assert_eq!(key(prepared()), "host.error.io");
    assert!(!node.site.path("local/.keel-storage").exists());
}

#[test]
fn a_storage_that_would_fill_the_system_or_that_qemu_does_not_reach_is_not_prepared() {
    let node = Node::new();
    let [root, local] = ["", "local"].map(|name| node.site.path(name));
    fs::remove_dir_all(&local).unwrap();
    fs::create_dir(&local).unwrap();
    let opened = |path: &Path, mode| fs::set_permissions(path, Permissions::from_mode(mode));
    opened(&local, 0o711).unwrap();
    let prepared = || node.run(STORAGE_PREPARE, json!({ "storage": "local" }));
    let refused = |told: &str| {
        let refused = prepared().unwrap_err();
        assert_eq!(refused.key(), "host.error.io");
        assert!(refused.detail().contains(told), "{told}: {refused}");
        assert_eq!(listed(&local), BTreeSet::new());
    };
    node.volumes.are_of_the_system(true);
    refused("mount an XFS volume");
    node.volumes.are_of_the_system(false);
    node.volumes.have_to_be_open_below(root.parent().unwrap());
    let name = root.file_name().unwrap().to_str().unwrap();
    opened(&root, 0o750).unwrap();
    refused(&format!("{name:?}, 1 above the storage"));
    opened(&root, 0o711).unwrap();
    opened(&local, 0o750).unwrap();
    refused("\"local\", that of the storage itself");
    opened(&local, 0o711).unwrap();
    prepared().unwrap();
}

#[test]
fn a_storage_that_is_not_mounted_is_not_written_and_its_operations_go_on_when_it_is_back() {
    let node = Node::with_disk();
    let [local, volume] = ["local", "volume"].map(|name| node.site.path(name));
    let prepared = || {
        let probe = node.run(HOST_PROBE, json!({})).unwrap();
        serde_json::from_value::<HostProbe>(probe).unwrap().storages[0].prepared
    };
    let mut unknown = about(Id::generate());
    unknown["machine"] = json!(OTHER);
    let mut first = unknown.clone();
    first["operation"] = json!(Id::generate());
    first["specRev"] = json!(1);
    first["spec"] = spec();
    let calls = [
        (DISK_CREATE, of_image(Id::generate(), 20480)),
        (DISK_GROW, sized(Id::generate(), 40960)),
        (DISK_USAGE, json!({ "storage": "local" })),
        (DISK_TRASH, about(Id::generate())),
        (DISK_TRASH, alone(Id::generate(), SECOND)),
        (DISK_TRASH, unknown),
        (MACHINE_FORGET, about(Id::generate())),
        (MACHINE_PUT, first),
    ];
    let records = node.site.files("machines");
    assert!(prepared());
    fs::rename(&local, &volume).unwrap();
    new_directory(&local);
    assert!(!prepared());
    for (op, args) in &calls {
        let refused = node.run(op, args.clone()).unwrap_err();
        assert_eq!(refused.key(), "host.error.io", "{op}");
        assert!(refused.detail().contains("not mounted"), "{refused}");
    }
    assert_eq!(listed(&local), BTreeSet::new());
    assert_eq!(node.site.files("machines"), records);
    fs::remove_dir(&local).unwrap();
    fs::rename(&volume, &local).unwrap();
    for (op, args) in calls {
        node.run(op, args).unwrap();
    }
}
