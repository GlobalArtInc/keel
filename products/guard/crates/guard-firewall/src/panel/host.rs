use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::CallExt;
use keel_guard_agent::{Arrival, Changed, Forwarded};
use keel_guard_rules::rules::Rule;
use keel_guard_rules::table::VersionId;
use keel_host::api::{HostExecutor, Origin};

use super::refusal;
use crate::ID;
use crate::ops::{CHANGE, LOOK, Seen};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardLoss")]
pub(super) enum Loses {
    Panel,
    Ssh,
    Nodes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardOutcome")]
enum Outcome {
    Applied,
    Trial,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardChanged")]
pub(super) struct Done {
    state: Outcome,
    id: String,
    left: Option<u32>,
}

pub(super) async fn ask<P, R: DeserializeOwned>(
    call: &Call<P>,
    op: &str,
    args: Value,
) -> Result<R> {
    let host = call.require::<dyn HostExecutor>()?;
    let origin = Origin::new(ID, call.principal(), call.request_id());
    let answer = host.execute(&origin, op, args).await;
    serde_json::from_value(answer.map_err(refusal::told)?)
        .map_err(|error| refusal::unread(&error.to_string()))
}

pub(super) fn arrival<P>(call: &Call<P>) -> Option<Arrival> {
    let arrival = call.client()?.arrival?;
    Some(Arrival {
        peer: arrival.peer,
        forwarded: arrival.forwarded.map(|forwarded| Forwarded {
            address: forwarded.address,
            port: forwarded.port,
        }),
    })
}

pub(super) async fn look<P>(call: &Call<P>) -> Result<Seen> {
    ask(call, LOOK, json!({ "arrival": arrival(call) })).await
}

pub(super) async fn change<P>(
    call: &Call<P>,
    over: Option<&VersionId>,
    rules: &[Rule],
    accept: &BTreeSet<Loses>,
) -> Result<Done> {
    let id = Id::generate().to_string().to_ascii_lowercase();
    let args = json!({
        "id": id,
        "over": over,
        "rules": rules,
        "arrival": arrival(call),
        "accept": accept,
    });
    let (state, left) = match ask(call, CHANGE, args).await? {
        Changed::Applied => (Outcome::Applied, None),
        Changed::Trial { left } => (Outcome::Trial, Some(left)),
    };
    Ok(Done { state, id, left })
}
