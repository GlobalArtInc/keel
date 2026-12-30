use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};

const SUBJECT: &str = "vm.address";
const BLOCKED: &str = "vm.address.blocked";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressRef {
    pub id: Id,
    pub lease: Id,
    pub pool: Id,
    pub network: Id,
    pub ip: IpAddr,
    pub prefix: u8,
    pub gateway: Option<IpAddr>,
    pub resolvers: Vec<IpAddr>,
    pub account: Id,
    pub holder: Id,
    pub bound: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolOffer {
    pub pool: Id,
    pub subnet: String,
    pub next: Option<IpAddr>,
    pub reserved: Vec<IpAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockedAddress {
    pub id: Id,
    pub pool: Id,
    pub ip: IpAddr,
    pub reserved_for: Option<Id>,
}

impl BlockedAddress {
    pub fn announce<P>(&self, call: &Call<P>) -> Result<()> {
        announce(call, BLOCKED, self.id, self.ip, self.reserved_for)
    }
}

pub(crate) fn announce<P>(
    call: &Call<P>,
    kind: &str,
    id: Id,
    ip: IpAddr,
    account_id: Option<Id>,
) -> Result<()> {
    let subject = EventSubject {
        kind: SUBJECT.to_owned(),
        id,
        account_id,
    };
    call.emit_about(kind, subject, &json!({ "id": id, "ip": ip }))
}

#[async_trait]
pub trait Addresses: Send + Sync {
    async fn offer(&self, db: &Db, network: &Id, account: &Id) -> Result<Vec<PoolOffer>>;

    async fn take(
        &self,
        tx: &Db,
        network: &Id,
        pool: &Id,
        wish: Option<IpAddr>,
        account: &Id,
        holder: &Id,
    ) -> Result<AddressRef>;

    async fn bind(&self, tx: &Db, address: &AddressRef) -> Result<()>;

    async fn release(
        &self,
        tx: &Db,
        address: &AddressRef,
        confirmed_at: DateTime<Utc>,
    ) -> Result<()>;

    async fn block(
        &self,
        tx: &Db,
        network: Option<&Id>,
        ip: IpAddr,
        reason: &str,
    ) -> Result<Vec<BlockedAddress>>;

    async fn by_holder(&self, db: &Db, holder: &Id) -> Result<Vec<AddressRef>>;
}
