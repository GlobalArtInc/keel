use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::serde_json::Map;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::Name;

use crate::api::Clusters;
use crate::cluster;
use crate::log_tail::{CONTAINER, ERROR_CONTAINER, Ground, NAME_MAX, TAIL_MAX, Tail, Voice, asked};
use crate::object_facts::{self, POD};
use crate::object_page::{ID_MAX, object};
use crate::object_place::{AddressKind, Gate, ObjectAddress, Refusal};
use crate::snapshot::same;
use crate::workload_log::LOGS;
use crate::workload_page::{LIMIT, opened, within};

pub(crate) const LOG: &str = "kube.pod.log";
const ERROR_GONE: &str = "kube.object.error.gone";
const ERROR_NO_LOG: &str = "kube.object.error.no_log";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct PodLog {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = NAME_MAX))]
    container: Option<String>,
    #[serde(default)]
    previous: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = TAIL_MAX))]
    tail: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follow: Option<bool>,
}

impl Ground for cluster::Model {
    async fn holds(&self, db: &Db) -> Result<bool> {
        let now = cluster::Entity::find_by_id(self.id.as_str())
            .one(db)
            .await?;
        Ok(now.is_some_and(|now| same(self, &now)))
    }
}

pub(crate) fn register(r: &mut Registrar) {
    r.stream(
        function::<PodLog, LogLine>(LOG)
            .access(Level::Admin, LOGS)
            .key("id")
            .unowned(),
        |call: Call<PodLog>| async move {
            let started = Instant::now();
            let tail = admitted(&call).await?;
            let named = Map::from_iter(
                [
                    ("cluster", tail.ground.name.as_str()),
                    ("clusterId", tail.ground.id.as_str()),
                    ("namespace", tail.namespace.as_str()),
                ]
                .map(|(key, value)| (key.to_owned(), json!(value))),
            );
            tail.open(&call, LOG, named, started)
        },
    );
}

async fn admitted(call: &Call<PodLog>) -> Result<Tail<cluster::Model>> {
    let params = call.params();
    let no_log = || KeelError::validation(ERROR_NO_LOG).field("id");
    let stranger = || KeelError::validation(ERROR_CONTAINER).field(CONTAINER);
    let gone = || KeelError::not_found(ERROR_GONE);
    let address = ObjectAddress::parse(&params.id)?;
    let gate = Gate::object(call.db(), &address, None).await??;
    let namespace = match (&address.kind, &address.namespace) {
        (AddressKind::Known(entry), Some(namespace)) if entry.id == POD => namespace.clone(),
        _ => return Err(no_log()),
    };
    let pod = Name::parse(address.name.as_str()).map_err(|_| gone())?;
    let voice = Voice::of(call)?;
    let until = Instant::now() + LIMIT;
    let clusters = call.require::<dyn Clusters>()?;
    let client = opened(clusters.as_ref(), call.db(), &gate.row().id, until)
        .await?
        .map_err(|key| voice.unread(&key))?;
    let live = within(until, object(&client, &address))
        .await
        .map_err(|error| match gate.refusal(&error) {
            Refusal::Absent => gone(),
            Refusal::Silent(reason) => voice.unread(&reason),
            refusal => refusal.into(),
        })?;
    let own = |list: &str| {
        object_facts::parts(live.value(), list)
            .filter_map(|own| object_facts::text(own, "/name"))
            .collect::<Vec<_>>()
    };
    let main = own("/spec/containers");
    let wanted = match &params.container {
        Some(wanted) => Some(wanted.as_str())
            .filter(|wanted| main.contains(wanted) || own("/spec/initContainers").contains(wanted)),
        None => main.first().copied(),
    };
    let container = wanted
        .and_then(|wanted| Name::parse(wanted).ok())
        .ok_or_else(stranger)?;
    Ok(Tail {
        subject: address.to_string(),
        ground: gate.row().clone(),
        db: call.db().clone(),
        client,
        namespace,
        pod,
        container,
        query: asked(
            params.tail,
            params.since,
            params.previous,
            params.follow.unwrap_or(true),
        ),
        voice,
    })
}
