use std::env;
use std::env::consts::ARCH;
use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::Command;
use std::thread;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel_vm_libvirt::LIBVIRTD_SOCKET;

use super::*;
use crate::Parts;
use crate::names::{HOST_INVENTORY, HOST_PROBE, MACHINE_FORGET, MACHINE_PUT};
use crate::ops::host::{HostInventory, HostProbe};
use crate::scope::{Site, spec};

const GUEST: &str = "/var/lib/keelvm-probe/guest.qcow2";
const IMAGES: &str = "/var/lib/libvirt/images";
const CYCLES: usize = 20;
const RESTARTS: usize = 5;
const CROWD: usize = 200;
const MIB: u64 = 1024 * 1024;
const ROOM: u64 = 240 * MIB;
const BALLAST: u64 = 100 * MIB;
const WRITTEN: u64 = 150 * MIB;
const PATIENCE: Duration = Duration::from_secs(120);
const ANY: Version = Version {
    major: 0,
    minor: 0,
    release: 0,
};

struct Folder(PathBuf);

struct Room {
    place: PathBuf,
    ballast: PathBuf,
}

struct Machine {
    id: MachineId,
    name: String,
}

fn tool(line: &str) {
    let mut words = line.split(' ');
    let ended = Command::new(words.next().unwrap()).args(words).output();
    let ended = ended.unwrap_or_else(|error| panic!("{line}: {error}"));
    let complaint = String::from_utf8_lossy(&ended.stderr);
    assert!(ended.status.success(), "{line}: {complaint}");
}

fn libvirt() -> Libvirt {
    Libvirt::of(Path::new(LIBVIRTD_SOCKET), ANY)
}

fn timed<T>(work: impl FnOnce() -> T) -> (T, Duration) {
    let begun = Instant::now();
    (work(), begun.elapsed())
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !done() {
        assert!(begun.elapsed() < PATIENCE, "{what} did not happen");
        thread::sleep(Duration::from_millis(200));
    }
    println!("{what} after {:?}", begun.elapsed());
}

fn ask(site: &Site, op: &str, args: Value) -> Result<Value, AgentOpError> {
    let operations = crate::operations(Parts::of_host());
    let op = operations.iter().find(|known| known.name() == op).unwrap();
    op.run(&site.scope(), args)
}

fn inventory(site: &Site) -> HostInventory {
    let page = ask(site, HOST_INVENTORY, json!({ "after": null, "limit": 200 }));
    serde_json::from_value(page.unwrap()).unwrap()
}

impl Folder {
    fn new() -> Self {
        let path = Path::new(IMAGES).join(format!("keel-vm-agent-{}", Id::generate()));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o711)).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, bytes: u64) -> PathBuf {
        let path = self.0.join(name);
        File::create_new(&path).unwrap().set_len(bytes).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("{} stays: {error}", self.0.display());
        }
    }
}

impl Room {
    fn new(folder: &Folder) -> Self {
        let file = folder.file("room.img", ROOM);
        let place = folder.0.join("room");
        fs::create_dir(&place).unwrap();
        tool(&format!("mkfs.ext4 -q -F {}", file.display()));
        tool(&format!(
            "mount -o loop {} {}",
            file.display(),
            place.display()
        ));
        let ballast = place.join("ballast");
        fs::write(&ballast, vec![1; BALLAST.try_into().unwrap()]).unwrap();
        Self { place, ballast }
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let ended = Command::new("umount").arg(&self.place).status();
        eprintln!("the room is given back: {ended:?}");
    }
}

impl Machine {
    fn new() -> Self {
        let id = MachineId::from(Id::generate());
        let name = format!("keel-vm-agent-{}", id.id());
        Self { id, name }
    }

    fn xml(&self, devices: &str) -> String {
        let board = match ARCH {
            "aarch64" => "virt",
            "x86_64" => "q35",
            other => panic!("no machine is known for {other}"),
        };
        let (name, uuid) = (&self.name, self.id.uuid());
        format!(
            "<domain type='kvm'>\
             <name>{name}</name>\
             <uuid>{uuid}</uuid>\
             <memory unit='MiB'>256</memory>\
             <vcpu>1</vcpu>\
             <os firmware='efi'>\
             <type arch='{ARCH}' machine='{board}'>hvm</type>\
             <firmware><feature enabled='no' name='secure-boot'/></firmware>\
             </os>\
             <features><acpi/></features>\
             <cpu mode='host-passthrough'/>\
             <devices>{devices}\
             <channel type='unix'><target type='virtio' name='org.qemu.guest_agent.0'/></channel>\
             </devices>\
             </domain>"
        )
    }

    fn traces(&self) -> [PathBuf; 3] {
        let uuid = self.id.uuid();
        [
            format!("/etc/apparmor.d/libvirt/libvirt-{uuid}").into(),
            format!("/etc/apparmor.d/libvirt/libvirt-{uuid}.files").into(),
            format!("/var/log/libvirt/qemu/{}.log", self.name).into(),
        ]
    }

    fn leftovers(&self) -> Vec<PathBuf> {
        let traces = self.traces();
        let uuid = self.id.uuid();
        [
            "/etc/libvirt/qemu",
            "/etc/apparmor.d/libvirt",
            "/run/libvirt/qemu",
            "/var/lib/libvirt/qemu",
            "/var/lib/libvirt/qemu/nvram",
            "/var/lib/libvirt/qemu/channel/target",
            "/var/log/libvirt/qemu",
        ]
        .iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flatten()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let text = path.to_string_lossy();
            text.contains(&uuid) || text.contains(&self.name)
        })
        .filter(|path| !traces.contains(path))
        .collect()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let hypervisor = libvirt();
        if !matches!(hypervisor.domain(self.id), Err(HypervisorError::Missing)) {
            let stopped = hypervisor.destroy(self.id);
            if let Err(error) = hypervisor.undefine(self.id) {
                eprintln!("{} stays: {stopped:?}, {error}", self.name);
            }
        }
        for trace in self.traces() {
            fs::remove_file(trace).ok();
        }
    }
}

fn disk(target: &str, kind: &str, file: &Path) -> String {
    format!(
        "<disk type='file' device='disk'>\
         <driver name='qemu' type='{kind}' cache='none' error_policy='enospace'/>\
         <source file='{}'/>\
         <target dev='{target}' bus='virtio'/>\
         </disk>",
        file.display()
    )
}

fn say(hypervisor: &Libvirt, id: MachineId, command: &Value) -> Outcome<String> {
    hypervisor.guest(id, &command.to_string(), Duration::from_secs(3))
}

fn writer(folder: &Folder, data: &Path) -> Machine {
    let guest = env::var("KEEL_VM_GUEST").unwrap_or_else(|_| GUEST.to_owned());
    assert!(Path::new(&guest).is_file(), "KEEL_VM_GUEST names the guest");
    let machine = Machine::new();
    let system = folder.0.join(format!("{}.qcow2", machine.name));
    tool(&format!(
        "qemu-img create -q -f qcow2 -F qcow2 -b {guest} {}",
        system.display()
    ));
    File::create_new(data).unwrap().set_len(512 * MIB).unwrap();
    let disks = [disk("vda", "qcow2", &system), disk("vdb", "raw", data)];
    let hypervisor = libvirt();
    hypervisor.define(&machine.xml(&disks.concat())).unwrap();
    hypervisor.start(machine.id).unwrap();
    until("an answer of the guest", || {
        say(&hypervisor, machine.id, &json!({ "execute": "guest-ping" })).is_ok()
    });
    let count = format!("count={}", WRITTEN / MIB);
    let write = ["if=/dev/zero", "of=/dev/vdb", "bs=1M", &count];
    let write = json!({
        "execute": "guest-exec",
        "arguments": { "path": "/bin/dd", "arg": write },
    });
    say(&hypervisor, machine.id, &write).unwrap();
    machine
}

fn live() {
    let folder = Folder::new();
    let file = folder.file("disk.raw", 64 * MIB);
    let machine = Machine::new();
    let xml = machine.xml(&disk("vda", "raw", &file));
    let id = machine.id;
    let hypervisor = libvirt();
    let stands = |state, reason| {
        let seen = hypervisor.domain(id).unwrap();
        assert_eq!((seen.state, seen.reason), (state, reason));
        assert_eq!(
            (seen.id, &seen.name, seen.autostart),
            (id, &machine.name, false)
        );
    };
    assert_eq!(hypervisor.start(id), Err(HypervisorError::Missing));
    let misspelt = hypervisor.define(&xml.replace("<devices>", "<device/><devices>"));
    assert!(matches!(misspelt, Err(HypervisorError::Refused(_))));
    hypervisor.define(&xml).unwrap();
    hypervisor.forbid_autostart(id).unwrap();
    stands(DomainState::Stopped, DomainReason::Unknown);
    for state in [
        hypervisor.destroy(id),
        hypervisor.shutdown(id),
        hypervisor.reset(id),
        hypervisor.reboot(id),
        hypervisor.resume(id),
    ] {
        assert_eq!(state, Err(HypervisorError::WrongState));
    }
    hypervisor.start(id).unwrap();
    stands(DomainState::Running, DomainReason::Unknown);
    assert_eq!(hypervisor.start(id), Err(HypervisorError::WrongState));
    assert_eq!(hypervisor.resume(id), Err(HypervisorError::WrongState));
    for live in [true, false] {
        let description = hypervisor.description(id, live).unwrap();
        assert!(description.contains(&machine.name));
    }
    tool(&format!("virsh -q suspend {}", machine.name));
    stands(DomainState::Paused, DomainReason::Host);
    assert_eq!(hypervisor.reset(id), Err(HypervisorError::WrongState));
    hypervisor.resume(id).unwrap();
    stands(DomainState::Running, DomainReason::Unknown);
    hypervisor.reset(id).unwrap();
    hypervisor.reboot(id).unwrap();
    hypervisor.shutdown(id).unwrap();
    hypervisor.destroy(id).unwrap();
    stands(DomainState::Stopped, DomainReason::Host);
    hypervisor.undefine(id).unwrap();
    for gone in [hypervisor.domain(id).map(drop), hypervisor.undefine(id)] {
        assert_eq!(gone, Err(HypervisorError::Missing));
    }
    assert!(machine.leftovers().is_empty(), "{:?}", machine.leftovers());
}

#[test]
#[ignore = "needs root, libvirt and KVM: a node for tests"]
fn the_probe_names_the_versions_of_the_node() {
    let probe = ask(&Site::new(), HOST_PROBE, json!({})).unwrap();
    let probe: HostProbe = serde_json::from_value(probe).unwrap();
    assert_eq!(probe.hypervisor_error, None);
    println!(
        "{:?}, AppArmor {}",
        probe.hypervisor.unwrap(),
        probe.apparmor
    );
}

#[test]
#[ignore = "needs root, libvirt and KVM: a node for tests"]
fn twenty_machines_live_through_everything_and_leave_nothing_while_somebody_lists_them() {
    thread::scope(|scope| {
        let cycles = scope.spawn(|| {
            for cycle in 1..=CYCLES {
                let ((), took) = timed(live);
                println!("machine {cycle} of {CYCLES} is gone after {took:?}");
            }
        });
        let mut longest = Duration::ZERO;
        while !cycles.is_finished() {
            let (seen, took) = timed(|| libvirt().domains());
            seen.unwrap();
            longest = longest.max(took);
            thread::sleep(Duration::from_millis(20));
        }
        cycles.join().unwrap();
        println!("the slowest list of all took {longest:?}");
    });
}

#[test]
#[ignore = "needs root, libvirt, KVM and a guest with an agent: a node for tests"]
fn a_guest_on_a_full_storage_is_paused_for_the_lack_of_space_and_goes_on_when_there_is_some() {
    let folder = Folder::new();
    let room = Room::new(&folder);
    let data = room.place.join("data.raw");
    let machine = writer(&folder, &data);
    let id = machine.id;
    let hypervisor = libvirt();
    let state = || hypervisor.domain(id).unwrap();
    until("the pause", || state().state == DomainState::Paused);
    assert_eq!(state().reason, DomainReason::NoSpace);
    let listed = hypervisor.domains().unwrap();
    let listed = listed.iter().find(|domain| domain.id == id).unwrap();
    assert_eq!(listed.reason, DomainReason::NoSpace);
    hypervisor.resume(id).unwrap();
    until("the second pause", || state().state == DomainState::Paused);
    assert_eq!(state().reason, DomainReason::NoSpace);

    fs::remove_file(&room.ballast).unwrap();
    hypervisor.resume(id).unwrap();
    until("the end of the writing", || {
        fs::metadata(&data).unwrap().blocks() * 512 >= WRITTEN
    });
    assert_eq!(state().state, DomainState::Running);
    hypervisor.shutdown(id).unwrap();
    until("the end of the guest", || {
        state().state == DomainState::Stopped
    });
    assert_eq!(state().reason, DomainReason::Guest);
}

#[test]
#[ignore = "needs root, libvirt, KVM and a guest with an agent: a node for tests"]
fn a_stuck_machine_on_a_full_storage_does_not_hide_that_another_one_has_no_space() {
    let folder = Folder::new();
    let room = Room::new(&folder);
    let writers = ["a.raw", "b.raw"].map(|data| writer(&folder, &room.place.join(data)));
    let hypervisor = libvirt();
    let reasons = || {
        let mut listed = hypervisor.domains().unwrap();
        listed.retain(|seen| writers.iter().any(|writer| writer.id == seen.id));
        listed
            .iter()
            .map(|seen| (seen.id, seen.reason))
            .collect::<Vec<_>>()
    };
    until("the pause of both", || {
        let reasons = reasons();
        reasons
            .iter()
            .all(|(_, reason)| *reason == DomainReason::NoSpace)
    });
    let [(first, _), (second, _)] = reasons()[..] else {
        panic!("both machines are listed");
    };
    let stuck = writers.iter().find(|writer| writer.id == first).unwrap();
    let pid = fs::read_to_string(format!("/run/libvirt/qemu/{}.pid", stuck.name)).unwrap();
    tool(&format!("kill -STOP {}", pid.trim()));
    let (seen, took) = timed(reasons);
    println!("a list with a stuck machine took {took:?}");
    let expected = [
        (first, DomainReason::DiskError),
        (second, DomainReason::NoSpace),
    ];
    assert_eq!(seen, expected);
    let unknown = HypervisorError::Timeout(Sent::Unknown);
    let description = hypervisor.description(first, true);
    assert_eq!(description, Err(unknown.clone()));
    assert!(hypervisor.description(second, true).is_ok());
    let (page, took) = timed(|| inventory(&Site::new()));
    println!("an inventory with a stuck machine took {took:?}");
    let described = |id: MachineId| {
        let mut machines = page.machines.iter();
        let seen = machines.find(|seen| seen.id == id.id());
        seen.map(|seen| seen.described)
    };
    assert_eq!(described(first), Some(false));
    assert_eq!(described(second), Some(true));
    assert_eq!(hypervisor.destroy(first), Err(unknown));
    let (seen, took) = timed(|| hypervisor.domains().map(|seen| seen.len()));
    println!("a list while libvirt ends a stuck machine took {took:?}: {seen:?}");
    until("the end of the stuck machine", || {
        let seen = hypervisor.domain(first);
        seen.is_ok_and(|seen| seen.state == DomainState::Stopped)
    });
}

#[test]
#[ignore = "needs root, libvirt and KVM and restarts libvirt: a node for tests"]
fn a_machine_powered_off_while_libvirt_comes_back_is_off_and_the_answer_says_so() {
    let machine = Machine::new();
    let hypervisor = libvirt();
    hypervisor.define(&machine.xml("")).unwrap();
    for _ in 0..RESTARTS {
        hypervisor.start(machine.id).unwrap();
        tool("systemctl reset-failed libvirtd.service");
        tool("systemctl restart libvirtd.service");
        hypervisor.destroy(machine.id).unwrap();
        let state = hypervisor.domain(machine.id).unwrap().state;
        assert_eq!(state, DomainState::Stopped);
    }
}

#[test]
#[ignore = "needs root, libvirt and KVM and restarts libvirt: a node for tests"]
fn a_restart_of_libvirt_is_not_felt_by_the_next_call() {
    let site = Site::new();
    let machine = Machine::new();
    let off = Machine::new();
    let hypervisor = libvirt();
    for each in [&machine, &off] {
        hypervisor.define(&each.xml("")).unwrap();
        hypervisor.start(each.id).unwrap();
    }
    hypervisor.destroy(off.id).unwrap();
    for how in ["restart", "stop", "kill --signal=KILL"] {
        tool("systemctl reset-failed libvirtd.service");
        tool(&format!("systemctl {how} libvirtd.service"));
        thread::sleep(Duration::from_millis(100));
        let (seen, took) = timed(|| hypervisor.domain(machine.id));
        println!("{how}: the next call took {took:?} and said {seen:?}");
        assert_eq!(seen.unwrap().state, DomainState::Running);
        let known = inventory(&site).machines;
        assert!(known.iter().any(|seen| seen.id == machine.id.id()));
        println!("{how}: {:?}", hypervisor.domain(off.id).unwrap());
    }
}

#[test]
#[ignore = "needs root and libvirt and restarts libvirt: a node for tests"]
fn two_hundred_machines_fit_into_one_page_and_stay_as_they_are_without_a_record() {
    let site = Site::new();
    let hypervisor = libvirt();
    let crowd: Vec<Machine> = (0..CROWD).map(|_| Machine::new()).collect();
    let ((), took) = timed(|| {
        for machine in &crowd {
            let mac = "<interface type='network'><mac address='52:54:00:aa:00:01'/>\
                       <source network='default'/></interface>";
            hypervisor.define(&machine.xml(mac)).unwrap();
        }
    });
    println!("{CROWD} descriptions took {took:?}");
    for _ in 0..5 {
        let (page, took) = timed(|| inventory(&site));
        println!("a page of {} machines took {took:?}", page.machines.len());
        assert_eq!((page.machines.len(), page.next), (CROWD, None));
        for machine in page.machines {
            assert!(machine.described && machine.ownership.is_none());
            assert_eq!(machine.macs, ["52:54:00:aa:00:01"]);
        }
    }
    tool("systemctl stop libvirtd.service");
    let (page, took) = timed(|| inventory(&site));
    println!("the first page of a libvirt that had left took {took:?}");
    assert_eq!(page.machines.len(), CROWD);
    let [foreign, ours] = [crowd[0].id, crowd[1].id];
    let about =
        |id: MachineId| json!({ "operation": Id::generate(), "machine": id.id(), "epoch": 1 });
    let mut put = about(ours);
    put["specRev"] = json!(1);
    put["spec"] = spec();
    ask(&site, MACHINE_PUT, put).unwrap();
    ask(&site, MACHINE_FORGET, about(ours)).unwrap();
    let left_alone = ask(&site, MACHINE_FORGET, about(foreign)).unwrap_err();
    assert_eq!(left_alone.key(), "host.error.not_found");
    assert_eq!(hypervisor.domain(ours), Err(HypervisorError::Missing));
    assert!(hypervisor.domain(foreign).is_ok());
}

#[test]
#[ignore = "needs root, libvirt and KVM: a node for tests"]
fn a_node_with_an_old_libvirt_starts_nothing_and_does_the_rest() {
    let machine = Machine::new();
    let hypervisor = Libvirt::of(Path::new(LIBVIRTD_SOCKET), oldest());
    hypervisor.define(&machine.xml("")).unwrap();
    let started = hypervisor.start(machine.id);
    println!("{:?}: {started:?}", hypervisor.version().unwrap());
    let running = hypervisor.domain(machine.id).unwrap().state == DomainState::Running;
    assert_eq!(running, started.is_ok());
    if let Err(error) = started {
        assert!(matches!(error, HypervisorError::Refused(_)), "{error}");
        hypervisor.undefine(machine.id).unwrap();
    }
}
