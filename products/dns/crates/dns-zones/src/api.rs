use std::sync::atomic::{AtomicBool, Ordering};

use keel::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZoneRef {
    pub id: Id,
    pub account: Id,
    pub serial: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub struct RecordLine {
    pub name: String,
    pub ttl: u32,
    #[serde(rename = "type")]
    pub kind: String,
    pub data: String,
}

#[async_trait]
pub trait Zones: Send + Sync {
    async fn change(
        &self,
        db: &Db,
        scope: &AccountScope,
        zone: &Id,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<ZoneRef>;

    async fn publish(&self, ctx: &AfterContext, zone: &Id) -> Result<()>;

    async fn nameservers(&self, db: &Db) -> Result<Vec<String>>;
}

#[doc(hidden)]
#[derive(Debug, Default)]
pub struct Following {
    paused: AtomicBool,
}

impl Following {
    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }
}

pub const TYPE_HUES: [(&str, u8); 9] = [
    ("A", 1),
    ("CNAME", 2),
    ("NS", 3),
    ("MX", 4),
    ("SOA", 5),
    ("TXT", 6),
    ("SRV", 7),
    ("CAA", 8),
    ("AAAA", 9),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZoneHead {
    pub name: String,
    pub account: Id,
    pub minimum: u32,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[async_trait]
pub trait ZoneHeads: Send + Sync {
    async fn head(&self, db: &Db, scope: &AccountScope, zone: &str) -> Result<Option<ZoneHead>>;
}

#[async_trait]
pub trait ZoneRecords: Send + Sync {
    async fn lines(&self, db: &Db, zone: &Id) -> Result<Vec<RecordLine>>;
}

#[async_trait]
pub trait ZoneHandover: Send + Sync {
    async fn hand_over(&self, db: &Db, zones: &[Id], account: &Id) -> Result<()>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expansion {
    pub zone: String,
    pub ip: Option<String>,
    pub ip6: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub struct RecordSeed {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub value: String,
    pub ttl: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

#[async_trait]
pub trait ZoneTemplates: Send + Sync {
    async fn expand(
        &self,
        db: &Db,
        scope: &AccountScope,
        template: &Id,
        expansion: &Expansion,
    ) -> Result<Vec<RecordSeed>>;

    async fn exists(&self, db: &Db, scope: &AccountScope, template: &Id) -> Result<bool>;
}
