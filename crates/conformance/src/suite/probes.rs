use keel_types::{ErrorCode, Id};
use serde_json::{Value, json};

use super::{Suite, id_of};
use crate::client::{Answer, Credential};
use crate::report::{Failure, ensure};

pub const SET: &str = "webhook.subscription.set";
pub const TOGGLE: &str = "webhook.subscription.toggle";
pub const LIST: &str = "webhook.subscription.list";
pub const DELETE: &str = "webhook.subscription.delete";
pub const SAVED: &str = "webhook.subscription.saved";
pub const DELETED: &str = "webhook.subscription.deleted";
pub const MASK: &str = "webhook.subscription.*";
pub const SILENT_MASK: &str = "conformance.silent.*";
pub const SINK: &str = "http://127.0.0.1:9/conformance";
pub const PRIVATE: &str = "webhook.error.url_private";

pub fn probe(name: &str) -> Value {
    json!({ "name": name, "url": SINK, "events": [SILENT_MASK], "enabled": false })
}

pub async fn save(suite: &mut Suite, params: Value) -> Result<Answer, Failure> {
    suite
        .client
        .call(SET, params, Credential::Session, &[])
        .await
}

pub fn saved(answer: Result<Answer, Failure>) -> Result<Id, Failure> {
    let answer = answer?.confidential();
    let (data, _) = answer.data::<Value>()?;
    id_of(&data, "id").map_err(|failure| answer.failure(failure.0))
}

pub async fn create(suite: &mut Suite, name: &str) -> Result<Id, Failure> {
    saved(save(suite, probe(name)).await)
}

pub async fn create_in(suite: &mut Suite, account: Id, name: &str) -> Result<Id, Failure> {
    let mut params = probe(name);
    params["account"] = json!(account);
    saved(save(suite, params).await)
}

pub fn refused_private(answer: Result<Answer, Failure>) -> Result<(), Failure> {
    let answer = answer?;
    let error = answer.error(422, ErrorCode::Validation, "keel.error.validation")?;
    ensure(
        error
            .fields
            .iter()
            .any(|entry| entry.path == "url" && entry.key.as_deref() == Some(PRIVATE)),
        || {
            answer
                .failure(format!(
                    "fields[] does not refuse url with {PRIVATE}: {:?}",
                    error.fields
                ))
                .0
        },
    )
}

pub async fn toggle(suite: &mut Suite, id: Id, enabled: bool) -> Result<(), Failure> {
    let params = json!({ "id": id, "enabled": enabled });
    let answer = suite
        .client
        .call(TOGGLE, params, Credential::Session, &[])
        .await;
    let edited = saved(answer)?;
    ensure(edited == id, || {
        format!("toggling the probe {id} answered another probe {edited}")
    })
}

pub async fn delete(suite: &mut Suite, ids: &[Id]) -> Result<(), Failure> {
    for id in ids {
        let answer = suite
            .client
            .call(DELETE, json!({ "id": id }), Credential::Session, &[])
            .await?;
        let (data, _) = answer.data::<Value>()?;
        ensure(data["deleted"] == json!(true), || {
            answer.failure("data.deleted is not true").0
        })?;
    }
    Ok(())
}
