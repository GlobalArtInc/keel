use keel::prelude::*;

pub use crate::audience::{Audience, Shown, shown_to};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkRef {
    pub id: Id,
    pub cluster: Id,
    pub name: String,
    pub bridge: String,
    pub vlan: Option<u16>,
}

#[async_trait]
pub trait Networks: Send + Sync {
    async fn by_id(&self, db: &Db, id: &Id) -> Result<Option<NetworkRef>>;
    async fn usable_by(&self, db: &Db, account: &Id) -> Result<Vec<NetworkRef>>;
    async fn one_usable_by(&self, db: &Db, id: &Id, account: &Id) -> Result<Option<NetworkRef>>;
}
