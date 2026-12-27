use std::time::Duration;

use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel::sdk::tokio::time::timeout;
use keel_containers_rules::ports::Port;
use keel_containers_servers::api::Fault;
use keel_host::api::{HostExecutor, Origin};

use crate::entity::container;
use crate::ops;
use crate::page::{NO_ANSWER, server_of};
use crate::poll::PRODUCT;
use crate::read;
use crate::wire::ContainerDetail;

pub(crate) const CHANGED: &str = "containers.container.error.ports_changed";
const PATIENCE: Duration = Duration::from_secs(4);

#[derive(Debug, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Recorded {
    pub(crate) engine_id: String,
    pub(crate) ports: Vec<Port>,
    pub(crate) previous: Option<Vec<Port>>,
}

pub(crate) async fn read<P>(call: &Call<P>, row: &container::Model) -> Result<Recorded> {
    let engine_id = row.engine_id.as_deref().ok_or_else(|| changed(row))?;
    if !server_of(call, row).await?.local {
        return Err(KeelError::unavailable(NO_ANSWER));
    }
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let asked = read::ask::<ContainerDetail>(&host, ops::GET, json!({ "id": engine_id }));
    let detail = match timeout(PATIENCE, asked).await {
        Ok(Ok(detail)) => detail,
        Ok(Err(error)) => {
            let Fault { key, params, .. } = read::fault(&error);
            tracing::warn!(
                container = row.name,
                key,
                "the ports of a container were not read"
            );
            return Err(with_params(KeelError::unavailable(key), params));
        }
        Err(_) => return Err(KeelError::unavailable(NO_ANSWER)),
    };
    Ok(Recorded {
        engine_id: detail.view.id,
        ports: detail.spec.ok_or_else(|| changed(row))?.ports,
        previous: detail.previous.map(|previous| previous.ports),
    })
}

pub(crate) fn changed(row: &container::Model) -> KeelError {
    KeelError::conflict(CHANGED).param("name", row.name.as_str())
}

pub(crate) fn with_params(error: KeelError, params: Map<String, Value>) -> KeelError {
    params
        .into_iter()
        .fold(error, |error, (name, value)| error.param(name, value))
}
