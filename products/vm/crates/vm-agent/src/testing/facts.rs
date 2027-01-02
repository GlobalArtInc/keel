use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::held;
use crate::facts::{BridgeFacts, Facts, Insiders, MemoryFacts, StorageFacts};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeFacts {
    pub boot_id: Option<String>,
    pub stopping: bool,
    pub kernel: Option<String>,
    pub arch: String,
    pub threads: u32,
    pub memory: MemoryFacts,
    pub kvm: bool,
    pub apparmor: bool,
    pub bridges: BTreeMap<String, BridgeFacts>,
    pub storage: StorageFacts,
    pub neighbours: BTreeMap<String, Vec<IpAddr>>,
    pub insiders: Option<Insiders>,
}

#[derive(Clone, Default)]
pub struct FakeFacts(Arc<Mutex<NodeFacts>>);

impl Default for NodeFacts {
    fn default() -> Self {
        let bridge = BridgeFacts {
            present: true,
            vlan_filtering: true,
            default_vlan: Some(1),
        };
        Self {
            boot_id: Some("2f1f9b1e-6c3a-4d57-9a55-0d5c1f0a7e01".to_owned()),
            stopping: false,
            kernel: Some("6.12.0".to_owned()),
            arch: "x86_64".to_owned(),
            threads: 16,
            memory: MemoryFacts {
                total_mib: 65_536,
                free_mib: 60_000,
            },
            kvm: true,
            apparmor: true,
            bridges: BTreeMap::from([("br0".to_owned(), bridge)]),
            storage: StorageFacts {
                present: true,
                private: true,
                clones: Some(true),
                total_mib: 1_048_576,
                free_mib: 1_000_000,
            },
            neighbours: BTreeMap::new(),
            insiders: Some(Insiders::default()),
        }
    }
}

impl FakeFacts {
    pub fn change(&self, change: impl FnOnce(&mut NodeFacts)) {
        change(&mut held(&self.0));
    }
}

impl Facts for FakeFacts {
    fn boot_id(&self) -> Option<String> {
        held(&self.0).boot_id.clone()
    }

    fn stopping(&self, _: Duration) -> bool {
        held(&self.0).stopping
    }

    fn kernel(&self) -> Option<String> {
        held(&self.0).kernel.clone()
    }

    fn arch(&self) -> String {
        held(&self.0).arch.clone()
    }

    fn threads(&self) -> u32 {
        held(&self.0).threads
    }

    fn memory(&self) -> MemoryFacts {
        held(&self.0).memory
    }

    fn kvm(&self) -> bool {
        held(&self.0).kvm
    }

    fn apparmor(&self) -> bool {
        held(&self.0).apparmor
    }

    fn bridge(&self, name: &str) -> BridgeFacts {
        held(&self.0).bridges.get(name).copied().unwrap_or_default()
    }

    fn storage(&self, _: &Path) -> StorageFacts {
        held(&self.0).storage
    }

    fn neighbours(&self) -> BTreeMap<String, Vec<IpAddr>> {
        held(&self.0).neighbours.clone()
    }

    fn insiders(&self) -> Option<Insiders> {
        held(&self.0).insiders.clone()
    }
}
