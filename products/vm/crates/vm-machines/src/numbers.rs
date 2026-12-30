use keel::prelude::*;
use keel_vm_agent::ops::seed::SeedAddress;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct Numbers {
    pub(crate) put: Id,
    pub(crate) disk: Id,
    pub(crate) seed: Id,
    pub(crate) net: Id,
    pub(crate) start: Id,
    pub(crate) trash: Id,
    pub(crate) forget: Id,
    pub(crate) drop: Id,
    pub(crate) digest: Option<String>,
    pub(crate) rounds: u8,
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
            trash: Id::generate(),
            forget: Id::generate(),
            drop: Id::generate(),
            digest: None,
            rounds: 0,
            storage: storage.to_owned(),
            addresses,
        }
    }
}
