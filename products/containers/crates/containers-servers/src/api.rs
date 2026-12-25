use keel::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub local: bool,
    pub engine: Option<String>,
    pub state: String,
}

#[async_trait]
pub trait Servers: Send + Sync {
    async fn get(&self, db: &Db, id: &str) -> Result<Option<Server>>;

    async fn list(&self, db: &Db) -> Result<Vec<Server>>;
}
