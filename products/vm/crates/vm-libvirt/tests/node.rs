use std::env::consts::ARCH;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use keel_vm_libvirt::{
    Connection, DestroyFlags, DomainState, ErrorCode, LIBVIRTD_SOCKET, Options, RebootFlags,
    ShutdownFlags, StartFlags, UndefineFlags, Uuid, Version, XmlFlags,
};

const CYCLES: usize = 20;
const MIB: u64 = 1024 * 1024;
const GROWS_ONLY: Version = Version {
    major: 12,
    minor: 3,
    release: 0,
};

struct Machine {
    uuid: Uuid,
    name: String,
    disk: PathBuf,
}

fn board() -> &'static str {
    match ARCH {
        "aarch64" => "virt",
        "x86_64" => "q35",
        other => panic!("no machine is known for {other}"),
    }
}

impl Machine {
    fn new() -> Self {
        let mut bytes = [0; 16];
        File::open("/dev/urandom")
            .unwrap()
            .read_exact(&mut bytes)
            .unwrap();
        let uuid = Uuid::from_bytes(bytes);
        let name = format!("keel-vm-libvirt-{uuid}");
        let disk = PathBuf::from(format!("/var/lib/libvirt/images/{name}.raw"));
        File::create_new(&disk).unwrap().set_len(64 * MIB).unwrap();
        Self { uuid, name, disk }
    }

    fn xml(&self) -> String {
        let board = board();
        let (name, uuid, disk) = (&self.name, self.uuid, self.disk.display());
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
             <devices>\
             <disk type='file' device='disk'>\
             <driver name='qemu' type='raw' cache='none'/>\
             <source file='{disk}'/>\
             <target dev='vda' bus='virtio'/>\
             </disk>\
             <channel type='unix'>\
             <target type='virtio' name='org.qemu.guest_agent.0'/>\
             </channel>\
             </devices>\
             </domain>"
        )
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        if let Ok(connection) = Connection::open(Path::new(LIBVIRTD_SOCKET), &Options::default())
            && let Ok(domain) = connection.domain(self.uuid)
        {
            let stopped = connection.destroy(&domain, DestroyFlags::NONE);
            let removed = connection.undefine(&domain, UndefineFlags::NVRAM);
            eprintln!("{} was left behind: {stopped:?}, {removed:?}", self.name);
        }
        for path in [
            self.disk.clone(),
            format!("/etc/apparmor.d/libvirt/libvirt-{}", self.uuid).into(),
            format!("/var/log/libvirt/qemu/{}.log", self.name).into(),
        ] {
            if let Err(error) = fs::remove_file(&path) {
                eprintln!("{}: {error}", path.display());
            }
        }
    }
}

fn open() -> Connection {
    let options = Options {
        open_limit: Duration::from_secs(2),
        ..Options::default()
    };
    Connection::open(Path::new(LIBVIRTD_SOCKET), &options).unwrap()
}

fn live(connection: &Connection) {
    let machine = Machine::new();
    let version = connection.library_version().unwrap();
    let misspelt = machine.xml().replace("<devices>", "<device/><devices>");
    let refused = connection.define(&misspelt).unwrap_err();
    assert_eq!(refused.code(), Some(ErrorCode::XML_INVALID_SCHEMA));
    let defined = connection.define(&machine.xml()).unwrap();
    assert_eq!((defined.uuid, &defined.name), (machine.uuid, &machine.name));
    let state = |domain| connection.status(domain).unwrap().state;
    assert_eq!(state(&defined), DomainState::OFF);
    assert!(connection.domains().unwrap().contains(&defined));
    for enabled in [true, false] {
        connection.set_autostart(&defined, enabled).unwrap();
        assert_eq!(connection.autostart(&defined).unwrap(), enabled);
    }
    let stopped = connection.disk_errors(&defined).unwrap_err();
    assert_eq!(stopped.code(), Some(ErrorCode::OPERATION_INVALID));

    let domain = connection.start(&defined, StartFlags::PAUSED).unwrap();
    assert_eq!(state(&domain), DomainState::PAUSED);
    connection.resume(&domain).unwrap();
    assert_eq!(state(&domain), DomainState::RUNNING);
    assert_eq!(connection.disk_errors(&domain).unwrap(), []);
    for flags in [XmlFlags::NONE, XmlFlags::INACTIVE] {
        let xml = connection.xml(&domain, flags).unwrap();
        assert!(xml.contains(&machine.uuid.to_string()));
    }

    let resized = |mib| connection.grow_disk(&domain, "vda", mib * MIB);
    let size = || fs::metadata(&machine.disk).unwrap().len() / MIB;
    if version >= GROWS_ONLY {
        resized(96).unwrap();
        let shrunk = resized(32).unwrap_err();
        assert_eq!(shrunk.code(), Some(ErrorCode::OPERATION_FAILED));
        assert_eq!(size(), 96);
    } else {
        let unsupported = resized(96).unwrap_err();
        assert_eq!(unsupported.code(), Some(ErrorCode::INVALID_ARG));
        assert_eq!(size(), 64);
    }

    let limit = Duration::from_secs(2);
    let silent = connection
        .within(limit)
        .agent_command(&domain, r#"{"execute":"guest-ping"}"#, limit)
        .unwrap_err();
    assert_eq!(silent.code(), Some(ErrorCode::AGENT_UNRESPONSIVE));

    connection.reset(&domain).unwrap();
    connection
        .reboot(&domain, RebootFlags::ACPI_POWER_BUTTON)
        .unwrap();
    connection
        .shutdown(&domain, ShutdownFlags::ACPI_POWER_BUTTON)
        .unwrap();
    connection.destroy(&domain, DestroyFlags::NONE).unwrap();
    assert_eq!(state(&domain), DomainState::OFF);
    connection.undefine(&domain, UndefineFlags::NVRAM).unwrap();
    let missing = connection.domain(machine.uuid).unwrap_err();
    assert_eq!(missing.code(), Some(ErrorCode::NO_DOMAIN));
}

#[test]
#[ignore = "needs root, libvirt and KVM: a node for tests"]
fn a_machine_lives_through_every_call_twenty_times() {
    for cycle in 1..=CYCLES {
        let connection = open();
        live(&connection);
        connection.close().unwrap();
        println!("cycle {cycle} of {CYCLES} passed");
    }
}

#[test]
#[ignore = "needs root, libvirt and KVM: a node for tests"]
fn the_capabilities_name_the_exact_type_of_the_machine() {
    let connection = open();
    let xml = connection
        .domain_capabilities(ARCH, board(), "kvm")
        .unwrap();
    let (_, rest) = xml.split_once("<machine>").unwrap();
    let (machine, _) = rest.split_once("</machine>").unwrap();
    println!("{} is {machine}", board());
    let (_, version) = machine.rsplit_once('-').unwrap();
    assert!(machine.contains(board()));
    assert!(version.starts_with(|digit: char| digit.is_ascii_digit()));
    connection.close().unwrap();
}

#[test]
#[ignore = "needs root and libvirt: a node for tests"]
fn many_threads_share_a_connection_to_a_real_daemon() {
    let connection = open();
    println!(
        "libvirt {}, QEMU {}",
        connection.library_version().unwrap(),
        connection.hypervisor_version().unwrap()
    );
    thread::scope(|scope| {
        for _ in 0..16 {
            scope.spawn(|| {
                for _ in 0..200 {
                    connection.library_version().unwrap();
                }
            });
        }
    });
    assert_eq!(connection.closed(), None);
    connection.close().unwrap();
}
