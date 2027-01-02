use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};

use keel::prelude::*;
use keel::sdk::futures::future::BoxFuture;
use keel::sdk::system::PermissionCatalogue;
use keel::types::Scope;
use keel_host::api::Origin;

use crate::functions::{LIST, READ};

pub type Invoke<'a> = dyn Fn(&str, Value) -> BoxFuture<'static, Result<Value>> + Send + Sync + 'a;

pub type Deferred = Box<dyn FnOnce(AfterContext) -> BoxFuture<'static, Result<()>> + Send>;

pub type AfterCommit<'a> = dyn Fn(Deferred) + Send + Sync + 'a;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteZone {
    pub name: String,
    pub account: Id,
    pub own_account: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZoneRecord {
    pub kind: &'static str,
    pub name: String,
    pub value: String,
    pub priority: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldZone {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZoneHolder {
    pub zone: String,
    pub account: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Added,
    Same,
    Taken,
    NotOurs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placed {
    Here,
    NoZone,
    Taken { kind: String },
    Delegated { name: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZoneFailure {
    pub site: Id,
    pub account: Id,
    pub domain: String,
    pub error: String,
}

#[async_trait]
pub trait DnsProvider: Send + Sync {
    async fn add_zone(
        &self,
        invoke: &Invoke<'_>,
        after: &AfterCommit<'_>,
        site: &Id,
        zone: &SiteZone,
        ip: Option<Ipv4Addr>,
    ) -> Result<()>;
    async fn foreign(&self, invoke: &Invoke<'_>, zone: &SiteZone) -> Result<bool>;
    async fn add_records(
        &self,
        invoke: &Invoke<'_>,
        zone: &SiteZone,
        records: &[ZoneRecord],
    ) -> Result<bool>;
    async fn place(
        &self,
        invoke: &Invoke<'_>,
        zone: &SiteZone,
        records: &[ZoneRecord],
    ) -> Result<Vec<Placement>>;
    async fn withdraw(
        &self,
        invoke: &Invoke<'_>,
        zone: &SiteZone,
        records: &[ZoneRecord],
    ) -> Result<u64>;
    async fn holding(&self, invoke: &Invoke<'_>, site: &SiteZone) -> Result<Option<HeldZone>>;
    async fn holder(
        &self,
        invoke: &Invoke<'_>,
        scope: &Scope,
        site: &SiteZone,
    ) -> Result<Option<ZoneHolder>>;
    async fn add_addresses(
        &self,
        invoke: &Invoke<'_>,
        site: &SiteZone,
        zone: &HeldZone,
        addresses: &[IpAddr],
    ) -> Result<Placed>;
    async fn open(&self, db: &Db, zone: &SiteZone) -> Result<String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsPair {
    pub certificate: String,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteTls {
    pub challenges: String,
    pub pair: Option<TlsPair>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServedBlock {
    pub pair: Option<TlsPair>,
}

#[async_trait]
pub trait SiteCertificates: Send + Sync {
    async fn tls(&self, db: &Db, site: &Id) -> Result<SiteTls>;
    async fn request(&self, invoke: &Invoke<'_>, site: &Id) -> Result<()>;
    async fn renewed(&self, db: &Db) -> Result<u64>;
    async fn resume(&self) -> Result<()>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentRoot {
    pub user: String,
    pub path: String,
    pub home: String,
    pub root: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandingSite {
    pub id: String,
    pub domain: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HousedSite {
    pub id: String,
    pub account: String,
    pub user: String,
    pub domain: String,
}

#[async_trait]
pub trait Sites: Send + Sync {
    async fn render(&self, db: &Db, origin: Origin, site: &Id) -> Result<()>;
    fn refresh(&self, site: &Id);
    async fn served(&self, db: &Db, origin: Origin, site: &Id) -> Result<Option<ServedBlock>>;
    async fn document_root(&self, db: &Db, site: &Id) -> Result<Option<DocumentRoot>>;
    async fn standing(&self, db: &Db) -> Result<Vec<String>>;
    async fn standing_in(&self, db: &Db, scope: &AccountScope) -> Result<Vec<StandingSite>>;
    async fn of_users(&self, db: &Db, users: &[Id]) -> Result<Vec<HousedSite>>;
    async fn taken(&self, db: &Db, names: &[String]) -> Result<Option<String>>;
    async fn forwarding(&self, db: &Db, sites: &[String]) -> Result<BTreeSet<String>>;
    async fn roots(&self, db: &Db, sites: &[String]) -> Result<BTreeMap<String, String>>;
    async fn roots_below(&self, db: &Db, path: &str) -> Result<Vec<String>>;
    async fn php_lacking(
        &self,
        db: &Db,
        origin: Origin,
        sites: &[String],
    ) -> Result<BTreeMap<String, String>>;
    async fn stop_forwarding(&self, origin: Origin, account: &str) -> Result<()>;
    async fn zone_failed(&self, db: &Db, site: &Id, error: Option<&str>) -> Result<()>;
    async fn zone_failures(&self, db: &Db) -> Result<Vec<ZoneFailure>>;
}

pub async fn site_choices<P>(call: &Call<P>, ids: &[String]) -> Result<Choices> {
    let principal = call.principal();
    let may_list = principal.scope.admits(LIST)
        && call
            .require::<dyn PermissionCatalogue>()?
            .holds(principal, READ);
    if !may_list {
        return Ok(Choices::default());
    }
    let standing = call
        .require::<dyn Sites>()?
        .standing_in(call.db(), call.account_scope())
        .await?;
    Ok(Choices {
        data: standing
            .into_iter()
            .filter(|site| ids.contains(&site.id))
            .map(|site| Choice::new(site.id, site.domain))
            .collect(),
        more: false,
        total: None,
    })
}
