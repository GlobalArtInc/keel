use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::tokio::time::Instant;
use keel_kube_client::Name;

use crate::api::Clusters;
use crate::log_tail::{CONTAINER, ERROR_CONTAINER, Ground, NAME_MAX, TAIL_MAX, Tail, Voice, asked};
use crate::workload_page::{LIMIT, Place, fault, opened, within};

pub(crate) const LOG: &str = "kube.workload.log";
pub(crate) const LOGS: &str = "kube.workload.logs";
const POD: &str = "pod";
const ERROR_POD: &str = "kube.workload.error.pod";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct WorkloadLog {
    id: Id,
    #[schemars(length(min = 1, max = NAME_MAX))]
    pod: String,
    #[schemars(length(min = 1, max = NAME_MAX))]
    container: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = TAIL_MAX))]
    tail: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<DateTime<Utc>>,
    #[serde(default)]
    previous: bool,
}

impl Ground for Place {
    async fn holds(&self, db: &Db) -> Result<bool> {
        self.stands(db).await
    }
}

pub(crate) fn register(r: &mut Registrar) {
    r.stream(
        function::<WorkloadLog, LogLine>(LOG)
            .access(Level::Admin, LOGS)
            .key("id")
            .unowned(),
        |call: Call<WorkloadLog>| async move {
            let started = Instant::now();
            let tail = admitted(&call).await?;
            let named = tail.ground.named();
            tail.open(&call, LOG, named, started)
        },
    );
}

async fn admitted(call: &Call<WorkloadLog>) -> Result<Tail<Place>> {
    let params = call.params();
    let stranger = |field: &str, key: &str| KeelError::validation(key).field(field);
    let pod = Name::parse(&params.pod).map_err(|_| stranger(POD, ERROR_POD))?;
    let container =
        Name::parse(&params.container).map_err(|_| stranger(CONTAINER, ERROR_CONTAINER))?;
    let place = Place::read(call.db(), &params.id).await?;
    place.readable().map_err(|key| {
        KeelError::forbidden(key)
            .param("cluster", place.cluster.name.as_str())
            .param("namespace", place.namespace.as_str())
    })?;
    let voice = Voice::of(call)?;
    let until = Instant::now() + LIMIT;
    let clusters = call.require::<dyn Clusters>()?;
    let client = opened(clusters.as_ref(), call.db(), &place.cluster.id, until)
        .await?
        .map_err(|key| voice.unread(&key))?;
    let pods = within(
        until,
        client.pods(place.kind, &place.namespace, &place.name),
    )
    .await
    .map_err(|error| voice.unread(&fault(&error)))?;
    let own = pods
        .iter()
        .find(|own| own.name == pod.as_str() && own.namespace == place.namespace.as_str())
        .ok_or_else(|| stranger(POD, ERROR_POD))?;
    if !own
        .containers
        .iter()
        .any(|own| own.name == container.as_str())
    {
        return Err(stranger(CONTAINER, ERROR_CONTAINER));
    }
    Ok(Tail {
        subject: place.row.id.clone(),
        namespace: place.namespace.clone(),
        ground: place,
        db: call.db().clone(),
        client,
        pod,
        container,
        query: asked(params.tail, params.since, params.previous, true),
        voice,
    })
}
