use keel::prelude::*;
use keel::sdk::serde_json;

use crate::close::DELETED;
use crate::machine;
use crate::numbers::BackNumbers;
use crate::operation::{self, OperationKind};
use crate::power::{Pick, begun};
use crate::view::reached;

const DELETE: &str = "vm.machine.delete";
pub(crate) const CANNOT_DELETE: &str = "operation";

pub(crate) fn delete_action(input: Option<ConfirmInput>) -> Action {
    Action::new("delete", ActionRole::Button)
        .function(DELETE)
        .icon("trash-2")
        .confirm_with(ConfirmDetails {
            destructive: true,
            input,
            ..ConfirmDetails::default()
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<Pick, ()>(DELETE)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .key("id")
        .handler(|call: Call<Pick>| async move { deleted(&call).await })
}

async fn deleted(call: &Call<Pick>) -> Result<()> {
    let tx = call.tx()?;
    let seen = reached(call, &call.params().id.to_string()).await?;
    let machine = operation::locked(tx, &seen.id).await?;
    operation::refuse_busy(tx, &machine.id).await?;
    let numbers = serde_json::to_value(BackNumbers::fresh())?;
    begun(call, &machine, OperationKind::Delete, numbers, DELETED).await
}
