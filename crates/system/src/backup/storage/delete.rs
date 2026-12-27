use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};

use super::copy;
use super::entity::{Column, Entity};
use super::uses::StorageUser;
use super::{DELETE, EVENT_DELETED, ID_MAX, MANAGE, PREVIEW, Words};
use crate::backup::schedule::without;

const MAX_BATCH: usize = 100;
const TITLE: &str = "backup.storage.confirm.title";
const RULES: &str = "backup.storage.confirm.rules";
const LEFT: &str = "backup.storage.confirm.left";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupStorageBatch")]
struct Batch {
    #[schemars(length(min = 1, max = MAX_BATCH), inner(length(min = 1, max = ID_MAX)))]
    ids: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupStorageDeleted")]
struct Deleted {
    deleted: u64,
}

pub(super) fn preview() -> FunctionDef {
    function::<Batch, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<Batch>| async move {
            let words = Words::of(&call)?;
            let rows = Entity::find()
                .filter(Column::Id.is_in(call.params().ids.iter().map(String::as_str)))
                .order_by_asc(Column::Name)
                .all(call.db())
                .await?;
            let uses = copy::uses(&call)?;
            let mut left = Vec::new();
            let mut users = Vec::new();
            for row in &rows {
                let copies = copy::count(call.db(), &row.id).await?;
                if copies > 0 {
                    let params = json!({ "name": row.name, "copies": copies });
                    left.push(words.say(LEFT, params));
                }
                for storage_use in &uses {
                    for user in storage_use.users(call.db(), &row.id).await? {
                        let user = match user {
                            StorageUser::Named(name) => name,
                            StorageUser::Worded(key) => words.say(key, Value::Null),
                        };
                        if !users.contains(&user) {
                            users.push(user);
                        }
                    }
                }
            }
            let mut text = words.say("backup.storage.confirm.delete", Value::Null);
            if rows.iter().any(|row| row.key_id.is_some()) {
                let keyed = words.say("backup.storage.confirm.keyed", Value::Null);
                text = format!("{text} {keyed}");
            }
            let names: Vec<String> = rows.into_iter().map(|row| row.name).collect();
            let mut preview = ConfirmPreview {
                banner_status: (!left.is_empty()).then_some(NoteTone::Warning),
                banner: (!left.is_empty()).then(|| left.join(" ")),
                ..ConfirmPreview::default()
            };
            if users.is_empty() {
                preview.items = names;
            } else {
                let named = json!({ "name": names.join(", ") });
                preview.title = Some(words.say(TITLE, named));
                text = format!("{text} {}", words.say(RULES, Value::Null));
                preview.items = users;
            }
            preview.text = Some(text);
            Ok(preview)
        })
}

pub(super) fn delete() -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("ids")
        .unowned()
        .handler(|call: Call<Batch>| async move {
            let tx = call.tx()?;
            let rows = Entity::find()
                .filter(Column::Id.is_in(call.params().ids.iter().map(String::as_str)))
                .order_by_asc(Column::Id)
                .lock_exclusive()
                .all(tx)
                .await?;
            let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
            without(tx, call.require::<dyn Clock>()?.now(), &ids).await?;
            let deleted = Entity::delete_many()
                .filter(Column::Id.is_in(ids.iter().copied()))
                .exec(tx)
                .await?
                .rows_affected;
            call.emit(EVENT_DELETED, &json!({ "ids": ids }))?;
            Ok(Deleted { deleted })
        })
}
