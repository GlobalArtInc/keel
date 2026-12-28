use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use keel_types::Id;

use crate::db::Db;
use crate::error::Result;

type Answer<T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'static>>;
type Holds = Arc<dyn Fn(Db, Id) -> Answer<Vec<NodeHeld>> + Send + Sync>;
type Checks = Arc<dyn Fn(Id) -> Answer<Option<String>> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeHeld {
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
        Fut: Future<Output = Result<Vec<NodeHeld>>> + Send + 'static,
    {
        Self {
            id: id.to_owned(),
            held: Arc::new(move |db, node| Box::pin(held(db, node))),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub async fn held(&self, db: Db, node: Id) -> Result<Vec<NodeHeld>> {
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
    use sea_orm::DatabaseConnection;

    use super::*;
    use crate::error::KeelError;

    #[tokio::test]
    async fn a_product_is_asked_about_one_node_and_its_failure_is_not_an_empty_answer() {
        let (full, silent) = (Id::generate(), Id::generate());
        let machines = NodeHeld {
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
