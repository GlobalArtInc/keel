use std::collections::BTreeMap;
use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keel::types::Id;
use keel_vm_agent::MachineId;
use keel_vm_agent::hypervisor::{Domain, DomainReason, DomainState, Hypervisor};
use keel_vm_agent::ops::disk::Ports;
use keel_vm_agent::testing::{FakeFacts, FakeHypervisor, FakeVolumes};

use super::*;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const HERE: &str = "#!/bin/sh\nhere=${0%/usr/bin/*}\nsystem=$here/system\n";
const PROGRAMS: [(&str, &str); 6] = [
    (
        "apt-get",
        r#"echo "apt-get $1" >>"$here/log"
if [ -e "$system/conflict" ] && [ -e "$here/etc/apt/sources.list.d/keel-vm.sources" ]; then
  echo "E: Conflicting values set for option Signed-By" >&2
  exit 100
fi
[ "$1" = install ] || exit 0
for word; do
  case $word in
    libvirt*) about="libvirt install installed 12.9.0-1~bpo13+1" ;;
    qemu*) about="qemu install installed 1:11.1.4+ds-1~bpo13+2" ;;
    ovmf | apparmor | nftables | xfsprogs | openssh-client) about="$word install installed 1" ;;
    *) continue ;;
  esac
  echo "$word $about" >>"$system/packages"
done
: >"$system/on/libvirt-guests.service"
: >"$system/up/libvirt-guests.service"
"#,
    ),
    (
        "apt-cache",
        r#"if [ -e "$system/conflict" ] && [ -e "$here/etc/apt/sources.list.d/keel-vm.sources" ]; then
  echo "E: Conflicting values set for option Signed-By" >&2
  exit 100
fi
echo "$2:"
echo "  Candidate: $(cat "$system/candidate")"
"#,
    ),
    (
        "apt-mark",
        r#"echo "apt-mark $*" >>"$here/log"
for package; do
  sed "s/^$package \([^ ]*\) install /$package \1 hold /" "$system/packages" >"$system/new"
  mv "$system/new" "$system/packages"
done
"#,
    ),
    (
        "dpkg-query",
        r#"[ -n "$3" ] || exec cat "$system/packages"
grep -q "^$3 " "$system/packages" && echo installed || exit 1
"#,
    ),
    (
        SYSTEMCTL,
        r#"for unit; do :; done
case $1 in
  is-enabled) [ -e "$system/on/$unit" ] && echo enabled || exit 1 ;;
  is-active) [ -e "$system/up/$unit" ] && echo active || exit 3 ;;
  show) [ "$(cat "$system/worn")" = "$unit" ] && echo start-limit-hit || echo success ;;
  *)
    echo "systemctl $*" >>"$here/log"
    [ "$1" != reset-failed ] || : >"$system/worn"
    [ "$(cat "$system/worn")" != "$unit" ] || exit 1
    [ "$(cat "$system/broken")" != "$unit" ] || exit 1
    if [ "$1" = enable ]; then
      : >"$system/on/$unit"
      : >"$system/up/$unit"
    fi
    [ "$1" = disable ] || exit 0
    rm -f "$system/on/$unit"
    [ "$2" != --now ] || rm -f "$system/up/$unit"
    ;;
esac
"#,
    ),
    (
        "ip",
        r#"case "$*" in
  *"-4 route"*) echo "[{ \"dst\": \"default\", \"gateway\": \"192.0.2.1\", \"dev\": \"eth0\" }$(cat "$system/routes")]" ;;
  *"-6 route"*) echo "[$(cat "$system/routes-v6")]" ;;
  *address*) echo "[{ \"address\": \"02:00:00:00:00:01\", \"addr_info\": [$(cat "$system/addresses")] }]" ;;
  *) exit 2 ;;
esac
"#,
    ),
];
const DEBIAN: &str = "PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nVERSION_ID=\"13\"\nID=debian\n";
const SHIPPED: &str = include_str!("../../../../deploy/agent.yaml");
const NODE: &str = "policy:\n  uid_range: { from: 100000, to: 165535 }\n";
const ADDRESS: &str =
    r#"{ "family": "inet", "local": "192.0.2.10", "prefixlen": 24, "scope": "global" }"#;
const MACHINE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const HOLD: &str = "apt-mark hold libvirt-clients libvirt-daemon libvirt-daemon-driver-qemu qemu-system-x86 qemu-utils";
const RESTART: &str = "systemctl restart keel-privileged.service";
const RELOAD: &str = "systemctl daemon-reload";
const ENABLE: &str = "systemctl enable --now keel-vm-guests.service";

type Tree = BTreeMap<PathBuf, (u32, Vec<u8>)>;

struct Room {
    base: PathBuf,
    hypervisor: FakeHypervisor,
    facts: FakeFacts,
    volumes: FakeVolumes,
    wanted: Wanted,
    _temporary: tempfile::TempDir,
    _alone: MutexGuard<'static, ()>,
}

impl Room {
    fn new(policy: &str) -> Self {
        let alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let temporary = tempfile::tempdir().unwrap();
        let room = Self {
            base: temporary.path().canonicalize().unwrap(),
            hypervisor: FakeHypervisor::default(),
            facts: FakeFacts::default(),
            volumes: FakeVolumes::default(),
            wanted: Wanted::default(),
            _temporary: temporary,
            _alone: alone,
        };
        for folder in [
            "run",
            "etc/apt/preferences.d",
            "etc/apt/sources.list.d",
            "etc/systemd/system",
        ] {
            fs::create_dir_all(room.path(folder)).unwrap();
        }
        for (name, script) in PROGRAMS {
            let path = format!("usr/bin/{name}");
            room.put(&path, &(HERE.to_owned() + script));
            fs::set_permissions(room.path(&path), Permissions::from_mode(0o755)).unwrap();
        }
        let ours = fs::metadata(&room.base).unwrap();
        let numbers = format!("root:x:{}:", ours.uid());
        room.put("etc/passwd", &numbers);
        room.put("etc/group", &format!("root:x:{}:\n", ours.gid()));
        room.put(OS_RELEASE, DEBIAN);
        room.put("etc/network/interfaces", "");
        room.put("system/candidate", "12.9.0-1~bpo13+1");
        room.put("system/routes", "");
        room.put("system/addresses", ADDRESS);
        room.put("system/packages", "bash bash install installed 5.2.37-2\n");
        room.put("system/broken", "");
        room.put("system/worn", "");
        room.put("system/on/keel-privileged.service", "");
        room.put("system/up/keel-privileged.service", "");
        room.put(agent::POLICY, policy);
        room
    }

    fn ready() -> Self {
        let room = Self::new(SHIPPED);
        let volume = room.volume("var/lib/keel-vm/local");
        let mount = format!("36 35 8:1 / {volume} rw shared:1 - xfs /dev/vdb rw\n");
        room.put(MOUNTS, &mount);
        room.bridge("br0", "eth0");
        fs::create_dir_all(room.path("sys/class/net/eth0/device")).unwrap();
        room
    }

    fn installed(&self) {
        let packages: String = PACKAGES
            .iter()
            .map(|package| match package.name {
                name if name.starts_with("libvirt") => {
                    format!("{name} libvirt install installed 12.9.0-1~bpo13+1\n")
                }
                name if name.starts_with("qemu") => format!("{name} qemu install installed 1\n"),
                name => format!("{name} {name} install installed 1\n"),
            })
            .collect();
        self.put("system/packages", &packages);
        self.put(UNIT, UNIT_TEXT);
        self.put(
            DROP_IN,
            "[Unit]\nWantsMountsFor=\"{base}/var/lib/keel-vm/local\"\n",
        );
        for unit in [GUESTS, FROM_THE_NETWORK[0], ASKS_THE_GUESTS] {
            self.put(&format!("system/on/{unit}"), "");
            self.put(&format!("system/up/{unit}"), "");
        }
    }

    fn machine(&self, state: DomainState) -> Domain {
        let domain = Domain {
            id: MachineId::from(MACHINE.parse::<Id>().unwrap()),
            name: "somebody".to_owned(),
            state,
            reason: DomainReason::Unknown,
            autostart: true,
        };
        self.hypervisor.insert(domain.clone(), &[]);
        domain
    }

    fn volume(&self, folder: &str) -> String {
        let path = self.path(folder);
        fs::create_dir_all(&path).unwrap();
        path.into_os_string().into_string().unwrap()
    }

    fn want_storage(&mut self, name: &str, folder: &str) {
        let path = self.path(folder);
        self.wanted.storages.push((name.to_owned(), path));
    }

    fn bridge(&self, name: &str, port: &str) {
        for folder in ["bridge", &format!("brif/{port}")] {
            fs::create_dir_all(self.path(&format!("sys/class/net/{name}/{folder}"))).unwrap();
        }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.base.join(path.trim_start_matches('/'))
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text.replace("{base}", self.base.to_str().unwrap())).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path(path)).unwrap()
    }

    fn log(&self) -> Vec<String> {
        let log = fs::read_to_string(self.path("log")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    fn times(&self, line: &str) -> usize {
        self.log().iter().filter(|logged| *logged == line).count()
    }

    fn tree(&self, folder: &str) -> Tree {
        let mut found = Tree::new();
        let mut folders = vec![self.path(folder)];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let about = fs::symlink_metadata(&path).unwrap();
                let text = match about.is_dir() {
                    true => Vec::new(),
                    false => fs::read(&path).unwrap(),
                };
                if about.is_dir() && path != self.path("run") {
                    folders.push(path.clone());
                }
                found.insert(path, (about.mode(), text));
            }
        }
        found
    }

    fn work(&self) -> Work<'_> {
        let hypervisor = self.hypervisor.clone();
        let mut parts = Parts::new(
            Arc::new(move |_| Box::new(hypervisor.clone())),
            Arc::new(self.facts.clone()),
        );
        parts.disk = Ports {
            volumes: Arc::new(self.volumes.clone()),
            ..Ports::default()
        };
        Work {
            base: &self.base,
            parts,
            patience: Duration::ZERO,
            wanted: self.wanted.clone(),
        }
    }

    fn perform(&self, check: bool) -> Result<Vec<String>, Fault> {
        let mut said = Vec::new();
        let asked = Asked {
            check,
            ..Asked::default()
        };
        self.work()
            .perform(asked, &mut |line| said.push(line.to_owned()))?;
        Ok(said)
    }

    fn run(&self) -> Vec<String> {
        self.perform(false).unwrap()
    }

    fn json(&self) -> Value {
        let answer = self.work().answer(&mut |_| {}).unwrap();
        serde_json::from_str(&answer).unwrap()
    }
}

fn untagged() -> BridgePolicy {
    BridgePolicy {
        untagged: true,
        vlans: Vec::new(),
    }
}

fn has(said: &[String], text: &str) -> bool {
    said.iter().any(|line| line.contains(text))
}

#[test]
fn a_check_tells_the_whole_way_and_changes_nothing_and_neither_does_a_repeat() {
    let room = Room::ready();
    let before = room.tree("");
    let answer = room.json();
    let names: Vec<&str> = PACKAGES.iter().map(|package| package.name).collect();
    assert_eq!(answer["packages"], json!(names));
    assert_eq!(
        (&answer["found"], &answer["refusal"]),
        (&json!([]), &Value::Null)
    );
    let storage = room.path("var/lib/keel-vm/local");
    assert_eq!(
        answer["storages"],
        json!([{ "name": "local", "path": storage, "freeMib": 1_000_000, "totalMib": 1_048_576 }])
    );
    assert_eq!(
        answer["bridges"],
        json!([{ "name": "br0", "untagged": true, "vlans": [] }])
    );
    let said = room.perform(true).unwrap();
    for change in answer["changes"].as_array().unwrap() {
        assert!(has(&said, &format!("to do: {}", change.as_str().unwrap())));
    }
    assert_eq!(said.last().unwrap(), "nothing is changed: this was a check");
    assert_eq!(room.tree(""), before);

    room.run();
    let entries = [
        (STORAGES, storage_entry("local", &storage)),
        (BRIDGES, bridge_entry("br0", &untagged())),
    ];
    let after = section::with(SHIPPED, true, &entries).unwrap();
    assert_eq!(room.read(agent::POLICY), after);
    assert_eq!(room.read(KEPT), SHIPPED);
    let mode = |path: &str| fs::metadata(room.path(path)).unwrap().mode() & 0o7777;
    assert_eq!((mode(KEPT), mode("var/lib/keel-vm/local")), (0o600, 0o711));
    assert_eq!(room.read("var/lib/keel-vm/local/.keel-storage"), "local");
    assert_eq!(
        (room.read(SOURCE), room.read(PIN)),
        (SOURCE_TEXT.to_owned(), PIN_TEXT.to_owned())
    );
    let log = [
        "apt-get update",
        "apt-get install",
        "systemctl restart libvirtd.service",
        "systemctl disable --now libvirt-guests.service",
        HOLD,
        RELOAD,
        ENABLE,
        RESTART,
    ];
    assert_eq!(room.log(), log);
    assert_eq!(room.read(UNIT), UNIT_TEXT);
    let volume = format!("[Unit]\nWantsMountsFor=\"{}\"\n", storage.display());
    assert_eq!(room.read(DROP_IN), volume);
    assert_eq!((mode(DROP_INS), mode(DROP_IN)), (0o755, 0o644));

    let ready = room.tree("");
    assert_eq!(room.run(), ["nothing to change"]);
    assert_eq!(room.json()["changes"], json!([]));
    assert_eq!(room.tree(""), ready);
}

#[test]
fn whatever_is_refused_is_refused_before_anything_changes() {
    type Arrange = fn(&mut Room);
    let cases: [(&str, Arrange); 17] = [
        ("not_debian", |room| {
            room.put(OS_RELEASE, "ID=debian\nVERSION_ID=\"12\"\n");
        }),
        ("not_debian", |room| {
            room.put("etc/pve/storage.cfg", "");
        }),
        ("not_debian", |room| {
            let manager = "pve-manager pve-manager install installed 9.1.2\n";
            room.put("system/packages", manager);
        }),
        ("no_virtualization", |room| {
            room.facts.change(|facts| facts.kvm = false);
        }),
        ("policy", |room| room.put(agent::POLICY, "policy: [\n")),
        ("policy", |room| {
            fs::remove_file(room.path(agent::POLICY)).unwrap();
        }),
        ("section", |room| {
            let broken = SHIPPED.replace("storages: {}", "storages: { local: srv }");
            room.put(agent::POLICY, &broken);
        }),
        ("policy_layout", |room| {
            let flow = "policy: { products: { dns: { drop_in_prefix: keel-dns- } } }\n";
            room.put(agent::POLICY, flow);
        }),
        ("old_libvirt", |room| {
            let old = "libvirt-daemon libvirt install installed 11.3.0-3+deb13u3\n";
            room.put("system/packages", old);
        }),
        ("libvirt_silent", |room| {
            room.installed();
            room.hypervisor.disconnect();
        }),
        ("libvirt_silent", |room| {
            let driver = "libvirt-daemon-driver-qemu libvirt install installed 12.9.0-1~bpo13+1\n";
            room.put("system/packages", driver);
            room.hypervisor.disconnect();
        }),
        ("storage", |room| room.want_storage("fast", "srv/missing")),
        ("storage", |room| {
            room.volume("srv/fast");
            room.want_storage("fast", "srv/fast");
            room.volumes.are_of_the_system(true);
        }),
        ("described", |room| {
            let known = SHIPPED.replace("storages: {}", "storages: { local: \"{base}/srv/one\" }");
            room.put(agent::POLICY, &known);
            room.volume("srv/two");
            room.want_storage("local", "srv/two");
        }),
        ("described", |room| {
            let known = SHIPPED.replace("bridges: {}", "bridges: { br0: { vlans: [\"120\"] } }");
            room.put(agent::POLICY, &known);
            room.wanted.bridges.push(("br0".to_owned(), untagged()));
        }),
        ("bridge", |room| {
            room.wanted.bridges.push(("lan".to_owned(), untagged()));
        }),
        ("new_policy", |room| {
            let state = SHIPPED.replace("storages: {}", "state: \"{base}/srv\", storages: {}");
            room.put(agent::POLICY, &state);
            room.volume("srv/fast");
            room.want_storage("fast", "srv/fast");
        }),
    ];
    for (wanted, arrange) in cases {
        let mut room = Room::ready();
        arrange(&mut room);
        let before = room.tree("");
        let answer = room.json();
        assert_eq!(answer["refusal"]["key"], wanted, "{answer}");
        assert_eq!(answer["changes"], json!([]), "{wanted}");
        match room.perform(false) {
            Err(Fault::Refused { key, .. }) => assert_eq!(key, wanted),
            other => panic!("{wanted}: {other:?}"),
        }
        assert_eq!(room.tree(""), before, "{wanted}");
    }
}

#[test]
fn machines_and_networks_of_others_stay_as_they_are_and_run_on() {
    let room = Room::ready();
    room.installed();
    room.bridge("virbr0", "vnet0");
    let stranger = room.machine(DomainState::Running);
    let before = (room.tree("system"), room.tree("sys"));
    let said = room.run();
    assert!(has(&said, "1 in all, such as \"somebody\""), "{said:?}");
    assert!(has(&said, "virbr0 is a network of libvirt itself"));
    assert_eq!(room.log(), [RESTART]);
    assert_eq!((room.tree("system"), room.tree("sys")), before);
    assert_eq!(room.hypervisor.domain(stranger.id).unwrap(), stranger);
    assert_eq!(room.json()["bridges"][0]["name"], "br0");
    assert_eq!(room.run().last().unwrap(), "nothing to change");
    room.put(CLOSED, "");
    assert!(has(&room.run(), "still listens at it"));
    assert_eq!(room.log(), [RESTART]);
}

#[test]
fn beside_machines_of_others_the_missing_packages_are_installed_and_nothing_else_is_done() {
    let room = Room::ready();
    room.installed();
    let packages: String = room
        .read("system/packages")
        .lines()
        .filter(|line| !line.starts_with("libvirt-clients ") && !line.starts_with("ovmf "))
        .map(|line| format!("{line}\n"))
        .collect();
    room.put("system/packages", &packages);
    let stranger = room.machine(DomainState::Running);
    let units = || (room.tree("system/on"), room.tree("system/up"));
    let before = units();
    let said = room.run();
    assert!(has(&said, "==> install libvirt-clients ovmf"), "{said:?}");
    assert!(has(&said, "1 in all, such as \"somebody\""), "{said:?}");
    assert_eq!(room.log(), ["apt-get update", "apt-get install", RESTART]);
    assert_eq!(units(), before);
    assert_eq!(room.hypervisor.domain(stranger.id).unwrap(), stranger);
    assert_eq!(room.run().last().unwrap(), "nothing to change");
}

#[test]
fn libvirt_leaves_the_own_machines_to_the_panel_and_a_running_one_is_not_stopped() {
    let state = SHIPPED.replace("storages: {}", "state: \"{base}/agent/vm\", storages: {}");
    for (state_of_it, turned_off) in [
        (
            DomainState::Stopped,
            "systemctl disable --now libvirt-guests.service",
        ),
        (
            DomainState::Running,
            "systemctl disable libvirt-guests.service",
        ),
    ] {
        let room = Room::ready();
        room.put(agent::POLICY, &state);
        room.put(&format!("agent/vm/machines/{MACHINE}.json"), "{}");
        room.installed();
        let machine = room.machine(state_of_it);
        let said = room.run();
        let is_running = state_of_it.active();
        assert_eq!(
            has(&said, "stopping it would stop the machines"),
            is_running
        );
        let log = [
            turned_off,
            "systemctl disable --now libvirtd-tcp.socket",
            "systemctl try-restart libvirtd.service",
            HOLD,
            RESTART,
        ];
        assert_eq!(room.log(), log);
        let left = room.hypervisor.domain(machine.id).unwrap();
        assert_eq!((left.state, left.autostart), (state_of_it, false));
        assert_eq!(room.run().last().unwrap(), "nothing to change");
    }
}

#[test]
fn the_unit_that_asks_the_guests_is_put_right_beside_machines_of_others_too() {
    for (path, log) in [
        (UNIT.to_owned(), vec![RELOAD]),
        (DROP_IN.to_owned(), vec![RELOAD]),
        (format!("system/on/{ASKS_THE_GUESTS}"), vec![RELOAD, ENABLE]),
        (format!("system/up/{ASKS_THE_GUESTS}"), vec![RELOAD, ENABLE]),
    ] {
        let room = Room::ready();
        room.installed();
        room.machine(DomainState::Running);
        room.run();
        let volumes = room.read(DROP_IN);
        fs::remove_file(room.path("log")).unwrap();
        fs::remove_file(room.path(&path)).unwrap();
        room.run();
        assert_eq!(room.log(), log, "{path}");
        assert_eq!(room.read(DROP_IN), volumes);
        assert_eq!(room.read(UNIT), UNIT_TEXT);
        assert_eq!(room.run().last().unwrap(), "nothing to change");
    }
}

#[test]
fn a_directory_is_named_to_systemd_as_it_is_or_not_at_all() {
    let text = |path: &str| {
        let policy = NodePolicy::read(&json!({ STORAGES: { "local": path } })).unwrap();
        before_the_volumes(&policy)
    };
    assert_eq!(
        text("/srv/a 100%\"b\\c").unwrap(),
        "[Unit]\nWantsMountsFor=\"/srv/a 100%%\"'\"'\"b\\c\"\n"
    );
    text("/srv/a\nRequires=b").unwrap_err();
}

#[test]
fn a_new_storage_goes_beside_the_known_one_which_is_prepared_as_well() {
    let known = SHIPPED.replace("storages: {}", "storages: { local: \"{base}/srv/one\" }");
    let mut room = Room::ready();
    room.put(agent::POLICY, &known);
    let before = room.read(agent::POLICY);
    for (name, folder) in [("local", "srv/one"), ("fast", "srv/two")] {
        room.volume(folder);
        room.want_storage(name, folder);
    }
    room.run();
    let entries = [
        (STORAGES, storage_entry("fast", &room.path("srv/two"))),
        (BRIDGES, bridge_entry("br0", &untagged())),
    ];
    let after = section::with(&before, true, &entries).unwrap();
    assert_eq!(room.read(agent::POLICY), after);
    assert_eq!(room.read("srv/one/.keel-storage"), "local");
    assert_eq!(room.read("srv/two/.keel-storage"), "fast");
    room.volume("srv/three");
    room.want_storage("slow", "srv/three");
    room.run();
    assert_ne!(room.read(agent::POLICY), after);
    assert_eq!(room.read(KEPT), before);
}

#[test]
fn the_only_bridge_with_a_network_card_is_taken_and_one_of_docker_is_not() {
    let of_docker = ("br-0a1b2c3d4e5f", "eth0");
    for (bridges, taken) in [
        (vec![("br0", "eth0"), ("docker0", "veth1")], vec!["br0"]),
        (
            vec![("docker0", "veth1"), of_docker, ("lan", "veth2")],
            vec![],
        ),
        (vec![("br0", "eth0"), ("br1", "eth0")], vec![]),
    ] {
        let room = Room::new(SHIPPED);
        fs::create_dir_all(room.path("sys/class/net/eth0/device")).unwrap();
        for (name, port) in &bridges {
            room.bridge(name, port);
        }
        let found = room.json()["bridges"].clone();
        let found = found.as_array().unwrap().iter();
        let found: Vec<&str> = found.map(|one| one["name"].as_str().unwrap()).collect();
        assert_eq!(found, taken, "{bridges:?}");
        let said = room.perform(true).unwrap();
        assert_eq!(
            has(&said, "yours to say: br0, br1"),
            bridges.len() == 2 && taken.is_empty()
        );
    }
}

#[test]
fn a_server_without_a_volume_and_a_bridge_is_a_success_that_says_what_is_missing() {
    let room = Room::new(NODE);
    room.facts.change(|facts| facts.bridges.clear());
    fs::create_dir_all(room.path("sys/class/net/eth0/device")).unwrap();
    let lines = [
        "  iface br0 inet static",
        "    address 192.0.2.10/24",
        "    gateway 192.0.2.1",
        "    bridge_ports eth0",
    ];
    let said = room.perform(true).unwrap();
    for line in lines
        .into_iter()
        .chain([checks::NO_STORAGE, checks::NO_BRIDGE])
    {
        assert!(said.iter().any(|told| told == line), "{line}: {said:?}");
    }
    let said = room.run();
    let missing = [
        format!("missing: storages: {}", checks::NO_STORAGE),
        format!("missing: bridges: {}", checks::NO_BRIDGE),
        "the server is not ready for machines yet: storages, bridges".to_owned(),
    ];
    for line in lines.map(str::to_owned).into_iter().chain(missing) {
        assert!(said.contains(&line), "{line}: {said:?}");
    }
    let after = section::with(NODE, false, &[]).unwrap();
    assert_eq!(room.read(agent::POLICY), after);
    assert_eq!(room.run().last().unwrap(), "nothing to change");
}

#[test]
fn a_server_that_lacks_more_than_a_volume_and_a_bridge_is_a_failure_when_all_is_done() {
    let room = Room::ready();
    room.hypervisor.confine(None);
    match room.perform(false) {
        Err(Fault::Refused {
            key: "not_ready",
            detail,
        }) => assert!(detail.ends_with(": isolation"), "{detail}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(room.log().last().unwrap(), RESTART);
}

#[test]
fn over_a_bond_a_bridge_is_told_in_words_without_lines_that_would_break_it() {
    for file in ["etc/network/interfaces", "etc/netplan/50.yaml"] {
        let room = Room::new(SHIPPED);
        room.put(file, "");
        for folder in ["eth0/bonding", "eth0/lower_eno1", "eno1/device"] {
            fs::create_dir_all(room.path(&format!("sys/class/net/{folder}"))).unwrap();
        }
        let said = room.perform(true).unwrap();
        assert!(has(&said, "a network card, a bond or a VLAN"), "{said:?}");
        assert!(!has(&said, "eth0"), "{said:?}");
    }
}

#[test]
fn over_a_card_with_a_static_route_a_bridge_is_told_in_words_that_name_the_route() {
    for file in ["etc/network/interfaces", "etc/netplan/50.yaml"] {
        let room = Room::new(SHIPPED);
        room.put(file, "");
        room.put(
            "system/routes",
            r#", { "dst": "198.51.100.0/24", "gateway": "192.0.2.254", "dev": "eth0", "protocol": "static" }"#,
        );
        fs::create_dir_all(room.path("sys/class/net/eth0/device")).unwrap();
        let said = room.perform(true).unwrap();
        assert!(has(
            &said,
            "1 in all, such as 198.51.100.0/24 via 192.0.2.254"
        ));
        assert!(has(&said, "make a bridge over the interface"), "{said:?}");
        for line in ["bridge_ports", "bridges:", "netplan apply"] {
            assert!(!has(&said, line), "{said:?}");
        }
    }
}

#[test]
fn what_the_lines_of_ifupdown_would_lose_is_named_in_words_instead_of_them() {
    const SECOND: &str =
        r#"{ "family": "inet", "local": "192.0.2.11", "prefixlen": 24, "scope": "global" }"#;
    const LEASE: &str = r#"{ "family": "inet", "local": "192.0.2.12", "prefixlen": 24, "scope": "global", "dynamic": true }"#;
    const V6: &str =
        r#"{ "family": "inet6", "local": "2001:db8::10", "prefixlen": 64, "scope": "global" }"#;
    const SECOND_V6: &str =
        r#"{ "family": "inet6", "local": "2001:db8::11", "prefixlen": 64, "scope": "global" }"#;
    const VIA_V6: &str =
        r#"{ "dst": "default", "gateway": "fe80::1", "dev": "eth0", "protocol": "static" }"#;
    for (addresses, routes, lost) in [
        (vec![ADDRESS, V6], VIA_V6, None),
        (vec![ADDRESS, SECOND], "", Some("the address 192.0.2.11/24")),
        (
            vec![ADDRESS, V6, SECOND_V6],
            "",
            Some("the address 2001:db8::11/64"),
        ),
        (vec![LEASE, ADDRESS], "", Some("the address 192.0.2.10/24")),
        (vec![ADDRESS], VIA_V6, Some("the gateway fe80::1")),
    ] {
        let room = Room::new(SHIPPED);
        fs::create_dir_all(room.path("sys/class/net/eth0/device")).unwrap();
        room.put("proc/net/if_inet6", "");
        room.put("system/addresses", &addresses.join(", "));
        room.put("system/routes-v6", routes);
        let said = room.perform(true).unwrap();
        assert_eq!(has(&said, "bridge_ports"), lost.is_none(), "{said:?}");
        if let Some(lost) = lost {
            assert!(has(&said, &format!("such as {lost}, so")), "{said:?}");
        }
        room.put("etc/netplan/50.yaml", "");
        let said = room.perform(true).unwrap();
        assert!(has(&said, "run netplan apply"), "{said:?}");
    }
}

#[test]
fn cloud_init_is_kept_from_the_settings_it_would_write_again_over_the_bridge() {
    const TOLD: &str =
        "  echo 'network: { config: disabled }' >/etc/cloud/cloud.cfg.d/99-keel-network.cfg";
    for file in [
        "etc/netplan/50-cloud-init.yaml",
        "etc/network/interfaces.d/50-cloud-init",
    ] {
        let room = Room::new(SHIPPED);
        fs::create_dir_all(room.path("sys/class/net/eth0/device")).unwrap();
        room.put(file, "");
        let is_told = || {
            let said = room.perform(true).unwrap();
            assert!(has(&said, "eth0"), "{said:?}");
            said.iter().any(|line| line == TOLD)
        };
        assert!(!is_told(), "{file}");
        room.put("etc/cloud/cloud.cfg.d/05_logging.cfg", "");
        assert!(is_told(), "{file}");
        room.put("etc/cloud/cloud.cfg.d/99-keel-network.cfg", "");
        assert!(!is_told(), "{file}");
    }
}

#[test]
fn a_check_misses_the_bridge_of_the_policy_and_prints_the_lines_that_make_it() {
    let known = SHIPPED.replace("bridges: {}", "bridges: { br0: { untagged: true } }");
    let room = Room::new(&known);
    room.facts.change(|facts| facts.bridges.clear());
    fs::create_dir_all(room.path("sys/class/net/eth0/device")).unwrap();
    let said = room.perform(true).unwrap();
    assert!(has(&said, "the bridge br0: there is no such bridge"));
    assert!(has(&said, "    bridge_ports eth0"), "{said:?}");
}

#[test]
fn the_source_is_added_unless_the_server_has_it_and_goes_alone_when_asked_so() {
    const LIST: &str = "/etc/apt/sources.list";
    const DEB822: &str = "/etc/apt/sources.list.d/debian.sources";
    let stanza = |head: &str| {
        format!(
            "{head}Types: deb\nURIs: http://deb.example/debian\nSuites: trixie\n trixie-backports\nComponents: main\n"
        )
    };
    for (file, text, is_there) in [
        (LIST, "deb [arch=amd64] http://deb.example/debian trixie-backports main\n".to_owned(), true),
        (LIST, "deb-src http://deb.example/debian trixie-backports main\n#deb http://deb.example/debian trixie-backports main\n".to_owned(), false),
        (DEB822, stanza(""), true),
        (DEB822, stanza("Enabled: false\n"), false),
        (DEB822, stanza("").replace(" trixie-backports", " trixie-updates"), false),
    ] {
        let mut room = Room::ready();
        room.wanted.source = true;
        room.put(file, &text);
        room.run();
        assert_eq!(room.path(SOURCE).exists(), !is_there, "{text}");
        assert_eq!(room.read(PIN), PIN_TEXT);
        assert_eq!((room.log().len(), room.read(agent::POLICY)), (0, SHIPPED.to_owned()));
        assert_eq!(room.run(), ["nothing to change"]);
    }
}

#[test]
fn a_source_apt_does_not_work_with_is_taken_away_again() {
    for (is_alone, is_left) in [(false, false), (false, true), (true, false)] {
        let mut room = Room::ready();
        room.wanted.source = is_alone;
        let before = room.tree("etc");
        room.put("system/conflict", "");
        if is_left {
            room.put(SOURCE, SOURCE_TEXT);
        }
        match room.perform(false) {
            Err(Fault::Refused {
                key: "source",
                detail,
            }) => assert!(detail.contains("E: Conflicting values"), "{detail}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(room.tree("etc"), before);
        assert!(!room.path(INSTALLED).exists());
        fs::remove_file(room.path("system/conflict")).unwrap();
        room.run();
        assert_eq!(room.read(SOURCE), SOURCE_TEXT);
    }
}

#[test]
fn a_libvirt_too_old_for_machines_is_not_installed() {
    let room = Room::ready();
    room.put("system/candidate", "11.3.0-3+deb13u3");
    let refused = room.perform(false);
    let is_old = matches!(
        refused,
        Err(Fault::Refused {
            key: "old_libvirt",
            ..
        })
    );
    assert!(is_old, "{refused:?}");
    assert_eq!(room.log(), ["apt-get update"]);
    assert_eq!(room.read(agent::POLICY), SHIPPED);
}

#[test]
fn a_setup_cut_off_in_the_middle_is_finished_by_the_next_one() {
    for (unit, is_written, restarts) in [(DAEMON, false, 2), (AGENT.unit, true, 1)] {
        let room = Room::ready();
        room.put("system/broken", unit);
        let failed = room.perform(false);
        assert!(matches!(failed, Err(Fault::Failed { .. })), "{failed:?}");
        assert_eq!(room.read(agent::POLICY) != SHIPPED, is_written);
        room.put("system/broken", "");
        room.run();
        assert_ne!(room.read(agent::POLICY), SHIPPED);
        assert_eq!(room.log().last().unwrap(), RESTART);
        assert!(room.log().iter().any(|line| line == HOLD));
        assert_eq!(room.times("systemctl restart libvirtd.service"), restarts);
        assert_eq!(room.run(), ["nothing to change"]);
    }
}

#[test]
fn a_daemon_the_system_started_too_often_is_restarted_all_the_same() {
    let room = Room::ready();
    room.put("system/worn", DAEMON);
    room.run();
    let forgotten = "systemctl reset-failed libvirtd.service libvirtd.socket libvirtd-ro.socket libvirtd-admin.socket";
    assert_eq!(room.times(forgotten), 1);
    assert_eq!(room.times("systemctl restart libvirtd.service"), 2);
    assert_eq!(room.run(), ["nothing to change"]);
}

#[test]
fn a_socket_closed_before_the_cut_is_let_go_by_the_daemon_after_it() {
    let again = "systemctl try-restart libvirtd.service";
    let room = Room::ready();
    room.installed();
    room.put("system/broken", DAEMON);
    let failed = room.perform(false);
    assert!(matches!(failed, Err(Fault::Failed { .. })), "{failed:?}");
    let socket = format!("system/up/{}", FROM_THE_NETWORK[0]);
    assert!(!room.path(&socket).exists());
    let changes = room.json()["changes"].clone();
    assert!(changes.as_array().unwrap().contains(&json!(RESTARTED)));
    room.put("system/broken", "");
    room.run();
    assert_eq!(room.times(again), 2);
    assert_eq!(room.run(), ["nothing to change"]);
}

#[test]
fn it_does_not_run_beside_another_setup_and_a_check_waits_for_nobody() {
    let room = Room::ready();
    let _alone = locked(&room.path(LOCKS)).unwrap();
    assert!(matches!(room.perform(false), Err(Fault::Busy)));
    let mut say = |_: &str| {};
    let of_another_product = Setup::new(&room.base, Asked::default(), &mut say).run(|_| Ok(()));
    assert!(matches!(of_another_product, Err(Fault::Busy)));
    assert!(room.log().is_empty());
    room.perform(true).unwrap();
}
