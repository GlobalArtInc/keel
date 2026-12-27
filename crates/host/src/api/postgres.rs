use std::fmt;

use keel_sdk::prelude::*;

use super::Host;

const HIDDEN: &str = "[hidden]";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct PostgresCluster {
    pub version: String,
    pub name: String,
    pub port: u16,
    pub running: bool,
    pub enabled: bool,
    pub service: String,
    pub data_bytes: Option<u64>,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(crate = "keel_sdk::serde")]
pub struct PostgresLogin {
    pub host: String,
    pub port: u16,
    pub socket: String,
    pub user: String,
    pub password: String,
}

impl fmt::Debug for PostgresLogin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PostgresLogin")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("socket", &self.socket)
            .field("user", &self.user)
            .field("password", &HIDDEN)
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(crate = "keel_sdk::serde")]
struct Found {
    cluster: Option<PostgresCluster>,
}

pub struct Postgres<'a> {
    host: &'a Host<'a>,
}

impl<'a> Postgres<'a> {
    pub(super) fn new(host: &'a Host<'a>) -> Self {
        Self { host }
    }

    pub async fn cluster(&self) -> Result<Option<PostgresCluster>> {
        let found: Found = self.host.call("host.postgres.cluster", json!({})).await?;
        Ok(found.cluster)
    }

    pub async fn login(&self) -> Result<PostgresLogin> {
        self.host.call("host.postgres.login", json!({})).await
    }
}

#[cfg(test)]
mod tests {
    use super::super::HostExecutor;
    use super::super::testing::{Recorder, origin};
    use super::*;

    #[tokio::test]
    async fn the_cluster_may_be_missing_and_the_login_never_shows_its_password() {
        let recorder = Recorder::answering(vec![
            json!({ "cluster": null }),
            json!({ "cluster": {
                "version": "17",
                "name": "clients",
                "port": 5433,
                "running": true,
                "enabled": false,
                "service": "postgresql@17-clients",
                "data_bytes": null,
            } }),
            json!({ "host": "127.0.0.1", "port": 5433, "socket": "/run/pg", "user": "keel", "password": "hunter2" }),
            json!({ "host": "127.0.0.1", "port": "hunter2", "socket": "/run/pg", "user": "keel", "password": "hunter2" }),
        ]);
        let executor: &dyn HostExecutor = &recorder;
        let host = executor.on(origin());
        let postgres = host.postgres();
        assert_eq!(postgres.cluster().await.unwrap(), None);
        let cluster = postgres.cluster().await.unwrap().unwrap();
        assert_eq!((cluster.port, cluster.enabled), (5433, false));
        assert_eq!(cluster.data_bytes, None);
        let login = postgres.login().await.unwrap();
        assert_eq!(login.password, "hunter2");
        let shown = format!("{login:?}");
        assert!(
            shown.contains("5433") && !shown.contains("hunter2"),
            "{shown}"
        );
        let error = postgres.login().await.unwrap_err();
        assert_eq!(error.key(), "host.error.frame");
        assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        let asked = |op: &str| (op.to_owned(), json!({}));
        assert_eq!(
            recorder.calls(),
            [
                asked("host.postgres.cluster"),
                asked("host.postgres.cluster"),
                asked("host.postgres.login"),
                asked("host.postgres.login"),
            ]
        );
    }
}
