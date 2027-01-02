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
