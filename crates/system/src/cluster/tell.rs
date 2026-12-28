use std::sync::Arc;
use std::time::Duration;

use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel_sdk::serde_json;
use keel_sdk::system::{Caller, CallerOptions};
use tokio::time::sleep;

use super::RETURNS_WITHIN;
use super::api::ClusterNodes;
use super::nodes::{Registry, affected, parsed};
use super::sessions::Presence;
use crate::cron::api::owner;

pub const TOLD: &str = "cluster.node.told";
pub const EVENT_ONLINE: &str = "cluster.node.online";
pub const EVENT_UNREACHABLE: &str = "cluster.node.unreachable";

const KNOWN: &str = "SELECT node_id, told_online FROM cluster_link ORDER BY node_id";
const TELL: &str =
    "UPDATE cluster_link SET told_online = $2 WHERE node_id = $1 AND told_online <> $2";
const RECHECK: Duration = Duration::from_secs(60);
const AGAIN: Duration = Duration::from_secs(5);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "ClusterNodeHeard")]
struct Heard {
    id: Id,
    online: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "ClusterNodeTold")]
struct Told {
    told: bool,
}

pub(super) fn told() -> FunctionDef {
    function::<Heard, Told>(TOLD)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .internal()
        .handler(|call: Call<Heard>| async move {
            let Heard { id, online } = call.params();
            call.on_node(*id);
            let values = [id.to_string().into(), (*online).into()];
            let told = affected(call.tx()?, TELL, values).await? > 0;
            if told {
                let event = if *online {
                    EVENT_ONLINE
                } else {
                    EVENT_UNREACHABLE
                };
                call.emit(event, &json!({ "id": id }))?;
            }
            Ok(Told { told })
        })
}

pub(super) struct Herald {
    pub(super) db: Db,
    pub(super) registry: Arc<Registry>,
    pub(super) caller: Arc<dyn Caller>,
}

impl Herald {
    pub(super) async fn run(self) {
        let mut changes = self.registry.changes();
        loop {
            changes.borrow_and_update();
            let wait = match self.tell().await {
                Ok(true) => RECHECK,
                Ok(false) => AGAIN,
                Err(error) => {
                    tracing::warn!(error = %error, "which nodes came and went was not told; it is tried again");
                    AGAIN
                }
            };
            tokio::select! {
                Ok(()) = changes.changed() => {}
                () = sleep(wait) => {}
            }
        }
    }

    async fn tell(&self) -> Result<bool> {
        let asked = Statement::from_string(DbBackend::Postgres, KNOWN);
        let is_returning = self.registry.now()? < self.registry.started_at()? + RETURNS_WITHIN;
        let mut is_settled = true;
        for row in self.db.query_all(asked).await? {
            let node: String = row.try_get("", "node_id")?;
            let was_online: bool = row.try_get("", "told_online")?;
            let is_online = match self.registry.sessions().presence(&node) {
                Presence::Here { .. } => true,
                Presence::Gone if self.registry.sessions().is_stopping() => was_online,
                Presence::Gone if !is_returning => false,
                Presence::Gone | Presence::Opening => {
                    is_settled &= !was_online;
                    was_online
                }
            };
            if is_online != was_online {
                let heard = Heard {
                    id: parsed(&node)?,
                    online: is_online,
                };
                let params = serde_json::to_value(heard)?;
                let options = CallerOptions::default();
                self.caller.call(owner(), TOLD, params, options).await?;
            }
        }
        Ok(is_settled)
    }
}
