use std::future::Future;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::tokio;
use keel_dbclient::api::Database;
use keel_host::api::{HostExecutor, Origin};

const OP: &str = "mariadb.exec";
const SLOW: &str = "hosting.database.server.error.slow";

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct AgentList {
    pub(crate) databases: Vec<AgentDatabase>,
    pub(crate) unassigned: Vec<AgentDatabase>,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct AgentDatabase {
    pub(crate) name: String,
    pub(crate) bytes: u64,
    #[serde(default)]
    pub(crate) present: Option<bool>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct AgentLogins {
    users: Vec<AgentLogin>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct AgentLogin {
    name: String,
    hosts: Vec<AgentHost>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct AgentHost {
    present: bool,
}

impl AgentLogins {
    pub(crate) fn holds(&self, name: &str) -> bool {
        self.users
            .iter()
            .any(|user| user.name == name && user.there())
    }

    pub(crate) fn there(self) -> impl Iterator<Item = String> {
        self.users
            .into_iter()
            .filter(AgentLogin::there)
            .map(|user| user.name)
    }
}

impl AgentLogin {
    fn there(&self) -> bool {
        self.hosts.iter().any(|host| host.present)
    }
}

impl AgentDatabase {
    fn there(&self) -> bool {
        self.present != Some(false)
    }
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct AgentSecrets {
    users: Vec<AgentSecret>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct AgentSecret {
    name: String,
    #[serde(default)]
    pub(crate) method: Option<String>,
    #[serde(default)]
    pub(crate) secret: Option<Secret>,
}

impl AgentSecrets {
    pub(crate) fn of(&self, name: &str) -> Option<&AgentSecret> {
        self.users.iter().find(|user| user.name == name)
    }
}

impl AgentList {
    pub(crate) fn holds(&self, name: &str) -> bool {
        self.present().any(|database| database.name == name)
    }

    fn present(&self) -> impl Iterator<Item = &AgentDatabase> {
        self.ours().chain(&self.unassigned)
    }

    pub(crate) fn ours(&self) -> impl Iterator<Item = &AgentDatabase> {
        self.databases.iter().filter(|database| database.there())
    }

    pub(crate) fn found(&self) -> Vec<Database> {
        self.present()
            .map(|database| Database {
                name: database.name.clone(),
                owner: None,
                encoding: None,
                size_bytes: Some(database.bytes),
                accepts_connections: true,
                reserved: false,
            })
            .collect()
    }
}

pub(crate) async fn agent_list(host: &dyn HostExecutor, origin: Origin) -> Result<AgentList> {
    host.on(origin)
        .op(OP, &json!({ "statement": "database.list" }))
        .await
}

pub(crate) async fn agent_logins(host: &dyn HostExecutor, origin: Origin) -> Result<AgentLogins> {
    host.on(origin)
        .op(OP, &json!({ "statement": "user.list" }))
        .await
}

pub(crate) async fn agent_secrets(host: &dyn HostExecutor, origin: Origin) -> Result<AgentSecrets> {
    host.on(origin)
        .op(OP, &json!({ "statement": "user.secrets" }))
        .await
}

pub(crate) async fn bounded<T>(wait: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    match tokio::time::timeout(wait, work).await {
        Ok(done) => done,
        Err(_) => Err(KeelError::unavailable(SLOW).field("host").param(
            "detail",
            format!("no answer within {} seconds", wait.as_secs()),
        )),
    }
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

pub(crate) fn detail_of(error: &KeelError) -> String {
    error
        .params()
        .get("detail")
        .and_then(Value::as_str)
        .map_or_else(|| error.key().to_owned(), str::to_owned)
}
