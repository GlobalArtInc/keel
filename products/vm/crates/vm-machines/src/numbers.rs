use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel_vm_agent::ops::seed::SeedAddress;

use crate::falls::Falls;
use crate::operation::Stage;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct Numbers {
    pub(crate) put: Id,
    pub(crate) disk: Id,
    pub(crate) seed: Id,
    pub(crate) net: Id,
    pub(crate) start: Id,
    #[serde(default = "Id::generate")]
    pub(crate) stop: Id,
    pub(crate) trash: Id,
    pub(crate) forget: Id,
    pub(crate) drop: Id,
    pub(crate) digest: Option<String>,
    pub(crate) rounds: u8,
    #[serde(default)]
    pub(crate) seeded: bool,
    #[serde(default)]
    pub(crate) falls: Falls,
    #[serde(default)]
    pub(crate) stopper: Option<String>,
    pub(crate) storage: String,
    pub(crate) addresses: Vec<SeedAddress>,
}

impl Numbers {
    pub(crate) fn fresh(storage: &str, addresses: Vec<SeedAddress>) -> Self {
        Self {
            put: Id::generate(),
            disk: Id::generate(),
            seed: Id::generate(),
            net: Id::generate(),
            start: Id::generate(),
            stop: Id::generate(),
            trash: Id::generate(),
            forget: Id::generate(),
            drop: Id::generate(),
            digest: None,
            rounds: 0,
            seeded: false,
            falls: Falls::default(),
            stopper: None,
            storage: storage.to_owned(),
            addresses,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct PowerNumbers {
    pub(crate) net: Id,
    pub(crate) start: Id,
    #[serde(default = "Id::generate")]
    pub(crate) stop: Id,
    #[serde(default = "Id::generate")]
    pub(crate) guest: Id,
    #[serde(default)]
    pub(crate) is_autostart: bool,
    #[serde(default)]
    pub(crate) first: Option<Stage>,
    #[serde(default)]
    pub(crate) asked_at: Option<DateTime<Utc>>,
}

impl PowerNumbers {
    pub(crate) fn fresh() -> Self {
        Self {
            net: Id::generate(),
            start: Id::generate(),
            stop: Id::generate(),
            guest: Id::generate(),
            is_autostart: false,
            first: None,
            asked_at: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct BackNumbers {
    #[serde(default = "Id::generate")]
    pub(crate) stop: Id,
    pub(crate) trash: Id,
    pub(crate) forget: Id,
    pub(crate) drop: Id,
}

impl BackNumbers {
    pub(crate) fn fresh() -> Self {
        Self {
            stop: Id::generate(),
            trash: Id::generate(),
            forget: Id::generate(),
            drop: Id::generate(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct Size {
    pub(crate) vcpu: i32,
    pub(crate) memory_mib: i64,
    pub(crate) disk_mib: i64,
}

impl Size {
    pub(crate) fn larger(self, other: Self) -> Self {
        Self {
            vcpu: self.vcpu.max(other.vcpu),
            memory_mib: self.memory_mib.max(other.memory_mib),
            disk_mib: self.disk_mib.max(other.disk_mib),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct SizeNumbers {
    #[serde(flatten)]
    pub(crate) power: PowerNumbers,
    pub(crate) put: Id,
    pub(crate) grow: Id,
    pub(crate) probe: Id,
    pub(crate) back: Id,
    pub(crate) spec_rev: i64,
    pub(crate) storage: String,
    pub(crate) before: Size,
    pub(crate) target: Size,
}

impl SizeNumbers {
    pub(crate) fn fresh(spec_rev: i64, storage: String, before: Size, target: Size) -> Self {
        Self {
            power: PowerNumbers::fresh(),
            put: Id::generate(),
            grow: Id::generate(),
            probe: Id::generate(),
            back: Id::generate(),
            spec_rev,
            storage,
            before,
            target,
        }
    }

    pub(crate) fn rev_back(&self) -> i64 {
        self.spec_rev + 1
    }
}
