use std::collections::BTreeMap;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::NodeHold;
use keel::sdk::tokio::sync::watch;
use keel_system::cluster::api::{ClusterNode, ClusterNodes, Doubt, NodeState};

use crate::api::{Changes, Presence};
use crate::server::{STATE_COPIED, STATE_NEW, STATE_PENDING, STATE_RESTORED, STATE_REVOKED};

const NOT_ATTACHED: &str = "containers.container.error.not_started";
const OWN_HOLDS: &str = "containers.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Standing {
    Open,
    Closed(&'static str),
}

#[derive(Default)]
pub(crate) struct Cluster {
    attached: OnceLock<Attached>,
    woken: watch::Sender<u64>,
}

struct Attached {
    nodes: Option<Arc<dyn ClusterNodes>>,
    holds: Vec<NodeHold>,
}

impl Cluster {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let holds = ctx.contributions::<NodeHold>();
        let attached = Attached {
            nodes: ctx.require::<dyn ClusterNodes>().ok(),
            holds: holds
                .filter(|hold| hold.id().starts_with(OWN_HOLDS))
                .cloned()
                .collect(),
        };
        if self.attached.set(attached).is_err() {
            tracing::warn!("the servers were attached twice; the first one stands");
        }
        Ok(())
    }

    pub(crate) fn nodes(&self) -> Result<Option<&dyn ClusterNodes>> {
        Ok(self.attached()?.nodes.as_deref())
    }

    pub(crate) async fn standing(&self, tx: &Db, node: &str) -> Result<Standing> {
        let Some(nodes) = self.nodes()? else {
            return Ok(Standing::Open);
        };
        let Ok(id) = node.parse::<Id>() else {
            return Ok(Standing::Open);
        };
        Ok(standing(nodes.node(tx, &id).await?.as_ref()))
    }

    pub(crate) async fn presence(&self, db: &Db) -> Result<BTreeMap<String, Presence>> {
        let Some(nodes) = self.nodes()? else {
            return Ok(BTreeMap::new());
        };
        let nodes = nodes.list(db).await?.into_iter();
        Ok(nodes
            .map(|node| (node.id.to_string(), presence(&node)))
            .collect())
    }

    pub(crate) fn changes(&self) -> Result<Option<Changes>> {
        Ok(self.nodes()?.map(|nodes| Changes {
            cluster: nodes.changes(),
            own: self.woken.subscribe(),
        }))
    }

    pub(crate) fn wake(&self) {
        self.woken.send_modify(|count| *count += 1);
    }

    pub(crate) async fn is_used(&self, tx: &Db, node: &Id) -> Result<bool> {
        for hold in &self.attached()?.holds {
            let held = hold.held(tx.clone(), *node).await?;
            if held.iter().any(|held| held.blocks) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn attached(&self) -> Result<&Attached> {
        self.attached
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_ATTACHED))
    }
}

fn presence(node: &ClusterNode) -> Presence {
    let link = node.link.as_ref();
    match standing(Some(node)) {
        Standing::Closed(state) => Presence::Closed(state),
        Standing::Open if link.is_some_and(|link| link.connected && link.agent_up) => {
            Presence::Here
        }
        Standing::Open => Presence::Away,
    }
}

fn standing(node: Option<&ClusterNode>) -> Standing {
    let Some(node) = node.filter(|node| !node.removed) else {
        return Standing::Closed(STATE_REVOKED);
    };
    match (node.state, node.doubt) {
        (NodeState::Revoked, _) => Standing::Closed(STATE_REVOKED),
        (NodeState::Invited, _) => Standing::Closed(STATE_NEW),
        (NodeState::Pending, _) => Standing::Closed(STATE_PENDING),
        (NodeState::Active, Some(Doubt::Copied)) => Standing::Closed(STATE_COPIED),
        (NodeState::Active, Some(Doubt::Restored)) => Standing::Closed(STATE_RESTORED),
        (NodeState::Active, None) => Standing::Open,
    }
}

#[cfg(test)]
mod tests {
    use keel_system::cluster::api::{NodeKind, NodeMode};

    use super::*;

    #[test]
    fn only_an_active_node_without_a_doubt_is_read_and_changed() {
        let of = |state: NodeState, doubt: Option<Doubt>, removed: bool| {
            standing(Some(&ClusterNode {
                id: Id::generate(),
                name: "build-01".to_owned(),
                kind: NodeKind::Remote,
                state,
                mode: NodeMode::Active,
                doubt,
                removed,
                link: None,
            }))
        };
        let restored = Some(Doubt::Restored);
        for (state, doubt, removed, expected) in [
            (NodeState::Active, None, false, Standing::Open),
            (NodeState::Active, None, true, Standing::Closed("revoked")),
            (
                NodeState::Active,
                restored,
                false,
                Standing::Closed("restored"),
            ),
            (
                NodeState::Active,
                Some(Doubt::Copied),
                false,
                Standing::Closed("copied"),
            ),
            (NodeState::Invited, None, false, Standing::Closed("new")),
            (
                NodeState::Pending,
                restored,
                false,
                Standing::Closed("pending"),
            ),
            (
                NodeState::Revoked,
                restored,
                false,
                Standing::Closed("revoked"),
            ),
        ] {
            assert_eq!(of(state, doubt, removed), expected, "{state:?} {doubt:?}");
        }
        assert_eq!(standing(None), Standing::Closed("revoked"));
    }
}
