use std::fmt;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::future::BoxFuture;
use keel::sdk::serde::de::DeserializeOwned;
use keel_host::api::{HostExecutor, Origin};
use keel_vm_agent::ops::host::keeps_vlans_apart;
use keel_vm_agent::policy::VlanRange;

pub const WARNING_PERCENT: i64 = 80;
pub const CLOSED_PERCENT: i64 = 90;
pub const RETURN_PERCENT: i64 = 2;

#[async_trait]
pub trait Clusters: Send + Sync {
    async fn exists(&self, db: &Db, id: &Id) -> Result<bool>;
}

#[async_trait]
pub trait Nodes: Send + Sync {
    fn host(&self, node: &Id, request_id: &str) -> Result<Remote>;
    async fn check(&self, node: &Id) -> Result<Checked>;
    fn poke(&self, node: &Id);
}

#[derive(Debug)]
pub enum Checked {
    Answered,
    Silent(KeelError),
}

#[derive(Clone)]
pub struct Remote {
    executor: Arc<dyn HostExecutor>,
    origin: Origin,
}

impl Remote {
    pub(crate) fn new(executor: Arc<dyn HostExecutor>, origin: Origin) -> Self {
        Self { executor, origin }
    }

    pub async fn op<A, R>(&self, name: &str, args: &A) -> Result<R>
    where
        A: Serialize + Sync,
        R: DeserializeOwned,
    {
        self.executor.on(self.origin.clone()).op(name, args).await
    }
}

#[async_trait]
pub trait NodeDirectory: Send + Sync {
    async fn node(&self, db: &Db, node: &Id) -> Result<Option<NodeCard>>;
    async fn nodes(&self, db: &Db, cluster: &Id) -> Result<Vec<NodeCard>>;
    async fn room(&self, db: &Db, node: &Id) -> Result<Vec<Room>>;
    async fn bridges(&self, db: &Db, node: &Id) -> Result<Vec<BridgeCard>>;
    async fn is_being_deleted(&self, db: &Db, storage: &Id) -> Result<bool>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeCard {
    pub id: Id,
    pub cluster: Id,
    pub name: String,
    pub boot_id: Option<String>,
    pub seen_at: Option<DateTime<Utc>>,
    pub cpu_level: String,
    pub arch: Option<String>,
    pub threads: u32,
    pub memory: MemoryCard,
    pub limits: LimitsCard,
    pub refusals: Vec<Refusal>,
}

impl NodeCard {
    pub fn takes_machines(&self) -> bool {
        self.refusals.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryCard {
    pub total_mib: i64,
    pub free_mib: i64,
    pub machines_mib: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LimitsCard {
    pub vcpus: u32,
    pub memory_mib: i64,
    pub disk_mib: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Unknown,
    Unreachable,
    Maintenance,
    Hypervisor,
    Virtualization,
    Isolation,
}

impl Refusal {
    pub const fn as_str(self) -> &'static str {
        match self {
            Refusal::Unknown => "unknown",
            Refusal::Unreachable => "unreachable",
            Refusal::Maintenance => "maintenance",
            Refusal::Hypervisor => "hypervisor",
            Refusal::Virtualization => "virtualization",
            Refusal::Isolation => "isolation",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Room {
    pub storage: Id,
    pub name: String,
    pub total_mib: i64,
    pub free_mib: i64,
    pub clones: bool,
    pub prepared: bool,
    pub filled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomFault {
    Away,
    Unprepared,
    Full,
}

impl Room {
    pub fn used_percent(&self, promised_mib: i64) -> i64 {
        used_percent(self.total_mib, self.free_mib.saturating_sub(promised_mib))
    }

    pub fn is_away(&self) -> bool {
        self.total_mib <= 0
    }

    pub fn faults(&self, promised_mib: i64) -> Vec<RoomFault> {
        if self.is_away() {
            return vec![RoomFault::Away];
        }
        let mut faults = Vec::new();
        if !self.prepared {
            faults.push(RoomFault::Unprepared);
        }
        if self.filled || self.used_percent(promised_mib) >= CLOSED_PERCENT {
            faults.push(RoomFault::Full);
        }
        faults
    }

    pub fn closed(&self, promised_mib: i64) -> bool {
        !self.faults(promised_mib).is_empty()
    }
}

pub(crate) fn used_percent(total_mib: i64, free_mib: i64) -> i64 {
    if total_mib <= 0 {
        return 100;
    }
    let used = i128::from(total_mib) - i128::from(free_mib);
    i64::try_from(used * 100 / i128::from(total_mib)).unwrap_or(i64::MAX)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgeCard {
    pub name: String,
    pub present: bool,
    pub vlan_filtering: bool,
    pub default_vlan: Option<u16>,
    pub untagged: bool,
    pub vlans: Vec<VlanRange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeFault {
    Missing,
    Filtering,
    Default,
    Vlan,
    Untagged,
}

impl BridgeCard {
    pub fn faults(&self, vlan: Option<u16>) -> Vec<BridgeFault> {
        let mut faults = Vec::new();
        if !self.present {
            faults.push(BridgeFault::Missing);
        }
        match vlan {
            Some(vlan) => {
                if self.present && !self.vlan_filtering {
                    faults.push(BridgeFault::Filtering);
                }
                let mixes = |default_vlan| !keeps_vlans_apart(default_vlan);
                if self.present && self.default_vlan.is_some_and(mixes) {
                    faults.push(BridgeFault::Default);
                }
                if !self.vlans.iter().any(|range| range.contains(vlan)) {
                    faults.push(BridgeFault::Vlan);
                }
            }
            None if !self.untagged => faults.push(BridgeFault::Untagged),
            None => {}
        }
        faults
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Polled {
    pub node: Id,
    pub boot_id: Option<String>,
    pub at: DateTime<Utc>,
}

#[async_trait]
pub trait StorageHolder: Send + Sync {
    async fn let_go(&self, tx: &Db, storages: &[Id]) -> Result<()>;
    async fn is_letting_go(&self, db: &Db, storage: &Id) -> Result<bool>;
}

#[derive(Clone)]
pub struct StorageHold {
    table: &'static str,
    holder: Arc<dyn StorageHolder>,
}

impl StorageHold {
    pub fn new(table: &'static str, holder: impl StorageHolder + 'static) -> Self {
        Self {
            table,
            holder: Arc::new(holder),
        }
    }

    pub fn table(&self) -> &str {
        self.table
    }

    pub(crate) async fn let_go(&self, tx: &Db, storages: &[Id]) -> Result<()> {
        self.holder.let_go(tx, storages).await
    }

    pub(crate) async fn is_letting_go(&self, db: &Db, storage: &Id) -> Result<bool> {
        self.holder.is_letting_go(db, storage).await
    }
}

impl fmt::Debug for StorageHold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageHold")
            .field("table", &self.table)
            .finish()
    }
}

type Handler = Arc<dyn Fn(Polled) -> BoxFuture<'static, Result<()>> + Send + Sync>;

#[derive(Clone)]
pub struct AfterPoll {
    id: String,
    handler: Handler,
}

impl AfterPoll {
    pub fn new<F, Fut>(id: &str, handler: F) -> Self
    where
        F: Fn(Polled) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        Self {
            id: id.to_owned(),
            handler: Arc::new(move |polled| Box::pin(handler(polled))),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn call(&self, polled: Polled) -> BoxFuture<'static, Result<()>> {
        (self.handler)(polled)
    }
}

impl fmt::Debug for AfterPoll {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AfterPoll").field("id", &self.id).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge(vlans: &[&str]) -> BridgeCard {
        BridgeCard {
            name: "br0".to_owned(),
            present: true,
            vlan_filtering: true,
            default_vlan: Some(1),
            untagged: false,
            vlans: vlans.iter().map(|range| range.parse().unwrap()).collect(),
        }
    }

    #[test]
    fn a_bridge_names_every_reason_a_network_cannot_use_it() {
        let ready = bridge(&["120", "200-299"]);
        assert_eq!(ready.faults(Some(120)), []);
        assert_eq!(ready.faults(Some(299)), []);
        assert_eq!(ready.faults(Some(121)), [BridgeFault::Vlan]);
        assert_eq!(ready.faults(None), [BridgeFault::Untagged]);
        let flat = BridgeCard {
            vlan_filtering: false,
            untagged: true,
            ..bridge(&[])
        };
        assert_eq!(flat.faults(None), []);
        assert_eq!(
            flat.faults(Some(120)),
            [BridgeFault::Filtering, BridgeFault::Vlan]
        );
        let gone = BridgeCard {
            present: false,
            default_vlan: Some(10),
            ..flat
        };
        assert_eq!(
            gone.faults(Some(120)),
            [BridgeFault::Missing, BridgeFault::Vlan]
        );
    }

    #[test]
    fn a_network_with_a_vlan_needs_a_bridge_whose_ports_begin_in_vlan_one_or_in_none() {
        for (default_vlan, faults) in [
            (Some(0), &[][..]),
            (Some(1), &[]),
            (Some(10), &[BridgeFault::Default]),
            (None, &[]),
        ] {
            let ready = BridgeCard {
                default_vlan,
                untagged: true,
                ..bridge(&["120"])
            };
            assert_eq!(ready.faults(Some(120)), faults, "{default_vlan:?}");
            assert_eq!(ready.faults(None), [], "{default_vlan:?}");
        }
        let open = BridgeCard {
            vlan_filtering: false,
            default_vlan: Some(10),
            ..bridge(&[])
        };
        assert_eq!(
            open.faults(Some(120)),
            [
                BridgeFault::Filtering,
                BridgeFault::Default,
                BridgeFault::Vlan
            ]
        );
    }

    #[test]
    fn a_storage_closes_at_ninety_percent_with_what_is_promised_counted_in() {
        let room = |total_mib, free_mib| Room {
            storage: Id::generate(),
            name: "local".to_owned(),
            total_mib,
            free_mib,
            clones: true,
            prepared: true,
            filled: false,
        };
        assert_eq!(room(1000, 101).used_percent(0), 89);
        assert!(!room(1000, 101).closed(0));
        assert!(room(1000, 101).closed(1));
        assert!(room(1000, 100).closed(0));
        assert!(room(0, 0).closed(0));
        assert_eq!(room(0, 0).faults(0), [RoomFault::Away]);
        assert!(room(1, i64::MIN).closed(i64::MAX));
        let filled = Room {
            filled: true,
            ..room(1000, 120)
        };
        assert!(filled.closed(0));
    }

    #[test]
    fn an_unprepared_storage_takes_no_disk_whatever_room_it_has() {
        let room = Room {
            storage: Id::generate(),
            name: "local".to_owned(),
            total_mib: 1000,
            free_mib: 1000,
            clones: true,
            prepared: false,
            filled: false,
        };
        assert_eq!(room.faults(0), [RoomFault::Unprepared]);
        assert!(room.closed(0));
        assert_eq!(room.faults(900), [RoomFault::Unprepared, RoomFault::Full]);
    }
}
