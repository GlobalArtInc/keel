use keel_sdk::prelude::*;
use keel_sdk::sea_orm::EntityTrait;

use super::TOLD;
use super::entity::Entity;
use super::service::unread;
use crate::backup::storage::MANAGE;

const EVENT_SETTLED: &str = "backup.copy.settled";
const SUBJECT: &str = "backup.copy";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupCopyOutcome")]
struct Outcome {
    id: Id,
    state: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupCopyTold")]
struct Told {
    told: bool,
}

#[derive(Serialize)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
struct Settled<'a> {
    id: Id,
    source: &'a str,
    source_id: &'a str,
    kind: &'a str,
    storage_id: &'a str,
    state: &'a str,
}

pub(super) fn told() -> FunctionDef {
    function::<Outcome, Told>(TOLD)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .internal()
        .handler(|call: Call<Outcome>| async move {
            let Outcome { id, state } = call.params();
            let Some(row) = Entity::find_by_id(id.to_string()).one(call.tx()?).await? else {
                return Ok(Told { told: false });
            };
            let account_id = row
                .account_id
                .as_deref()
                .map(str::parse::<Id>)
                .transpose()
                .map_err(|_| unread(&row, "account_id"))?;
            let subject = EventSubject {
                kind: SUBJECT.to_owned(),
                id: *id,
                account_id,
            };
            let settled = Settled {
                id: *id,
                source: &row.source,
                source_id: &row.source_id,
                kind: &row.kind,
                storage_id: &row.storage_id,
                state,
            };
            call.emit_about(EVENT_SETTLED, subject, &settled)?;
            Ok(Told { told: true })
        })
}
