use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use keel::prelude::AgentOpError;
use rustix::fs::{Mode, OFlags};

use crate::errors::IO;
use crate::programs;
use crate::seen::mac;

const FILE_LIMIT: u64 = 1024 * 1024;
const MIB: u64 = 1024 * 1024;
const KIB_IN_MIB: u64 = 1024;
const ROOT: u32 = 0;
const WRITABLE_BY_OTHERS: u32 = 0o022;
const NO_MAC: &str = "00:00:00:00:00:00";
const COMPLETE: u32 = 0x2;

const BOOT_ID: &str = "proc/sys/kernel/random/boot_id";
const KERNEL: &str = "proc/sys/kernel/osrelease";
const CPUS: &str = "sys/devices/system/cpu/online";
const MEMORY: &str = "proc/meminfo";
const NEIGHBOURS: &str = "proc/net/arp";
const KVM: &str = "dev/kvm";
const APPARMOR: &str = "sys/module/apparmor/parameters/enabled";
const INTERFACES: &str = "sys/class/net";
const GROUPS: &str = "etc/group";
const ACCOUNTS: &str = "etc/passwd";
const OF_LIBVIRT: &str = "libvirt";
const OF_ROOT: &str = "0";
const SYSTEMD: &str = "systemctl";
const STATE_OF_THE_SYSTEM: &str = "is-system-running";

pub trait Facts: Send + Sync {
    fn boot_id(&self) -> Option<String>;

    fn stopping(&self, limit: Duration) -> bool;

    fn kernel(&self) -> Option<String>;

    fn arch(&self) -> String;

    fn threads(&self) -> u32;

    fn memory(&self) -> MemoryFacts;

    fn kvm(&self) -> bool;

    fn apparmor(&self) -> bool;

    fn bridge(&self, name: &str) -> BridgeFacts;

    fn storage(&self, path: &Path) -> StorageFacts;

    fn neighbours(&self) -> BTreeMap<String, Vec<IpAddr>>;

    fn insiders(&self) -> Option<Insiders>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Insiders {
    pub members: BTreeSet<String>,
    pub at_home: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryFacts {
    pub total_mib: u64,
    pub free_mib: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BridgeFacts {
    pub present: bool,
    pub vlan_filtering: bool,
    pub default_vlan: Option<u16>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageFacts {
    pub present: bool,
    pub private: bool,
    pub clones: Option<bool>,
    pub total_mib: u64,
    pub free_mib: u64,
}

pub struct LinuxFacts {
    root: PathBuf,
}

impl LinuxFacts {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn read(&self, name: &str) -> Option<String> {
        let mut bytes = Vec::new();
        File::open(self.root.join(name))
            .ok()?
            .take(FILE_LIMIT)
            .read_to_end(&mut bytes)
            .ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn line(&self, name: &str) -> Option<String> {
        let text = self.read(name)?;
        let line = text.lines().next()?.trim();
        (!line.is_empty()).then(|| line.to_owned())
    }
}

impl Facts for LinuxFacts {
    fn boot_id(&self) -> Option<String> {
        self.line(BOOT_ID)
    }

    fn stopping(&self, limit: Duration) -> bool {
        let told = programs::run(SYSTEMD, &[STATE_OF_THE_SYSTEM], "", limit);
        let stopping = told.and_then(|ended| {
            let state = String::from_utf8_lossy(&ended.stdout);
            stopping(&state).ok_or_else(|| AgentOpError::new(IO, ended.complaint()))
        });
        stopping.unwrap_or_else(|error| {
            tracing::warn!(%error, "whether the node is going down is not known, and it is taken for one that stays up");
            false
        })
    }

    fn kernel(&self) -> Option<String> {
        self.line(KERNEL)
    }

    fn arch(&self) -> String {
        std::env::consts::ARCH.to_owned()
    }

    fn threads(&self) -> u32 {
        self.line(CPUS)
            .and_then(|list| counted(&list))
            .unwrap_or_default()
    }

    fn memory(&self) -> MemoryFacts {
        let text = self.read(MEMORY).unwrap_or_default();
        let amount = |wanted: &str| {
            fields(&text)
                .find(|(name, _)| *name == wanted)
                .and_then(|(_, value)| value.strip_suffix("kB")?.trim().parse::<u64>().ok())
                .map_or(0, |kib| kib / KIB_IN_MIB)
        };
        MemoryFacts {
            total_mib: amount("MemTotal"),
            free_mib: amount("MemAvailable"),
        }
    }

    fn kvm(&self) -> bool {
        self.root.join(KVM).exists()
    }

    fn apparmor(&self) -> bool {
        self.line(APPARMOR)
            .is_some_and(|text| text.starts_with('Y'))
    }

    fn bridge(&self, name: &str) -> BridgeFacts {
        let bridge = format!("{INTERFACES}/{name}/bridge");
        BridgeFacts {
            present: self.root.join(&bridge).is_dir(),
            vlan_filtering: self
                .line(&format!("{bridge}/vlan_filtering"))
                .is_some_and(|value| value == "1"),
            default_vlan: self
                .line(&format!("{bridge}/default_pvid"))
                .and_then(|value| value.parse().ok()),
        }
    }

    fn storage(&self, path: &Path) -> StorageFacts {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let Ok(directory) = rustix::fs::open(path, flags, Mode::empty()) else {
            return StorageFacts::default();
        };
        let (total_mib, free_mib) = rustix::fs::fstatvfs(&directory).map_or((0, 0), |room| {
            let mib = |blocks: u64| blocks.saturating_mul(room.f_frsize) / MIB;
            (mib(room.f_blocks), mib(room.f_bavail))
        });
        StorageFacts {
            present: true,
            private: private(path.ancestors(), ROOT),
            clones: clones(&directory),
            total_mib,
            free_mib,
        }
    }

    fn neighbours(&self) -> BTreeMap<String, Vec<IpAddr>> {
        let text = self.read(NEIGHBOURS).unwrap_or_default();
        let mut found: BTreeMap<String, Vec<IpAddr>> = BTreeMap::new();
        for line in text.lines() {
            let mut columns = line.split_ascii_whitespace();
            let address = columns
                .next()
                .and_then(|text| text.parse::<Ipv4Addr>().ok());
            let complete = columns.nth(1).is_some_and(complete);
            let owner = columns.next().and_then(mac).filter(|mac| mac != NO_MAC);
            if let (Some(address), true, Some(owner)) = (address, complete, owner) {
                let addresses = found.entry(owner).or_default();
                let address = IpAddr::V4(address);
                if !addresses.contains(&address) {
                    addresses.push(address);
                }
            }
        }
        found
    }

    fn insiders(&self) -> Option<Insiders> {
        let whole = |name| {
            let text = self.read(name)?;
            u64::try_from(text.len())
                .is_ok_and(|length| length < FILE_LIMIT)
                .then_some(text)
        };
        insiders(&whole(GROUPS)?, &whole(ACCOUNTS)?)
    }
}

fn stopping(state: &str) -> Option<bool> {
    match state.trim() {
        "stopping" => Some(true),
        "initializing" | "starting" | "running" | "degraded" | "maintenance" => Some(false),
        _ => None,
    }
}

fn insiders(groups: &str, accounts: &str) -> Option<Insiders> {
    let accounts: Vec<(&str, &str, &str)> = accounts
        .lines()
        .filter_map(|line| match line.split(':').collect::<Vec<_>>()[..] {
            [name, _, uid, gid, ..] => Some((name, uid, gid)),
            _ => None,
        })
        .collect();
    let is_named = |name: &str| {
        let is_root = |(known, uid, _): &(&str, &str, &str)| *known == name && *uid == OF_ROOT;
        !name.is_empty() && !accounts.iter().any(is_root)
    };
    let mut found = Insiders::default();
    for line in groups.lines() {
        let (number, members) = match line.split(':').collect::<Vec<_>>()[..] {
            [OF_LIBVIRT, _, number, members] => (number, members),
            [OF_LIBVIRT, ..] => return None,
            _ => continue,
        };
        let members = members.split(',').map(str::trim);
        let at_home = accounts.iter().filter(|(_, _, gid)| *gid == number);
        let at_home = at_home.map(|(name, _, _)| *name);
        found
            .members
            .extend(members.filter(|name| is_named(name)).map(str::to_owned));
        found
            .at_home
            .extend(at_home.filter(|name| is_named(name)).map(str::to_owned));
    }
    Some(found)
}

fn private<'a>(mut levels: impl Iterator<Item = &'a Path>, owner: u32) -> bool {
    levels.all(|level| {
        fs::symlink_metadata(level).is_ok_and(|found| {
            found.is_dir() && found.uid() == owner && found.mode() & WRITABLE_BY_OTHERS == 0
        })
    })
}

fn counted(list: &str) -> Option<u32> {
    list.split(',').try_fold(0_u32, |total, part| {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let (first, last): (u32, u32) = (first.parse().ok()?, last.parse().ok()?);
        total.checked_add(last.checked_sub(first)?.checked_add(1)?)
    })
}

fn complete(flags: &str) -> bool {
    flags
        .strip_prefix("0x")
        .and_then(|digits| u32::from_str_radix(digits, 16).ok())
        .is_some_and(|flags| flags & COMPLETE != 0)
}

fn fields(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim(), value.trim()))
}

#[cfg(target_os = "linux")]
fn clones(directory: &OwnedFd) -> Option<bool> {
    use std::os::unix::fs::FileExt;

    use rustix::io::Errno;

    let nameless = || {
        let flags = OFlags::RDWR | OFlags::TMPFILE | OFlags::EXCL | OFlags::CLOEXEC;
        rustix::fs::openat(directory, ".", flags, Mode::RUSR | Mode::WUSR).map(File::from)
    };
    let source = nameless().ok()?;
    source.write_all_at(&[1; 4096], 0).ok()?;
    let copy = nameless().ok()?;
    match rustix::fs::ioctl_ficlone(&copy, &source) {
        Ok(()) => Some(true),
        Err(Errno::OPNOTSUPP | Errno::INVAL | Errno::NOTTY | Errno::NOSYS) => Some(false),
        Err(_) => None,
    }
}

#[cfg(not(target_os = "linux"))]
fn clones(_: &OwnedFd) -> Option<bool> {
    None
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    #[test]
    fn a_storage_is_a_directory_of_its_own_and_is_left_as_it_was_found() {
        let dir = tempfile::tempdir().unwrap();
        let place = dir.path().join("local");
        fs::create_dir(&place).unwrap();
        let facts = LinuxFacts::new("/");
        let found = facts.storage(&place);
        assert!(found.present);
        assert!(found.total_mib >= found.free_mib && found.total_mib > 0);
        assert_eq!(found.clones.is_some(), cfg!(target_os = "linux"));
        assert_eq!(fs::read_dir(&place).unwrap().count(), 0);
        let link = dir.path().join("link");
        symlink(&place, &link).unwrap();
        fs::write(dir.path().join("file"), "").unwrap();
        for absent in ["link", "file", "missing"] {
            let found = facts.storage(&dir.path().join(absent));
            assert_eq!(found, StorageFacts::default(), "{absent}");
        }
    }

    #[test]
    fn a_storage_is_private_when_nobody_but_its_owner_writes_it_or_a_directory_above_it() {
        let dir = tempfile::tempdir().unwrap();
        let above = dir.path().join("above");
        let place = above.join("local");
        fs::create_dir_all(&place).unwrap();
        symlink(&above, dir.path().join("link")).unwrap();
        let owner = fs::metadata(&place).unwrap().uid();
        let mode = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        let closed = |path: &Path, owner| private(path.ancestors().take(2), owner);
        mode(&above, 0o755);
        mode(&place, 0o711);
        assert!(closed(&place, owner));
        assert!(!closed(&place, owner + 1));
        assert!(!closed(&dir.path().join("link/local"), owner));
        for (path, open) in [(&place, 0o720), (&place, 0o702), (&above, 0o1777)] {
            mode(path, open);
            assert!(!closed(&place, owner), "{open:o}");
            mode(path, 0o755);
        }
        assert!(LinuxFacts::new("/").storage(Path::new("/usr")).private);
    }

    #[test]
    fn whoever_the_group_of_libvirt_lets_in_is_named_but_root() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("etc")).unwrap();
        let facts = LinuxFacts::new(root.path());
        let put = |name: &str, text: &str| fs::write(root.path().join(name), text).unwrap();
        assert_eq!(facts.insiders(), None);
        put(
            ACCOUNTS,
            "root:x:0:0::/root:/bin/sh\nann:x:1000:1000::/:/bin/sh\nbob:x:1001:104::/:/bin/sh\nhalf\n",
        );
        for (groups, members, at_home) in [
            (
                "libvirt:x:104:root,ann,far\nkvm:x:105:eve\n",
                vec!["ann", "far"],
                vec!["bob"],
            ),
            ("libvirt:x:0:bob\n", vec!["bob"], vec![]),
            ("libvirt:x:106:\nlibvirt-qemu:x:104:\n", vec![], vec![]),
            ("kvm:x:104:ann\n", vec![], vec![]),
        ] {
            put(GROUPS, groups);
            let named = |names: Vec<&str>| names.into_iter().map(str::to_owned).collect();
            let expected = Insiders {
                members: named(members),
                at_home: named(at_home),
            };
            assert_eq!(facts.insiders(), Some(expected), "{groups:?}");
        }
        let long = "x".repeat(usize::try_from(FILE_LIMIT).unwrap());
        for unknown in ["libvirt:x:104\n", &long] {
            put(GROUPS, unknown);
            assert_eq!(facts.insiders(), None);
        }
    }

    #[test]
    fn a_node_goes_down_when_systemd_says_so_and_a_word_it_does_not_have_says_nothing() {
        for (state, expected) in [
            ("stopping\n", Some(true)),
            ("running\n", Some(false)),
            ("degraded\n", Some(false)),
            ("starting\n", Some(false)),
            ("unknown\n", None),
            ("offline\n", None),
            ("", None),
        ] {
            assert_eq!(stopping(state), expected, "{state:?}");
        }
        assert!(!LinuxFacts::new("/").stopping(Duration::ZERO));
    }

    #[test]
    fn the_vlan_the_ports_of_a_bridge_begin_in_is_the_one_the_kernel_names() {
        let root = tempfile::tempdir().unwrap();
        let bridge = root.path().join(INTERFACES).join("br0/bridge");
        fs::create_dir_all(&bridge).unwrap();
        let facts = LinuxFacts::new(root.path());
        assert_eq!(facts.bridge("br0").default_vlan, None);
        for (text, vlan) in [("10\n", Some(10)), ("0\n", Some(0)), ("many\n", None)] {
            fs::write(bridge.join("default_pvid"), text).unwrap();
            assert_eq!(facts.bridge("br0").default_vlan, vlan, "{text}");
        }
    }

    #[test]
    fn the_threads_are_those_the_list_of_the_kernel_names() {
        for (list, threads) in [
            ("0", Some(1)),
            ("0-3,8-11", Some(8)),
            ("0,2-3", Some(3)),
            ("", None),
            ("3-0", None),
            ("0-4294967295", None),
            ("0-3,x", None),
        ] {
            assert_eq!(counted(list), threads, "{list}");
        }
    }
}
