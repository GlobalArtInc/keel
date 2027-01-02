use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::serde_json;

use crate::card::owner_of;
use crate::close::DELETED;
use crate::numbers::BackNumbers;
use crate::operation::{self, OperationKind};
use crate::power::{Pick, begun};
use crate::protect::refusal;
use crate::view::{Words, cards, reached};
use crate::{disk, machine};

const DELETE: &str = "vm.machine.delete";
const PREVIEW: &str = "vm.machine.delete.preview";
pub(crate) const CANNOT_DELETE: &str = "operation";

pub(crate) fn delete_action() -> Action {
    Action::new("delete", ActionRole::Button)
        .function(DELETE)
        .icon("trash-2")
        .confirm_with(ConfirmDetails {
            destructive: true,
            input: Some(ConfirmInput::Name),
            from: Some(PREVIEW.to_owned()),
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

pub(crate) fn preview() -> FunctionDef {
    function::<Pick, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .key("id")
        .handler(|call: Call<Pick>| async move { previewed(&call).await })
}

async fn deleted(call: &Call<Pick>) -> Result<()> {
    let tx = call.tx()?;
    let seen = reached(call, &call.params().id.to_string()).await?;
    let machine = operation::locked(tx, &seen.id).await?;
    operation::refuse_busy(tx, &machine.id).await?;
    if let Some(refusal) = refusal(&machine) {
        return Err(refusal);
    }
    gone(call, &machine, Some(&call.principal().id)).await
}

pub(crate) async fn gone<P: Send + Sync + 'static>(
    call: &Call<P>,
    machine: &machine::Model,
    asked_by: Option<&Id>,
) -> Result<()> {
    let numbers = serde_json::to_value(BackNumbers::fresh())?;
    let kind = OperationKind::Delete;
    begun(call, machine, kind, asked_by, numbers, DELETED).await
}

async fn previewed(call: &Call<Pick>) -> Result<ConfirmPreview> {
    let machine = reached(call, &call.params().id.to_string()).await?;
    let db = call.db();
    let words = Words::of(call)?;
    let title = words.say(&format!("{DELETE}.title"), &json!({ "name": machine.name }));
    if let Some(refusal) = refusal(&machine) {
        let params = Value::Object(refusal.params().clone());
        return Ok(ConfirmPreview {
            title: Some(title),
            banner: Some(words.say(refusal.key(), &params)),
            banner_status: Some(NoteTone::Warning),
            refused: true,
            ..ConfirmPreview::default()
        });
    }
    let mut items = Vec::new();
    let disks = disk::Entity::find()
        .filter(disk::Column::MachineId.eq(machine.id.as_str()))
        .all(db)
        .await?;
    if !disks.is_empty() {
        let size = words.size(disks.iter().map(|disk| disk.size_mib).sum());
        let word = if disks.len() == 1 { "disk" } else { "disks" };
        items.push(words.say(&format!("{DELETE}.{word}"), &json!({ "size": size })));
    }
    let addresses: Vec<String> = cards(db, &[machine.id.as_str()])
        .await?
        .into_values()
        .flatten()
        .flat_map(|card| card.addresses)
        .collect();
    if !addresses.is_empty() {
        let word = if addresses.len() == 1 {
            "address"
        } else {
            "addresses"
        };
        let params = json!({ "list": addresses.join(", ") });
        items.push(words.say(&format!("{DELETE}.{word}"), &params));
    }
    if machine.account_id != Id::ROOT_ACCOUNT.to_string() {
        items.push(freed_limits(call, &words, &machine.account_id).await?);
    }
    Ok(ConfirmPreview {
        title: Some(title),
        banner: Some(words.say(&format!("{DELETE}.banner"), &json!({}))),
        banner_status: Some(NoteTone::Warning),
        items,
        ..ConfirmPreview::default()
    })
}

async fn freed_limits(call: &Call<Pick>, words: &Words<'_>, account: &str) -> Result<String> {
    let level = call.principal().level;
    if level < Level::Reseller {
        return Ok(words.say(&format!("{DELETE}.limits_own"), &json!({})));
    }
    let word = if level >= Level::Admin {
        "limits"
    } else {
        "limits_reseller"
    };
    let owner = owner_of(call, account).await?;
    Ok(words.say(&format!("{DELETE}.{word}"), &json!({ "owner": owner })))
}
