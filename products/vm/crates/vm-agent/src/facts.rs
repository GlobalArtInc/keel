use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags};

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

pub trait Facts: Send + Sync {
    fn boot_id(&self) -> Option<String>;

    fn kernel(&self) -> Option<String>;

    fn arch(&self) -> String;

    fn threads(&self) -> u32;

    fn memory(&self) -> MemoryFacts;

    fn kvm(&self) -> bool;

    fn apparmor(&self) -> bool;

    fn bridge(&self, name: &str) -> BridgeFacts;

    fn storage(&self, path: &Path) -> StorageFacts;

    fn neighbours(&self) -> BTreeMap<String, Vec<IpAddr>>;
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
