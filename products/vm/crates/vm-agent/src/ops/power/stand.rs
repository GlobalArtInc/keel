use std::env;
use std::env::consts::ARCH;
use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::Command;
use std::sync::Arc;

use keel::sdk::serde_json;

use super::*;
use crate::libvirt;
use crate::names::{MACHINE_FORGET, MACHINE_PUT, NET_APPLY, NET_DROP, SEED_WRITE};
use crate::policy::OLDEST_LIBVIRT;
use crate::scope::{Scope, spec};
use crate::testing::{FakeVolumes, new_directory};

const GUEST: &str = "/var/lib/keelvm-probe/guest.qcow2";
const PLACE: &str = "/var/tmp/vm-power";
const DISK: &str = "01ARZ3NDEKTSV4RRFFQ69G5FD1";
const VARIABLES: &str = "nvram.fd";
const PATIENCE: Duration = Duration::from_secs(180);
const TABLE: &str = "nft delete table bridge keel_vm";

struct Stand {
    place: PathBuf,
    dir: tempfile::TempDir,
    bridge: String,
    parts: Parts,
}

struct Guest<'a> {
    stand: &'a Stand,
    machine: Id,
    set: Id,
}

type Owned = (u32, u32, u32);

fn ran(line: &str) -> Result<String, String> {
    let mut words = line.split(' ');
    let ended = Command::new(words.next().unwrap()).args(words).output();
    let ended = ended.map_err(|error| format!("{line}: {error}"))?;
    let complaint = String::from_utf8_lossy(&ended.stderr);
    match ended.status.success() {
        true => Ok(String::from_utf8_lossy(&ended.stdout).into_owned()),
        false => Err(format!("{line}: {complaint}")),
    }
}

fn tool(line: &str) -> String {
    ran(line).unwrap_or_else(|error| panic!("{error}"))
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !done() {
        assert!(begun.elapsed() < PATIENCE, "{what} did not happen");
        thread::sleep(Duration::from_millis(200));
    }
    println!("{what} after {:?}", begun.elapsed());
}

fn owned(path: &Path) -> Owned {
    let found = fs::metadata(path).unwrap();
    (found.uid(), found.gid(), found.mode() & 0o7777)
}

impl Stand {
    fn new() -> Self {
        assert!(
            ran("nft list table bridge keel_vm").is_err(),
            "the table keel_vm is there: Keel runs machines on this host"
        );
        let place = env::var("KEEL_VM_PLACE").unwrap_or_else(|_| PLACE.to_owned());
        let place = PathBuf::from(place);
        fs::create_dir_all(&place).unwrap();
        let bridge = format!("{}-br0", place.file_name().unwrap().to_str().unwrap());
        let mut stand = Self {
            dir: tempfile::Builder::new()
                .permissions(Permissions::from_mode(0o711))
                .tempdir_in(&place)
                .unwrap(),
            place,
            bridge,
            parts: Parts::of_host(),
        };
        let bridge = &stand.bridge;
        tool(&format!(
            "ip link add {bridge} type bridge vlan_filtering 1"
        ));
        tool(&format!("ip link set {bridge} up"));
        new_directory(&stand.dir.path().join("local"));
        let policy = NodePolicy::of(&stand.scope()).unwrap();
        Storage::prepare(&FakeVolumes::default(), &policy, "local").unwrap();
        let found = (stand.parts.hypervisor)(&policy).version().unwrap();
        println!("{found:?}");
        let numbers: Vec<u64> = (found.libvirt.split('.'))
            .map(|number| number.parse().unwrap())
            .collect();
        if numbers < OLDEST_LIBVIRT.to_vec() {
            stand.parts.hypervisor = Arc::new(libvirt::connect_to_any);
        }
        stand
    }

    fn scope(&self) -> Scope {
        let root = self.dir.path();
        Scope(json!({
            "state": root.join("agent"),
            "storages": { "local": root.join("local") },
            "bridges": { &self.bridge: { "vlans": ["120"] } },
        }))
    }

    fn guest(&self, firmware: &str) -> Guest<'_> {
        let guest = Guest {
            stand: self,
            machine: Id::generate(),
            set: Id::generate(),
        };
        let mut spec = spec();
        spec["name"] = json!("web <x> & \"'");
        spec["memoryMib"] = json!(512);
        spec["cpuLevel"] = json!("x86-64-v2");
        spec["firmware"] = json!(firmware);
        spec["interfaces"][0]["bridge"] = json!(self.bridge);
        let put = json!({ "specRev": 1, "spec": spec });
        guest.ask(MACHINE_PUT, put).unwrap();
        let policy = NodePolicy::of(&self.scope()).unwrap();
        let record = Machines::of(&policy).switched(guest.id(), guest.set);
        let storage = Storage::open(&policy, "local").unwrap();
        let folder = storage.machine(guest.machine).set(record.files());
        folder.made().unwrap();
        let image = env::var("KEEL_VM_GUEST").unwrap_or_else(|_| GUEST.to_owned());
        let disk = guest.file(&format!("{DISK}.qcow2"));
        tool(&format!(
            "qemu-img convert -O qcow2 {image} {}",
            disk.display()
        ));
        fs::set_permissions(&disk, Permissions::from_mode(0o640)).unwrap();
        guest.ask(NET_APPLY, json!({})).unwrap();
        let seed = json!({ "sealed": true, "sources": {
            "instance": Id::generate(), "hostname": "web", "secrets": null,
            "addresses": [
                { "ip": "192.0.2.10", "prefix": 24, "gateway": null, "resolvers": [] },
                { "ip": "2001:db8::10", "prefix": 64, "gateway": null, "resolvers": [] },
            ],
        } });
        guest.ask(SEED_WRITE, seed).unwrap();
        guest
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        for line in [&format!("ip link del {}", self.bridge), TABLE] {
            if let Err(error) = ran(line) {
                eprintln!("left behind: {error}");
            }
        }
        if let Err(error) =
            fs::remove_dir_all(self.dir.path()).and_then(|()| fs::remove_dir(&self.place))
        {
            eprintln!("{} stays: {error}", self.place.display());
        }
    }
}

impl Guest<'_> {
    fn id(&self) -> MachineId {
        MachineId::from(self.machine)
    }

    fn folder(&self) -> PathBuf {
        let machines = self.stand.dir.path().join("local/machines");
        machines.join(self.machine.to_string())
    }

    fn file(&self, name: &str) -> PathBuf {
        self.folder().join(self.set.to_string()).join(name)
    }

    fn ask(&self, op: &str, mut args: Value) -> Result<Value, AgentOpError> {
        args["operation"] = json!(Id::generate());
        args["machine"] = json!(self.machine);
        args["epoch"] = json!(10);
        let operations = crate::operations(self.stand.parts.clone());
        let op = operations.iter().find(|known| known.name() == op).unwrap();
        op.run(&self.stand.scope(), args)
    }

    fn change(&self, op: &str) -> Value {
        let begun = Instant::now();
        let answer = self.ask(op, json!({})).unwrap();
        println!("{op} answered {answer} after {:?}", begun.elapsed());
        answer
    }

    fn hypervisor(&self) -> Box<dyn Hypervisor> {
        (self.stand.parts.hypervisor)(&NodePolicy::of(&self.stand.scope()).unwrap())
    }

    fn state(&self) -> DomainState {
        self.hypervisor().domain(self.id()).unwrap().state
    }

    fn say(&self, command: &Value) -> Option<Value> {
        let limit = Duration::from_secs(3);
        let told = self
            .hypervisor()
            .guest(self.id(), &command.to_string(), limit)
            .ok()?;
        serde_json::from_str(&told).ok()
    }

    fn boot(&self) -> Option<String> {
        let path = "/proc/sys/kernel/random/boot_id";
        let open = json!({ "execute": "guest-file-open", "arguments": { "path": path } });
        let handle = self.say(&open)?["return"].as_i64()?;
        let about = json!({ "handle": handle });
        let read = self.say(&json!({ "execute": "guest-file-read", "arguments": about }))?;
        self.say(&json!({ "execute": "guest-file-close", "arguments": about }))?;
        Some(read["return"]["buf-b64"].as_str()?.to_owned())
    }

    fn booted(&self, before: Option<&str>) -> String {
        let mut boot = None;
        until("a boot of the guest", || {
            boot = self.boot().filter(|boot| Some(boot.as_str()) != before);
            boot.is_some()
        });
        boot.unwrap()
    }

    fn process(&self) -> String {
        let file = format!("/run/libvirt/qemu/{}.pid", xml::name(self.id()));
        fs::read_to_string(file).unwrap().trim().to_owned()
    }

    fn opened(&self) -> Vec<PathBuf> {
        let folder = format!("/proc/{}/fd", self.process());
        fs::read_dir(folder)
            .unwrap()
            .filter_map(|entry| fs::read_link(entry.unwrap().path()).ok())
            .collect()
    }

    fn owners(&self) -> [Owned; 3] {
        let disk = format!("{DISK}.qcow2");
        [&disk, "seed.iso", VARIABLES].map(|name| {
            let path = self.file(name);
            if path.exists() {
                owned(&path)
            } else {
                Owned::default()
            }
        })
    }

    fn forgotten(&self) {
        self.ask(MACHINE_STOP, json!({})).unwrap();
        fs::remove_file(self.file(&format!("{DISK}.qcow2"))).unwrap();
        self.change(NET_DROP);
        self.change(MACHINE_FORGET);
        let (uuid, name) = (self.id().uuid(), xml::name(self.id()));
        let left: Vec<PathBuf> = [
            "/etc/libvirt/qemu",
            "/etc/apparmor.d/libvirt",
            "/run/libvirt/qemu",
            "/var/lib/libvirt/qemu",
            "/var/lib/libvirt/qemu/nvram",
            "/var/log/libvirt/qemu",
        ]
        .iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flatten()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let text = path.to_string_lossy();
            text.contains(&uuid) || text.contains(&name)
        })
        .collect();
        assert!(left.is_empty(), "{left:?}");
        assert!(!self.folder().exists());
    }
}

impl Drop for Guest<'_> {
    fn drop(&mut self) {
        let hypervisor = self.hypervisor();
        if !matches!(hypervisor.domain(self.id()), Err(HypervisorError::Missing)) {
            let ended = hypervisor.destroy(self.id());
            let gone = hypervisor.undefine(self.id());
            eprintln!("{} is taken away: {ended:?}, {gone:?}", self.machine);
            crate::remains::remove(Path::new("/"), self.id());
        }
    }
}

fn lives(stand: &Stand, firmware: &str) {
    println!("firmware {firmware}");
    let guest = stand.guest(firmware);
    let bridge = &stand.bridge;
    tool(&format!(
        "ip link set {bridge} type bridge vlan_default_pvid 10"
    ));
    let refused = guest.ask(MACHINE_START, json!({})).unwrap_err();
    println!("the agent refuses: {refused}");
    let (_, command) = refused.detail().rsplit_once(": ").unwrap();
    assert!(command.ends_with("vlan_default_pvid 1"), "{command}");
    tool(command);
    let started = guest.change(MACHINE_START);
    let exact = started["machineType"].as_str().unwrap().to_owned();
    assert!(exact.contains(|character: char| character.is_ascii_digit()));
    guest.change(MACHINE_START);
    let first = guest.booted(None);
    println!("while it runs {:?}", guest.owners());
    let profile = fs::read_to_string(format!("/proc/{}/attr/current", guest.process())).unwrap();
    println!("confined by {}", profile.trim_end_matches(['\0', '\n']));
    assert!(profile.contains(&guest.id().uuid()) || profile.contains("svirt"));
    let port = crate::firewall::interface_name(guest.id(), 0);
    let vlans = tool(&format!("bridge -j vlan show dev {port}"));
    let vlans: Value = serde_json::from_str(&vlans).unwrap();
    let alone = json!([{ "vlan": 120, "flags": ["PVID", "Egress Untagged"] }]);
    assert_eq!(vlans[0]["vlans"], alone);
    assert!(!guest.hypervisor().domain(guest.id()).unwrap().autostart);

    guest.change(MACHINE_REBOOT);
    let second = guest.booted(Some(&first));
    guest.change(MACHINE_RESET);
    guest.booted(Some(&second));
    tool(&format!("virsh -q suspend {}", xml::name(guest.id())));
    guest.change(MACHINE_START);
    assert_eq!(guest.state(), DomainState::Paused);
    guest.change(MACHINE_RESUME);
    assert_eq!(guest.state(), DomainState::Running);

    guest.change(MACHINE_SHUTDOWN);
    until("the end of the guest", || {
        guest.state() == DomainState::Stopped
    });
    let [disk, seed, variables] = guest.owners();
    println!("after it ended {disk:?} {seed:?} {variables:?}");
    assert_eq!(disk, (0, 0, 0o640));
    let kept = match firmware {
        "uefi" => (0, 0, 0o640),
        _ => Owned::default(),
    };
    assert_eq!(variables, kept);

    for name in [&format!("{DISK}.qcow2"), VARIABLES] {
        let path = guest.file(name);
        if path.exists() {
            tool(&format!("chown nobody {}", path.display()));
        }
    }
    println!("after a power loss {:?}", guest.owners());
    assert_eq!(guest.change(MACHINE_START)["machineType"], exact.as_str());
    guest.booted(None);
    tool(&format!("kill -STOP {}", guest.process()));
    guest.change(MACHINE_STOP);
    assert_eq!(guest.state(), DomainState::Stopped);
    println!("after it was killed {:?}", guest.owners());
    guest.forgotten();
}

#[test]
#[ignore = "needs root, libvirt, KVM, nft and a guest with its agent: a node for tests"]
fn a_guest_boots_reboots_ends_and_is_killed_when_it_hangs() {
    let stand = Stand::new();
    lives(&stand, "uefi");
    if ARCH == "x86_64" {
        lives(&stand, "bios");
    }
}

#[test]
#[ignore = "needs root, libvirt, KVM, nft and a guest with its agent: a node for tests"]
fn a_parent_a_guest_wrote_into_its_disk_is_neither_opened_nor_given_away() {
    let stand = Stand::new();
    let guest = stand.guest("uefi");
    guest.change(MACHINE_START);
    guest.change(MACHINE_STOP);
    let secret = stand.dir.path().join("secret.qcow2");
    tool(&format!(
        "qemu-img create -q -f qcow2 {} 64M",
        secret.display()
    ));
    fs::set_permissions(&secret, Permissions::from_mode(0o600)).unwrap();
    let untouched = owned(&secret);
    assert_eq!(untouched, (0, 0, 0o600));
    let disk = guest.file(&format!("{DISK}.qcow2"));
    fs::remove_file(&disk).unwrap();
    tool(&format!(
        "qemu-img create -q -f qcow2 -F qcow2 -b {} {}",
        secret.display(),
        disk.display()
    ));
    let refused = guest.ask(MACHINE_START, json!({})).unwrap_err();
    println!("the agent refuses: {refused}");
    assert_eq!(guest.state(), DomainState::Stopped);
    assert_eq!(owned(&secret), untouched);

    let hypervisor = guest.hypervisor();
    let ours = hypervisor.description(guest.id(), false).unwrap();
    assert!(ours.contains("<backingStore/>"));
    let open = ours.replace("<backingStore/>", "");
    for (description, reaches) in [(&ours, false), (&open, true)] {
        hypervisor.define(description).unwrap();
        hypervisor.start(guest.id()).unwrap();
        let files = guest.opened();
        assert!(files.contains(&disk), "{files:?}");
        println!(
            "with <backingStore/> {}: opened {}, owner {:?}",
            !reaches,
            files.contains(&secret),
            owned(&secret)
        );
        assert_eq!(files.contains(&secret), reaches, "{files:?}");
        assert_eq!(owned(&secret) == untouched, !reaches);
        hypervisor.destroy(guest.id()).unwrap();
    }
    guest.forgotten();
}
