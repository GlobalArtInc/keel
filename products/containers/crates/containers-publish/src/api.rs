use std::collections::{BTreeSet, HashMap};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::future::BoxFuture;
use keel::sdk::system::{Caller, Texts};

pub use crate::removal::withdraw_all;

pub const HOSTING_OFF: &str = "containers.publication.error.hosting_off";
pub const DELETED: &str = "containers.publication.deleted";
pub const USER_GONE: &str = "containers.publication.error.user";
pub const SITE_TROUBLE: &str = "containers.publication.note.site";
pub const SITE_PENDING: &str = "containers.publication.note.pending";
pub const SITE_SUSPENDED: &str = "containers.publication.note.suspended";

pub trait Asking: Send + Sync {
    fn principal(&self) -> &Principal;
    fn holds(&self, permission: &str) -> bool;
    fn components(&self) -> &dyn Components;
    fn texts(&self) -> &dyn Texts;
    fn now(&self) -> DateTime<Utc>;
    fn invoke(&self, func: &'static str, params: Value) -> BoxFuture<'static, Result<Value>>;
    fn invoke_internal(
        &self,
        func: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deed {
    Publish,
    Retarget,
    Unpublish,
    Record,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Addresses {
    pub ip: Option<String>,
    pub ip6: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub user: Id,
    pub domain: String,
    pub aliases: Vec<String>,
    pub target: String,
    pub origin: String,
    pub record: Option<Addresses>,
    pub lets_encrypt: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Website {
    pub id: String,
    pub account: String,
    pub user: String,
    pub domain: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub site: String,
    pub domain: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    Serving,
    Pending,
    Suspended,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersPublicationCertificate",
    rename_all = "lowercase"
)]
pub enum Certificate {
    None,
    Pending,
    Issued,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    pub condition: Condition,
    pub url: String,
    pub certificate: Certificate,
    pub certificate_until: Option<DateTime<Utc>>,
    pub certificate_reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Withdrawn {
    Leaving,
    Gone,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    Serving(Option<String>),
    Unsettled,
    Gone,
}

#[async_trait]
pub trait Websites: Send + Sync {
    fn is_here(&self) -> bool;

    fn is_on(&self, components: &dyn Components) -> bool;

    fn may(&self, asking: &dyn Asking, deed: Deed) -> bool;

    async fn admitted(&self, caller: &dyn Caller, targets: Vec<String>)
    -> Result<BTreeSet<String>>;

    async fn users(&self, asking: &dyn Asking, query: &OptionsQuery) -> Result<Choices>;

    async fn vacant(&self, asking: &dyn Asking, domain: &str) -> Result<bool>;

    async fn publish(&self, asking: &dyn Asking, wanted: Wanted) -> Result<Website>;

    async fn retarget(
        &self,
        asking: &dyn Asking,
        site: &str,
        origin: &str,
        target: &str,
    ) -> Result<()>;

    async fn unpublish(&self, asking: &dyn Asking, site: &str, origin: &str) -> Result<Withdrawn>;

    async fn gone(&self, asking: &dyn Asking, sites: &[String]) -> Result<BTreeSet<String>>;

    async fn missing(&self, caller: &dyn Caller, sites: &[String]) -> Result<BTreeSet<String>>;

    async fn standing(&self, caller: &dyn Caller, site: &str) -> Result<Standing>;

    async fn look(&self, asking: &dyn Asking, places: &[Place]) -> Result<HashMap<String, Look>>;
}

#[async_trait]
pub trait Forgetting: Send + Sync {
    async fn leave(&self, tx: &Db, sites: &[String], now: DateTime<Utc>) -> Result<Vec<String>>;

    async fn gone(&self, tx: &Db, sites: &[String], now: DateTime<Utc>) -> Result<()>;
}
