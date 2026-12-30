#[cfg(feature = "testing")]
use std::collections::BTreeMap;
#[cfg(feature = "testing")]
use std::fs::{self, Permissions};
#[cfg(feature = "testing")]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use keel::prelude::*;

use crate::errors::POLICY;
#[cfg(feature = "testing")]
use crate::policy::NodePolicy;
#[cfg(feature = "testing")]
use crate::testing::{FakeVolumes, new_directory};
#[cfg(feature = "testing")]
use crate::volumes::Storage;

pub(crate) struct Scope(pub(crate) Value);

impl AgentScope for Scope {
    fn product(&self) -> &str {
        "vm"
    }

    fn policy(&self) -> &Value {
        &self.0
    }

    fn resolve(&self, _: &str, _: &str) -> Result<PathBuf, AgentOpError> {
        Err(AgentOpError::new(POLICY, "the policy names no file root"))
    }

    fn caller_uid(&self) -> u32 {
        0
    }
}

#[cfg(feature = "testing")]
pub(crate) struct Site {
    root: PathBuf,
    _dir: tempfile::TempDir,
}

#[cfg(feature = "testing")]
impl Site {
    pub(crate) fn new() -> Self {
        let dir = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let site = Self {
            root: dir.path().canonicalize().unwrap(),
            _dir: dir,
        };
        new_directory(&site.path("local"));
        Storage::prepare(&FakeVolumes::default(), &site.policy(), "local").unwrap();
        site
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    pub(crate) fn scope(&self) -> Scope {
        self.scope_with(json!({}))
    }

    pub(crate) fn scope_with(&self, limits: Value) -> Scope {
        let mut scope = self.scope_of(&["local"]);
        scope.0["limits"] = limits;
        scope
    }

    pub(crate) fn scope_of(&self, storages: &[&str]) -> Scope {
        let storages = storages.iter().map(|name| (*name, self.path(name)));
        Scope(json!({
            "state": self.path("agent/vm"),
            "storages": storages.collect::<BTreeMap<_, _>>(),
            "bridges": { "br0": { "untagged": true, "vlans": ["120"] } },
        }))
    }

    pub(crate) fn policy(&self) -> NodePolicy {
        NodePolicy::of(&self.scope()).unwrap()
    }

    pub(crate) fn files(&self, folder: &str) -> BTreeMap<String, Vec<u8>> {
        let Ok(entries) = fs::read_dir(self.path("agent/vm").join(folder)) else {
            return BTreeMap::new();
        };
        entries
            .map(|entry| entry.unwrap())
            .map(|entry| {
                let name = entry.file_name().into_string().unwrap();
                (name, fs::read(entry.path()).unwrap())
            })
            .collect()
    }
}

#[cfg(feature = "testing")]
pub(crate) fn spec() -> Value {
    json!({
        "name": "web",
        "vcpus": 2,
        "memoryMib": 2048,
        "cpuLevel": "x86-64-v3",
        "firmware": "uefi",
        "disks": [
            { "id": "01ARZ3NDEKTSV4RRFFQ69G5FD1", "storage": "local", "sizeMib": 20480 },
        ],
        "interfaces": [{
            "mac": "52:54:00:aa:00:01",
            "bridge": "br0",
            "vlan": 120,
            "addresses": ["192.0.2.10", "2001:db8::10"],
        }],
    })
}
