use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};

use super::copy;
use super::entity::{Column, Entity, Model};
use super::{DELETE, EVENT_DELETED, ID_MAX, MANAGE, PREVIEW, Words};

const MAX_BATCH: usize = 100;
const ERROR_HELD: &str = "backup.storage.error.held";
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

#[derive(Clone, Copy)]
struct Held {
    copies: u64,
    rules: u64,
}

impl Held {
    async fn by(db: &Db, row: &Model) -> Result<Self> {
        Ok(Self {
            copies: copy::count(db, &row.id).await?,
            rules: 0,
        })
    }

    fn refusal(self, row: &Model) -> Option<KeelError> {
        (self.rules > 0).then(|| {
            KeelError::conflict(ERROR_HELD)
                .param("name", row.name.as_str())
                .param("rules", self.rules)
        })
    }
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
            let mut kept = Vec::new();
            for row in &rows {
                let held = Held::by(call.db(), row).await?;
                if held.rules > 0 {
                    let params = json!({ "name": row.name, "rules": held.rules });
                    kept.push(words.say(ERROR_HELD, params));
                } else if held.copies > 0 {
                    let params = json!({ "name": row.name, "copies": held.copies });
                    kept.push(words.say(LEFT, params));
                }
            }
            let mut text = words.say("backup.storage.confirm.delete", Value::Null);
            if rows.iter().any(|row| row.key_id.is_some()) {
                text = format!(
                    "{text} {}",
                    words.say("backup.storage.confirm.keyed", Value::Null)
                );
            }
            Ok(ConfirmPreview {
                banner_status: (!kept.is_empty()).then_some(NoteTone::Warning),
                banner: (!kept.is_empty()).then(|| kept.join(" ")),
                text: Some(text),
                items: rows.into_iter().map(|row| row.name).collect(),
                ..ConfirmPreview::default()
            })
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
            for row in &rows {
                if let Some(refusal) = Held::by(tx, row).await?.refusal(row) {
                    return Err(refusal);
                }
            }
            let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
            let deleted = Entity::delete_many()
                .filter(Column::Id.is_in(ids.iter().copied()))
                .exec(tx)
                .await?
                .rows_affected;
            call.emit(EVENT_DELETED, &json!({ "ids": ids }))?;
            Ok(Deleted { deleted })
        })
}

#[cfg(test)]
mod tests {
    use keel_sdk::chrono::{DateTime, Utc};

    use super::*;

    #[test]
    fn a_storage_is_held_by_rules_and_not_by_copies() {
        let now = DateTime::<Utc>::UNIX_EPOCH;
        let row = Model {
            id: "one".to_owned(),
            name: "Main".to_owned(),
            endpoint: "https://s3.example.com/".to_owned(),
            bucket: "copies".to_owned(),
            prefix: String::new(),
            region: "us-east-1".to_owned(),
            style: None,
            storage_class: None,
            access_key: "AKEXAMPLE".to_owned(),
            secret_sealed: String::new(),
            limit_bytes: None,
            state: "works".to_owned(),
            error: None,
            encrypt: false,
            key_id: None,
            checked_at: now,
            created_at: now,
            updated_at: now,
        };
        for (copies, rules) in [(0, 0), (604, 0)] {
            assert!(Held { copies, rules }.refusal(&row).is_none());
        }
        for (copies, rules) in [(604, 2), (0, 1)] {
            let refusal = Held { copies, rules }.refusal(&row).expect("a refusal");
            assert_eq!(refusal.key(), ERROR_HELD);
            assert_eq!(refusal.params()["rules"], json!(rules));
        }
    }
}
