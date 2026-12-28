use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;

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

type Answer<T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'static>>;
type Holds = Arc<dyn Fn(Db, Id) -> Answer<Vec<Held>> + Send + Sync>;
type Checks = Arc<dyn Fn(Id) -> Answer<Option<String>> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub key: String,
    pub count: u64,
    pub blocks: bool,
}

#[derive(Clone)]
pub struct NodeHold {
    id: String,
    held: Holds,
}

impl NodeHold {
    pub fn new<F, Fut>(id: &str, held: F) -> Self
    where
        F: Fn(Db, Id) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Vec<Held>>> + Send + 'static,
    {
        Self {
            id: id.to_owned(),
            held: Arc::new(move |db, node| Box::pin(held(db, node))),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub async fn held(&self, db: Db, node: Id) -> Result<Vec<Held>> {
        (self.held)(db, node).await
    }
}

impl fmt::Debug for NodeHold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeHold").field("id", &self.id).finish()
    }
}

#[derive(Clone)]
pub struct NodeCheck {
    id: String,
    check: Checks,
}

impl NodeCheck {
    pub fn new<F, Fut>(id: &str, check: F) -> Self
    where
        F: Fn(Id) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Option<String>>> + Send + 'static,
    {
        Self {
            id: id.to_owned(),
            check: Arc::new(move |node| Box::pin(check(node))),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub async fn check(&self, node: Id) -> Result<Option<String>> {
        (self.check)(node).await
    }
}

impl fmt::Debug for NodeCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeCheck").field("id", &self.id).finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeProduct {
    id: String,
}

impl NodeProduct {
    pub fn new(id: &str) -> Self {
        Self { id: id.to_owned() }
    }

    pub fn id(&self) -> &str {
        &self.id
    }
}

#[cfg(test)]
mod tests {
    use keel_sdk::sea_orm::DatabaseConnection;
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

    #[tokio::test]
    async fn a_product_is_asked_about_one_node_and_its_failure_is_not_an_empty_answer() {
        let (full, silent) = (Id::generate(), Id::generate());
        let machines = Held {
            key: "vm.machine".to_owned(),
            count: 3,
            blocks: true,
        };
        let told = machines.clone();
        let hold = NodeHold::new("vm.machines", move |_, node| {
            let told = told.clone();
            async move {
                if node == full {
                    Ok(vec![told])
                } else {
                    Err(KeelError::unavailable("vm.error.silent"))
                }
            }
        });
        let check = NodeCheck::new("vm.probe", move |node| async move {
            Ok((node == silent).then(|| "vm.node.silent".to_owned()))
        });
        let db = Db::from_connection(DatabaseConnection::Disconnected);
        assert_eq!((hold.id(), check.id()), ("vm.machines", "vm.probe"));
        assert_eq!(hold.held(db.clone(), full).await.unwrap(), [machines]);
        assert!(hold.held(db, silent).await.is_err());
        assert_eq!(check.check(full).await.unwrap(), None);
        assert_eq!(
            check.check(silent).await.unwrap().as_deref(),
            Some("vm.node.silent")
        );
    }
}
