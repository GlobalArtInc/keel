use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::system::{Caller, Texts};
use keel::sdk::tokio::time::timeout;

use crate::access::Refused;
use crate::cluster;
use crate::connect::{ClusterPicked, ERROR_CHANGED, MANAGE, missing, refuse_reader};
use crate::lanes::{Closed, Stage};
use crate::poll::{Herald, NOT_STARTED, Poller, Visit};

pub(crate) const RECHECK: &str = "kube.cluster.recheck";
const WAIT: Duration = Duration::from_secs(55);
const ERROR_POLLING: &str = "kube.cluster.error.polling";
const ERROR_BUSY: &str = "kube.cluster.error.busy";

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterRechecked",
    rename_all = "camelCase"
)]
struct Rechecked {
    id: String,
    state: String,
    answered: bool,
    reason: Option<String>,
    version: Option<String>,
    seen_at: Option<DateTime<Utc>>,
    #[schemars(extend("x-ui" = json!({ "notice": true })))]
    notices: Vec<String>,
}

pub(crate) fn recheck(poller: &Arc<Poller>) -> FunctionDef {
    let poller = Arc::clone(poller);
    function::<ClusterPicked, Rechecked>(RECHECK)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(move |call: Call<ClusterPicked>| {
            let poller = Arc::clone(&poller);
            async move { polled(&call, &poller).await }
        })
}

async fn polled(call: &Call<ClusterPicked>, poller: &Poller) -> Result<Rechecked> {
    refuse_reader(call, RECHECK)?;
    let id = call.params().id.as_str();
    if stored(call, id).await?.credential_sealed.is_none() {
        return Err(Refused::Keyless.into());
    }
    let herald = Herald {
        caller: call.require::<dyn Caller>()?,
        principal: call.principal().clone(),
        request_id: call.request_id().to_owned(),
    };
    let outcome = poller
        .once(call.db().clone(), id, herald)?
        .map_err(|closed| match closed {
            Closed::Stopped => KeelError::unavailable(NOT_STARTED),
            Closed::Taken(stage) => taken(stage),
        })?;
    let visit = timeout(WAIT, outcome)
        .await
        .map_err(|_| taken(poller.stage(id).unwrap_or(Stage::Working)))?
        .map_err(|_| KeelError::unavailable(NOT_STARTED))??;
    let reason = match visit {
        Visit::Done { failure, .. } => failure,
        Visit::Overtaken => return Err(KeelError::conflict(ERROR_CHANGED)),
        Visit::Gone => return Err(missing()),
    };
    let row = stored(call, id).await?;
    Ok(Rechecked {
        notices: match &reason {
            Some(reason) => vec![words(call, reason)?],
            None => Vec::new(),
        },
        answered: reason.is_none(),
        reason,
        id: row.id,
        state: row.state,
        version: row.version,
        seen_at: row.seen_at,
    })
}

fn taken(stage: Stage) -> KeelError {
    KeelError::conflict(match stage {
        Stage::Waiting => ERROR_BUSY,
        Stage::Working => ERROR_POLLING,
    })
}

async fn stored(call: &Call<ClusterPicked>, id: &str) -> Result<cluster::Model> {
    cluster::Entity::find_by_id(id)
        .one(call.db())
        .await?
        .ok_or_else(missing)
}

fn words(call: &Call<ClusterPicked>, key: &str) -> Result<String> {
    Ok(call
        .require::<dyn Texts>()?
        .text(call.principal().lang.as_str(), key, &json!({}))
        .unwrap_or_else(|| key.to_owned()))
}
