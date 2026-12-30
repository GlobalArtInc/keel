use keel::prelude::*;

pub use crate::operation::OperationKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", tag = "kind", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachineSource",
    rename_all = "snake_case"
)]
pub enum Source {
    Image { image: Id },
}
