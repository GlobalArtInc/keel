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

#[async_trait]
pub trait Machines: Send + Sync {
    async fn is_sealed(&self, db: &Db, id: &Id) -> Result<bool>;
}
