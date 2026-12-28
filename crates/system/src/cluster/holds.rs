use std::time::Duration;

use keel_sdk::schemars::JsonSchema;
use keel_sdk::serde::Serialize;
use keel_sdk::serde_json;
use keel_sdk::{Db, Id, KeelError, NodeHold, Result};
use tokio::time::timeout;

pub const ERROR_HELD: &str = "cluster.node.error.held";
pub const HELD_UNKNOWN: &str = "cluster.node.held.unknown";

const ANSWERS_WITHIN: Duration = Duration::from_secs(3);

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "ClusterNodeHeld")]
pub(super) struct Held {
    id: String,
    key: String,
    count: Option<u64>,
    blocks: bool,
}

pub(super) async fn asked(holds: &[NodeHold], db: &Db, node: &Id) -> Vec<Held> {
    let mut kept = Vec::new();
    for hold in holds {
        let answer = timeout(ANSWERS_WITHIN, hold.held(db.clone(), *node))
            .await
            .unwrap_or_else(|_| Err(KeelError::unavailable(HELD_UNKNOWN)));
        match answer {
            Ok(things) => kept.extend(things.into_iter().map(|thing| Held {
                id: hold.id().to_owned(),
                key: thing.key,
                count: Some(thing.count),
                blocks: thing.blocks,
            })),
            Err(error) => {
                tracing::warn!(%node, hold = hold.id(), error = %error, "what a product keeps on a node is not known; the node counts as held");
                kept.push(Held {
                    id: hold.id().to_owned(),
                    key: HELD_UNKNOWN.to_owned(),
                    count: None,
                    blocks: true,
                });
            }
        }
    }
    kept
}

pub(super) async fn freed(holds: &[NodeHold], tx: &Db, node: &Id) -> Result<()> {
    let mut kept = asked(holds, tx, node).await;
    kept.retain(|held| held.blocks);
    if kept.is_empty() {
        return Ok(());
    }
    Err(KeelError::conflict(ERROR_HELD).param("held", serde_json::to_value(kept)?))
}
