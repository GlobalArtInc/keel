use keel::sdk::Owned;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;

pub(crate) const FREE: &str = "free";
pub(crate) const RESERVED: &str = "reserved";
pub(crate) const BOUND: &str = "bound";
pub(crate) const RESTING: &str = "resting";
pub(crate) const BLOCKED: &str = "blocked";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "vm_address")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub pool_id: String,
    pub ip: String,
    pub position: i64,
    pub state: String,
    pub account_id: Option<String>,
    pub ptr: Option<String>,
    pub rest_until: Option<DateTimeUtc>,
    pub reason: Option<String>,
}

impl Model {
    pub(crate) fn vacant(&self, now: DateTime<Utc>) -> bool {
        self.state == FREE
            || (self.state == RESTING && self.rest_until.is_some_and(|until| until <= now))
    }
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Owned for Entity {
    fn account_column() -> Self::Column {
        Column::AccountId
    }
}
