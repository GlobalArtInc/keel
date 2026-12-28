use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::chrono_tz::Tz;
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;

use crate::server::{STATE_ERROR, STATE_NO_ENGINE, STATE_NO_POLICY, STATE_SILENT};

pub const STATE_CONNECTED: &str = "connected";

pub fn is_agent_answering(state: &str) -> bool {
    [STATE_CONNECTED, STATE_ERROR].contains(&state)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub node: Option<String>,
    pub local: bool,
    pub engine: Option<String>,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub struct Cause {
    pub key: String,
    pub params: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub engine: String,
    pub engine_version: String,
    pub shared_ids: bool,
    pub cores: Option<i32>,
    pub cpu: Option<f32>,
    pub memory_total: Option<i64>,
    pub memory_used: Option<i64>,
    pub disk_total: Option<i64>,
    pub disk_used: Option<i64>,
    pub images_size: Option<i64>,
    pub containers_total: i32,
    pub containers_running: i32,
    pub problems: Option<Vec<Cause>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    Silent,
    Broken,
    NoEngine,
    NoPolicy,
    Misconfigured,
}

impl FaultKind {
    pub(crate) fn state(self) -> &'static str {
        match self {
            Self::Silent => STATE_SILENT,
            Self::NoEngine => STATE_NO_ENGINE,
            Self::NoPolicy => STATE_NO_POLICY,
            Self::Broken | Self::Misconfigured => STATE_ERROR,
        }
    }

    pub(crate) fn is_certain(self) -> bool {
        matches!(self, Self::NoEngine | Self::NoPolicy | Self::Misconfigured)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub kind: FaultKind,
    pub key: String,
    pub params: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failed {
    pub changed: bool,
    pub settled: bool,
}

#[derive(Clone, Copy)]
pub struct Reader<'a> {
    pub texts: &'a dyn Texts,
    pub lang: &'a str,
    pub tz: Tz,
    pub now: DateTime<Utc>,
}

#[async_trait]
pub trait Servers: Send + Sync {
    async fn get(&self, db: &Db, id: &str) -> Result<Option<Server>>;

    async fn list(&self, db: &Db) -> Result<Vec<Server>>;

    async fn local(&self, db: &Db) -> Result<Option<Server>>;

    async fn lock(&self, tx: &Db, id: &str) -> Result<bool>;

    async fn answered(&self, tx: &Db, id: &str, seen: Seen, now: DateTime<Utc>) -> Result<bool>;

    async fn failed(&self, tx: &Db, id: &str, fault: &Fault, now: DateTime<Utc>) -> Result<Failed>;

    async fn notes(&self, db: &Db, reader: Reader<'_>) -> Result<Vec<String>>;
}
