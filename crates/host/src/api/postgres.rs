use std::fmt;

use keel_sdk::prelude::*;

use super::Host;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel_sdk::serde")]
pub struct PostgresCluster {
    pub version: String,
    pub name: String,
    pub port: u16,
    pub running: bool,
    pub enabled: bool,
    pub service: String,
    pub data_bytes: Option<u64>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel_sdk::serde")]
pub struct PostgresLogin {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
}

impl fmt::Debug for PostgresLogin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PostgresLogin")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &"***")
            .finish()
    }
}

pub struct Postgres<'a> {
    host: &'a Host<'a>,
}

impl<'a> Postgres<'a> {
    pub(super) fn new(host: &'a Host<'a>) -> Self {
        Self { host }
    }

    pub async fn cluster(&self) -> Result<Option<PostgresCluster>> {
        self.host.call("host.postgres.cluster", json!({})).await
    }

    pub async fn login(&self) -> Result<PostgresLogin> {
        self.host.call("host.postgres.login", json!({})).await
    }
}
