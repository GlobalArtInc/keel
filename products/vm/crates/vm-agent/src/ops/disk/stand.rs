use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File, Permissions};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime};

use keel::sdk::serde_json;
use keel_host_agent::{Access, Agent, Failure, Operation, OperationCall, Policy};
use tokio::runtime::Runtime;

use super::*;
use crate::names::MACHINE_PUT;
use crate::scope::spec;
use crate::testing::{FakeFacts, FakeHypervisor, new_directory};

const VOLUME: &str = "KEEL_VM_XFS";
const DROP_INS: &str = "/run/systemd/system/keel-job-.service.d";
const MACHINE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
const DISK: &str = "01ARZ3NDEKTSV4RRFFQ69G5FD1";
const IMAGE: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const NOBODY: u32 = 65534;
const LITTER: usize = 20_000;
const RESERVE: u64 = 4 << 20;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

struct Host {
    dir: tempfile::TempDir,
    place: tempfile::TempDir,
    runtime: Runtime,
}

struct Ballast(PathBuf);

struct Scope<'a, 'b>(&'a OperationCall<'b>);

impl AgentScope for Scope<'_, '_> {
    fn product(&self) -> &str {
        self.0.product()
    }

    fn policy(&self) -> &Value {
        self.0.policy()
    }

    fn resolve(&self, root: &str, name: &str) -> Result<PathBuf, AgentOpError> {
        self.0.resolve(root, name).map_err(told)
    }

    fn caller_uid(&self) -> u32 {
        self.0.caller_uid()
    }

    fn jobs(&self) -> &dyn AgentJobs {
        self
    }
}

impl AgentJobs for Scope<'_, '_> {
    fn start(&self, job: &AgentJob) -> Result<JobState, AgentOpError> {
        self.0.jobs().start(job).map_err(told)
    }

    fn state(&self, id: &str) -> Result<JobState, AgentOpError> {
        self.0.jobs().state(id).map_err(told)
    }

    fn log(&self, id: &str, lines: usize) -> Result<String, AgentOpError> {
        self.0.jobs().log(id, lines).map_err(told)
    }

    fn cancel(&self, id: &str) -> Result<JobState, AgentOpError> {
        self.0.jobs().cancel(id).map_err(told)
    }

    fn forget(&self, id: &str) -> Result<(), AgentOpError> {
        self.0.jobs().forget(id).map_err(told)
    }
}

fn told(failure: Failure) -> AgentOpError {
    AgentOpError::new(failure.key(), failure.detail())
}

fn carried(op: AgentOp) -> Operation {
    let limit = op.answer_limit().unwrap();
    let (name, class) = (op.name().to_owned(), op.class().to_owned());
    let named = op.clone();
    Operation::new(&name, &class, move |call, args| {
        op.run(&Scope(call), args)
            .map_err(|error| Failure::new(error.key(), error.detail()))
    })
    .access(move |args| match named.access(args) {
        Ok(AgentAccess::Object(key)) => Ok(Access::Object(key)),
        Ok(_) => Ok(Access::Host),
        Err(error) => Err(Failure::new(error.key(), error.detail())),
    })
    .answers_within(limit)
}

fn tool(line: &str) -> String {
    let mut words = line.split(' ');
    let ended = Command::new(words.next().unwrap()).args(words).output();
    let ended = ended.unwrap_or_else(|error| panic!("{line}: {error}"));
    let complaint = String::from_utf8_lossy(&ended.stderr);
    assert!(ended.status.success(), "{line}: {complaint}");
    String::from_utf8_lossy(&ended.stdout).into_owned()
}

fn key<T: std::fmt::Debug>(outcome: Result<T, (String, String)>) -> String {
    outcome.unwrap_err().0
}

fn sized(size_mib: u64) -> Value {
    json!({
        "operation": Id::generate(), "machine": MACHINE, "epoch": 10, "disk": DISK,
        "sizeMib": size_mib,
    })
}

fn of(from: Value, size_mib: u64) -> Value {
    let mut args = sized(size_mib);
    args["from"] = from;
    args
}

fn about() -> Value {
    json!({ "operation": Id::generate(), "machine": MACHINE, "epoch": 10 })
}

fn listed(path: &Path) -> BTreeSet<String> {
    let entries = fs::read_dir(path).unwrap();
    entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

impl Host {
    fn new() -> Self {
        assert!(
            !Path::new(DROP_INS).exists(),
            "{DROP_INS} is there: Keel runs jobs on this host"
        );
        let volume = env::var(VOLUME).unwrap_or_else(|_| panic!("{VOLUME} names an XFS volume"));
        let made = |at: &str| {
            tempfile::Builder::new()
                .prefix("keel-disktest-")
                .permissions(Permissions::from_mode(0o711))
                .tempdir_in(at)
                .unwrap()
        };
        let host = Self {
            dir: made("/var/lib"),
            place: made(&volume),
            runtime: Runtime::new().unwrap(),
        };
        host.serve();
        host.ask(STORAGE_PREPARE, json!({ "storage": "local" }))
            .unwrap();
        host.described(1, 20480);
        let image = host.storage(&format!("images/{IMAGE}.qcow2"));
        let image = image.display();
        tool(&format!("qemu-img create -q -f qcow2 {image} 2252M"));
        write(&image.to_string(), 7, "0 64M");
        tool(&format!("chmod 0444 {image}"));
        host
    }

    fn serve(&self) {
        let root = self.dir.path().display();
        let policy = self.dir.path().join("agent.yaml");
        let text = json!({ "policy": {
            "tools": {
                "jobs": format!("{root}/jobs"), "credentials": format!("{root}/credentials"),
            },
            "products": { "vm": { "classes": { "vm": {
                "state": format!("{root}/vm"),
                "storages": { "local": self.place.path(), "plain": format!("{root}/plain") },
                "bridges": { "br0": { "untagged": true, "vlans": ["120"] } },
            } } } },
        } });
        fs::write(&policy, text.to_string()).unwrap();
        let parts = Parts {
            disk: Ports::of_host(),
            ..Parts::new(
                Arc::new(|_| Box::new(FakeHypervisor::default())),
                Arc::new(FakeFacts::default()),
            )
        };
        let operations = crate::operations(parts).into_iter().map(carried).collect();
        let agent = Agent::new(
            Policy::load(&policy).unwrap(),
            0,
            self.dir.path().join("templates"),
        );
        let agent = agent.extend(operations, Vec::new()).unwrap();
        let bound = self.runtime.block_on(agent.bind(&self.socket())).unwrap();
        self.runtime.spawn(bound.serve(std::future::pending()));
    }

    fn described(&self, spec_rev: i64, size_mib: u64) {
        let mut spec = spec();
        spec["disks"][0]["sizeMib"] = json!(size_mib);
        let args = json!({
            "operation": Id::generate(), "machine": MACHINE, "epoch": 10, "specRev": spec_rev,
            "spec": spec,
        });
        self.ask(MACHINE_PUT, args).unwrap();
    }

    fn filled(&self) -> Ballast {
        let ballast = Ballast(self.storage("ballast"));
        let mut file = File::create(&ballast.0).unwrap();
        let mut held = 1_u64 << 40;
        while held >= 4096 {
            let known = file.metadata().unwrap().len();
            let ended = Command::new("fallocate")
                .args(["-o", &known.to_string(), "-l", &held.to_string()])
                .arg(&ballast.0)
                .output();
            if !ended.unwrap().status.success() {
                held /= 2;
            }
        }
        file.seek(SeekFrom::End(0)).unwrap();
        while file.write_all(&[1; 4096]).is_ok() {}
        ballast
    }

    fn reserve(&self) -> u64 {
        fs::metadata(self.storage(".keel-reserve")).unwrap().len()
    }

    fn socket(&self) -> PathBuf {
        self.dir.path().join("agent.sock")
    }

    fn storage(&self, name: &str) -> PathBuf {
        self.place.path().join(name)
    }

    fn disk(&self) -> PathBuf {
        self.storage(&format!("machines/{MACHINE}/{MACHINE}/{DISK}.qcow2"))
    }

    fn ask(&self, op: &str, args: Value) -> Result<Value, (String, String)> {
        let mut stream = UnixStream::connect(self.socket()).unwrap();
        let request = json!({
            "id": 1, "op": op, "args": args, "actor": { "login": "keel", "level": "service" },
            "request_id": "r", "product": "vm",
        });
        stream.write_all(format!("{request}\n").as_bytes()).unwrap();
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer).unwrap();
        let mut answer: Value = serde_json::from_str(&answer).unwrap();
        if answer["ok"] == true {
            return Ok(answer["data"].take());
        }
        let text = |field: &str| answer["error"][field].as_str().unwrap_or("").to_owned();
        Err((text("key"), text("detail")))
    }

    fn holds(&self, size_mib: u64) {
        let disk = self.disk();
        let found = fs::metadata(&disk).unwrap();
        assert_eq!(
            (found.mode() & 0o7777, found.uid(), found.gid()),
            (0o640, 0, 0)
        );
        let path = disk.display().to_string();
        let told: Value = serde_json::from_str(&tool(&format!(
            "qemu-img info --output=json -f qcow2 {path}"
        )))
        .unwrap();
        assert_eq!(told["virtual-size"], json!(size_mib << 20));
        tool(&format!("qemu-img check -q -f qcow2 {path}"));
        assert_eq!(listed(&self.storage("work")), BTreeSet::new());
    }

    fn usage(&self) -> StorageUsage {
        let answer = self.ask(DISK_USAGE, json!({ "storage": "local" }));
        serde_json::from_value(answer.unwrap()).unwrap()
    }
}

impl Drop for Ballast {
    fn drop(&mut self) {
        fs::remove_file(&self.0).unwrap();
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        for args in [
            &["stop", "keel-job-vm-*.service"][..],
            &["reset-failed", "keel-job-vm-*.service"],
        ] {
            drop(Command::new("systemctl").args(args).output());
        }
        drop(fs::remove_dir_all(DROP_INS));
        tool("systemctl daemon-reload");
    }
}

fn write(disk: &str, byte: u8, at: &str) {
    let ended = Command::new("qemu-io")
        .args(["-f", "qcow2", "-c", &format!("write -P {byte} {at}"), disk])
        .output()
        .unwrap();
    assert!(ended.status.success(), "{ended:?}");
}

fn reads(disk: &Path, byte: u8, at: &str) {
    let ended = Command::new("qemu-io")
        .args(["-f", "qcow2", "-c", &format!("read -P {byte} {at}")])
        .arg(disk)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ended.stdout).into_owned();
    assert!(
        ended.status.success() && !said.contains("failed"),
        "{at}: {said}"
    );
}

#[test]
#[ignore = "needs root, systemd, qemu-img and an XFS volume named by KEEL_VM_XFS: a node for tests"]
fn a_disk_is_cloned_grown_and_thrown_away_on_a_real_volume_and_waits_for_a_process_that_has_it() {
    let host = Host::new();
    let image = json!({ "image": { "digest": IMAGE } });
    let free = host.usage().free_mib;
    let begun = Instant::now();
    host.ask(DISK_CREATE, of(image.clone(), 20480)).unwrap();
    println!("a disk of an image: {:?}", begun.elapsed());
    host.holds(20480);
    assert!(free - host.usage().free_mib < 16, "the blocks are shared");
    write(&host.disk().display().to_string(), 9, "1M 1M");
    for _ in 0..2 {
        host.ask(DISK_GROW, sized(40960)).unwrap();
        host.holds(40960);
    }
    reads(&host.disk(), 7, "0 1M");
    reads(&host.disk(), 9, "1M 1M");
    reads(&host.disk(), 7, "2M 62M");
    reads(&host.storage(&format!("images/{IMAGE}.qcow2")), 7, "0 64M");
    host.described(2, 40960);
    host.ask(DISK_CREATE, of(image, 40960)).unwrap();
    assert_eq!(
        key(host.ask(DISK_GROW, sized(20480))),
        "vm.disk.error.shrink"
    );

    let mut holder = Command::new("qemu-io")
        .args(["-f", "qcow2"])
        .arg(host.disk())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    holder
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"length\n")
        .unwrap();
    holder.stdin.as_mut().unwrap().flush().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    for (op, args) in [(DISK_GROW, sized(81920)), (DISK_TRASH, about())] {
        assert_eq!(key(host.ask(op, args)), "host.error.busy", "{op}");
    }
    drop(holder.stdin.take());
    assert!(holder.wait().unwrap().success());
    host.holds(40960);
    let thrown = about();
    host.ask(DISK_TRASH, thrown.clone()).unwrap();
    assert!(!host.storage(&format!("machines/{MACHINE}")).exists());
    let found = host.usage();
    assert!(found.trash_mib >= 64 && found.used_mib >= found.trash_mib + 64);
    let number = thrown["operation"].as_str().unwrap();
    let kept = host.storage(&format!("trash/{MACHINE}-{number}/{MACHINE}/{DISK}.qcow2"));
    reads(&kept, 9, "1M 1M");
}

#[test]
#[ignore = "needs root, systemd, qemu-img and an XFS volume named by KEEL_VM_XFS: a node for tests"]
fn a_disk_of_nothing_is_made_and_a_full_volume_loses_neither_a_disk_nor_a_byte() {
    let host = Host::new();
    host.ask(DISK_CREATE, of(json!("empty"), 20480)).unwrap();
    host.holds(20480);
    write(&host.disk().display().to_string(), 9, "0 8M");
    let ballast = host.filled();
    let args = sized(8_388_608);
    let grown = host.ask(DISK_GROW, args.clone());
    println!("a growth on a full volume: {grown:?}");
    if let Err((key, _)) = grown {
        assert_eq!(key, "host.error.io");
        host.holds(20480);
    }
    reads(&host.disk(), 9, "0 8M");
    drop(ballast);
    host.ask(DISK_GROW, args).unwrap();
    host.holds(8_388_608);
    reads(&host.disk(), 9, "0 8M");
}

#[test]
#[ignore = "needs root, systemd, qemu-img and an XFS volume named by KEEL_VM_XFS: a node for tests"]
fn a_full_volume_empties_its_trash_and_lets_disks_and_machines_go() {
    let host = Host::new();
    let trash = host.storage("trash");
    let mut spent = 0;
    for entries in 1..=6 {
        host.usage();
        assert_eq!(host.reserve(), RESERVE, "{entries}");
        let entries: Vec<_> = (0..entries)
            .map(|_| trash.join(format!("{}-{}", Id::generate(), Id::generate())))
            .collect();
        for entry in &entries {
            new_directory(entry);
            fs::write(entry.join("disk.qcow2"), vec![1; 8 << 20]).unwrap();
        }
        let old = SystemTime::now() - DAY;
        File::open(&entries[0]).unwrap().set_modified(old).unwrap();
        let ballast = host.filled();
        let full = host.usage();
        println!("{} entries: {full:?}, {}", entries.len(), host.reserve());
        assert!(!entries[0].exists());
        assert_eq!(listed(&trash).len(), entries.len() - 1);
        spent += RESERVE - host.reserve();
        drop(ballast);
        host.usage();

        for disk in [Some(DISK), None] {
            host.ask(DISK_CREATE, of(json!("empty"), 20480)).unwrap();
            let ballast = host.filled();
            let mut args = about();
            args["disk"] = json!(disk);
            host.ask(DISK_TRASH, args).unwrap();
            assert!(!host.disk().exists());
            spent += RESERVE - host.reserve();
            drop(ballast);
        }
        assert_eq!(listed(&trash).len(), entries.len() + 1);
        for name in listed(&trash) {
            fs::remove_dir_all(trash.join(name)).unwrap();
        }
    }
    println!("the reserve gave {spent} bytes");
    assert!(spent > 0, "the volume was never full enough to need it");
}

#[test]
#[ignore = "needs root, systemd, qemu-img and an XFS volume named by KEEL_VM_XFS: a node for tests"]
fn a_volume_in_the_way_is_not_crossed_a_draft_is_not_read_and_a_big_trash_does_not_hold_an_answer()
{
    let host = Host::new();
    let plain = host.dir.path().join("plain");
    new_directory(&plain);
    let prepared = |name: &str| host.ask(STORAGE_PREPARE, json!({ "storage": name }));
    let (key_of_plain, told) = prepared("plain").unwrap_err();
    assert_eq!(key_of_plain, "host.error.io");
    assert!(told.contains("the volume of the system"), "{told}");
    tool(&format!(
        "mount -t tmpfs -o mode=0755 tmpfs {}",
        plain.display()
    ));
    let foreign = prepared("plain");
    tool(&format!("umount {}", plain.display()));
    assert_eq!(key(foreign), "vm.disk.error.clones");
    assert_eq!(listed(&plain), BTreeSet::new());
    let opened = |mode| fs::set_permissions(host.place.path(), Permissions::from_mode(mode));
    opened(0o700).unwrap();
    let (key_of_local, told) = prepared("local").unwrap_err();
    assert_eq!(key_of_local, "host.error.io");
    assert!(told.contains("the storage itself"), "{told}");
    opened(0o711).unwrap();
    prepared("local").unwrap();
    let image = json!({ "image": { "digest": IMAGE } });
    let images = host.storage("images");
    tool(&format!("mount -t tmpfs tmpfs {}", images.display()));
    let made = host.ask(DISK_CREATE, of(image.clone(), 20480));
    tool(&format!("umount {}", images.display()));
    assert_eq!(key(made), "host.error.io");

    let draft = host.storage(&format!("work/{}/disk.qcow2", Id::generate()));
    fs::create_dir(draft.parent().unwrap()).unwrap();
    fs::write(&draft, "of a client").unwrap();
    fs::set_permissions(&draft, Permissions::from_mode(0o666)).unwrap();
    let read = Command::new("cat").arg(&draft).uid(NOBODY).output();
    assert!(!read.unwrap().status.success());
    fs::remove_dir_all(draft.parent().unwrap()).unwrap();

    let entry = host.storage(&format!("trash/{MACHINE}-{}", Id::generate()));
    new_directory(&entry);
    for file in 0..LITTER {
        File::create(entry.join(file.to_string())).unwrap();
    }
    let old = SystemTime::now() - DAY;
    File::open(&entry).unwrap().set_modified(old).unwrap();
    let begun = Instant::now();
    host.ask(DISK_CREATE, of(image, 20480)).unwrap();
    println!(
        "a disk beside a trash of {LITTER} files: {:?}",
        begun.elapsed()
    );
    assert!(begun.elapsed() < PATIENCE);
    host.holds(20480);
    while !listed(&host.storage("trash")).is_empty() {
        assert!(begun.elapsed() < Duration::from_secs(60));
        host.usage();
    }
}
