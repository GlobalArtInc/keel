use std::str::FromStr;

use keel_sdk::async_trait::async_trait;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::{Db, Id, KeelError, Result};
use tokio::sync::watch;

pub const ERROR_UNKNOWN: &str = "cluster.node.error.unknown";
pub const ERROR_PENDING: &str = "cluster.node.error.pending";
pub const ERROR_REVOKED: &str = "cluster.node.error.revoked";
pub const ERROR_DOUBT: &str = "cluster.node.error.doubt";
pub const ERROR_MODE: &str = "cluster.node.error.mode";
pub const ERROR_NAME: &str = "cluster.node.error.name";
pub const ERROR_REPLACED: &str = "cluster.error.replaced";
pub const ERROR_STORED: &str = "cluster.error.stored";

macro_rules! stored {
    ($($name:ident { $($variant:ident => $text:literal),* $(,)? })*) => {
        $(
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub enum $name {
                $($variant),*
            }

            impl $name {
                pub const fn as_str(self) -> &'static str {
                    match self {
                        $(Self::$variant => $text),*
                    }
                }
            }

            impl FromStr for $name {
                type Err = KeelError;

                fn from_str(text: &str) -> Result<Self> {
                    match text {
                        $($text => Ok(Self::$variant),)*
                        _ => Err(KeelError::internal(ERROR_STORED).param("value", text)),
                    }
                }
            }
        )*
    };
}

stored! {
    NodeKind { Local => "local", Remote => "remote" }
    NodeState {
        Invited => "invited",
        Pending => "pending",
        Active => "active",
        Revoked => "revoked",
    }
    NodeMode { Active => "active", Draining => "draining", Maintenance => "maintenance" }
    Doubt { Copied => "copied", Restored => "restored" }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClusterNode {
    pub id: Id,
    pub name: String,
    pub kind: NodeKind,
    pub state: NodeState,
    pub mode: NodeMode,
    pub doubt: Option<Doubt>,
    pub removed: bool,
    pub link: Option<NodeLink>,
}

impl ClusterNode {
    pub(super) fn refusal(&self) -> Option<KeelError> {
        if self.removed {
            return Some(KeelError::not_found(ERROR_UNKNOWN));
        }
        let key = match (self.state, self.doubt, self.mode) {
            (NodeState::Revoked, ..) => ERROR_REVOKED,
            (NodeState::Invited | NodeState::Pending, ..) => ERROR_PENDING,
            (NodeState::Active, Some(_), _) => ERROR_DOUBT,
            (NodeState::Active, None, NodeMode::Draining | NodeMode::Maintenance) => ERROR_MODE,
            (NodeState::Active, None, NodeMode::Active) => return None,
        };
        Some(KeelError::conflict(key))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeLink {
    pub connected: bool,
    pub run: Option<String>,
    pub boot_id: Option<String>,
    pub agent: Option<String>,
    pub agent_up: bool,
    pub seen_at: Option<DateTime<Utc>>,
    pub lost_at: Option<DateTime<Utc>>,
    pub reason: Option<String>,
}

#[async_trait]
pub trait ClusterNodes: Send + Sync {
    async fn list(&self, db: &Db) -> Result<Vec<ClusterNode>>;
    async fn node(&self, db: &Db, id: &Id) -> Result<Option<ClusterNode>>;
    async fn usable(&self, tx: &Db, id: &Id) -> Result<ClusterNode>;
    async fn local(&self, tx: &Db, name: &str) -> Result<Id>;
    async fn restored_at(&self, db: &Db) -> Result<Option<DateTime<Utc>>>;
    fn changes(&self) -> watch::Receiver<u64>;
}

#[cfg(test)]
mod tests {
    use keel_sdk::types::ErrorCode;

    use super::*;

    #[test]
    fn a_node_is_usable_only_when_it_is_active_without_a_doubt_and_not_being_emptied() {
        let usable = ClusterNode {
            id: Id::generate(),
            name: "alpha".to_owned(),
            kind: NodeKind::Remote,
            state: NodeState::Active,
            mode: NodeMode::Active,
            doubt: None,
            removed: false,
            link: None,
        };
        assert!(usable.refusal().is_none());
        let with = |change: fn(&mut ClusterNode)| {
            let mut node = usable.clone();
            change(&mut node);
            let refused = node.refusal().expect("a refusal");
            (refused.code(), refused.key().to_owned())
        };
        for (change, key) in [
            (
                (|node| node.state = NodeState::Invited) as fn(&mut ClusterNode),
                ERROR_PENDING,
            ),
            (|node| node.state = NodeState::Pending, ERROR_PENDING),
            (|node| node.state = NodeState::Revoked, ERROR_REVOKED),
            (|node| node.doubt = Some(Doubt::Copied), ERROR_DOUBT),
            (|node| node.doubt = Some(Doubt::Restored), ERROR_DOUBT),
            (|node| node.mode = NodeMode::Draining, ERROR_MODE),
            (|node| node.mode = NodeMode::Maintenance, ERROR_MODE),
            (
                |node| {
                    node.state = NodeState::Revoked;
                    node.doubt = Some(Doubt::Restored);
                },
                ERROR_REVOKED,
            ),
        ] {
            assert_eq!(with(change), (ErrorCode::Conflict, key.to_owned()));
        }
        assert_eq!(
            with(|node| node.removed = true),
            (ErrorCode::NotFound, ERROR_UNKNOWN.to_owned())
        );
    }

    #[test]
    fn a_stored_word_nobody_knows_is_an_error_and_never_a_default() {
        assert_eq!("restored".parse::<Doubt>().unwrap(), Doubt::Restored);
        for error in [
            "elsewhere".parse::<NodeKind>().unwrap_err(),
            "Active".parse::<NodeState>().unwrap_err(),
            "".parse::<NodeMode>().unwrap_err(),
            "cloned".parse::<Doubt>().unwrap_err(),
        ] {
            assert_eq!(error.key(), ERROR_STORED);
        }
    }
}
