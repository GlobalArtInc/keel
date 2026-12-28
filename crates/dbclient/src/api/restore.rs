use std::path::PathBuf;

use keel_sdk::Result;
use keel_sdk::async_trait::async_trait;
use keel_sdk::serde::{Deserialize, Serialize};

use super::{Server, Watch};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
pub enum Provider {
    Libc,
    Icu,
    Builtin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
pub struct Shape {
    pub encoding: String,
    pub provider: Provider,
    pub collate: String,
    pub ctype: String,
    pub locale: Option<String>,
    pub rules: Option<String>,
    pub size_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Return {
    pub id: String,
    pub source: String,
    pub owner: Option<String>,
    pub database: String,
    pub file: PathBuf,
    pub sha256: String,
    pub major: u32,
    pub shape: Option<Shape>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Returned {
    Done {
        left_out: Vec<String>,
        login_left: Option<String>,
        handover: Vec<String>,
    },
    Waiting {
        extensions: Vec<String>,
        commands: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Withdrawn {
    pub left: Vec<String>,
    pub is_finished: bool,
    pub is_whole: bool,
}

#[async_trait]
pub trait DbReturns: Send + Sync {
    async fn put_back(&self, server: &Server, what: &Return, watch: Watch) -> Result<Returned>;
    async fn withdraw(&self, server: &Server, id: &str, database: &str) -> Result<Withdrawn>;
}
