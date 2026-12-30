use std::net::IpAddr;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::TaskStop;
use keel_vm_agent::ops::seed::Hidden;
pub use keel_vm_agent::spec::Firmware;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub enum Arch {
    #[serde(rename = "x86_64")]
    X86_64,
    #[serde(rename = "aarch64")]
    Aarch64,
}

impl Arch {
    pub const fn as_str(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64",
            Arch::Aarch64 => "aarch64",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Arch::X86_64, Arch::Aarch64]
            .into_iter()
            .find(|arch| arch.as_str() == name)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub enum Family {
    Debian,
    Ubuntu,
    Almalinux,
    Rocky,
    Fedora,
    Alpine,
    Arch,
    Opensuse,
    Freebsd,
    Windows,
    #[default]
    Other,
}

impl Family {
    const ALL: [Family; 11] = [
        Family::Debian,
        Family::Ubuntu,
        Family::Almalinux,
        Family::Rocky,
        Family::Fedora,
        Family::Alpine,
        Family::Arch,
        Family::Opensuse,
        Family::Freebsd,
        Family::Windows,
        Family::Other,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Family::Debian => "debian",
            Family::Ubuntu => "ubuntu",
            Family::Almalinux => "almalinux",
            Family::Rocky => "rocky",
            Family::Fedora => "fedora",
            Family::Alpine => "alpine",
            Family::Arch => "arch",
            Family::Opensuse => "opensuse",
            Family::Freebsd => "freebsd",
            Family::Windows => "windows",
            Family::Other => "other",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|family| family.as_str() == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyState {
    Waiting,
    Fetching,
    Checking,
    Converting,
    Ready,
    Failed,
    Dropping,
}

impl CopyState {
    const ALL: [CopyState; 7] = [
        CopyState::Waiting,
        CopyState::Fetching,
        CopyState::Checking,
        CopyState::Converting,
        CopyState::Ready,
        CopyState::Failed,
        CopyState::Dropping,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            CopyState::Waiting => "waiting",
            CopyState::Fetching => "fetching",
            CopyState::Checking => "checking",
            CopyState::Converting => "converting",
            CopyState::Ready => "ready",
            CopyState::Failed => "failed",
            CopyState::Dropping => "dropping",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageCopy {
    pub node: Id,
    pub storage: Id,
    pub state: CopyState,
    pub digest: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageRef {
    pub id: Id,
    pub name: String,
    pub family: Family,
    pub version: Option<String>,
    pub arch: Arch,
    pub min_disk_mib: u64,
    pub login: String,
    pub firmware: Firmware,
    pub copies: Vec<ImageCopy>,
}

impl ImageRef {
    pub fn ready_on(&self, node: &Id, storage: &Id) -> Option<&ImageCopy> {
        self.copies.iter().find(|copy| {
            copy.node == *node && copy.storage == *storage && copy.state == CopyState::Ready
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hop {
    pub status: u16,
    pub location: Option<Hidden>,
}

#[async_trait]
pub trait Outside: Send + Sync {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>>;
    async fn ask(&self, url: &str, addresses: &[IpAddr]) -> Result<Hop>;
    async fn read(&self, url: &str, addresses: &[IpAddr], limit: usize) -> Result<String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Delivered {
    Ready {
        digest: String,
    },
    Failed {
        error: String,
        detail: Option<String>,
    },
    Stopped(TaskStop),
    Silent,
    Gone,
}

#[async_trait]
pub trait Watch: Send + Sync {
    async fn stop(&self) -> Result<Option<TaskStop>>;
    fn patience(&self) -> Option<Duration>;
    async fn written(&self, bytes: u64);
}

#[async_trait]
pub trait Delivery: Send + Sync {
    async fn advance(
        &self,
        image: &Id,
        node: &Id,
        storage: &Id,
        watch: &dyn Watch,
    ) -> Result<Delivered>;
}

#[async_trait]
pub trait Images: Send + Sync {
    async fn by_id(&self, db: &Db, id: &Id) -> Result<Option<ImageRef>>;
    async fn usable_by(&self, db: &Db, account: &Id) -> Result<Vec<ImageRef>>;
    async fn one_usable_by(&self, db: &Db, id: &Id, account: &Id) -> Result<Option<ImageRef>>;
}
