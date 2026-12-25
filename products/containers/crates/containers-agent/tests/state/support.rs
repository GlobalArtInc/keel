use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use keel_containers_agent::{Bound, ContainerRecord, EngineName, Error, Guard, Made, Store, Want};
use keel_containers_rules::names::{AdoptedName, ContainerId, Digest, FileName, Name};
use keel_containers_rules::spec::Spec;
use nix::unistd::geteuid;
use serde_json::{Value, json};

pub const SECRET: &str = "hunter2-correct-horse";

pub struct Room {
    temporary: tempfile::TempDir,
}

impl Room {
    pub fn new() -> Self {
        Self {
            temporary: tempfile::tempdir().unwrap(),
        }
    }

    pub fn top(&self) -> PathBuf {
        self.temporary.path().canonicalize().unwrap()
    }

    pub fn root(&self) -> PathBuf {
        self.top().join("keel-containers")
    }

    pub fn at(&self, path: &str) -> PathBuf {
        self.root().join(path)
    }

    pub fn try_open(&self) -> Result<Store, Error> {
        Store::open(&self.root(), owner())
    }

    pub fn open(&self) -> Store {
        self.try_open().unwrap()
    }
}

pub fn owner() -> u32 {
    geteuid().as_raw()
}

pub fn soon() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

pub fn guard(store: &Store) -> Guard<'_> {
    store.lock(soon()).unwrap()
}

pub fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}

pub fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

pub fn file_name(text: &str) -> FileName {
    FileName::new(text).unwrap()
}

pub fn stack(text: &str) -> AdoptedName {
    AdoptedName::new(text).unwrap()
}

pub fn spec() -> Spec {
    serde_json::from_value(json!({
        "name": "magazine",
        "image": { "reference": "docker.io/library/ghost:6" },
        "restart": "always",
        "variables": [
            { "name": "NODE_ENV", "value": "production" },
            { "name": "PASSWORD", "value": SECRET, "secret": true },
        ],
    }))
    .unwrap()
}

pub fn container() -> ContainerRecord {
    ContainerRecord {
        want: Want::Running,
        stack: None,
        service: None,
        first_id: None,
        current: made(),
        previous: None,
        pending: None,
    }
}

pub fn made() -> Made {
    Made {
        engine_name: EngineName::new("magazine-01jfz3qk5v8n2m4r6t7w9xyzab").unwrap(),
        image: Digest::of(b"image"),
        spec: spec().without_secrets(),
        files: Vec::new(),
        published: Vec::new(),
        bound: None,
    }
}

pub fn id(digit: char) -> ContainerId {
    ContainerId::new(digit.to_string().repeat(64)).unwrap()
}

pub fn bound(digit: char) -> Option<Bound> {
    let id = id(digit);
    let record: Value = json!({
        "id": id, "version": "5.4.2", "files": [], "described": {}, "networks": [], "expected": {}
    });
    Some(Bound {
        record: serde_json::from_value(record).unwrap(),
        id,
    })
}
