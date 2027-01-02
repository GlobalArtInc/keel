use keel::prelude::*;
use keel::sdk::sea_orm::{
    ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement, TransactionTrait,
};
use keel_dbclient::api::{ClientHost, DbClient, Password, Server, ServerKind, Tls};
use keel_testkit::{Harness, Who};

use crate::support::{data, eventually, rows};

pub(crate) const PASSWORD: &str = "a long pass 7b";
pub(crate) const WAITING_ROWS: &str = "SELECT count(*)::text FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND wait_event IN ('transactionid', 'tuple')";

pub(crate) struct Address {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) login: String,
    pub(crate) password: String,
}

pub(crate) fn address(variable: &str) -> Option<Address> {
    let url = std::env::var(variable).ok()?;
    let (_, rest) = url.split_once("://")?;
    let (credentials, rest) = rest.rsplit_once('@')?;
    let (login, password) = credentials.split_once(':')?;
    let place = rest.split('/').next()?;
    let (host, port) = place.rsplit_once(':')?;
    Some(Address {
        host: host.to_owned(),
        port: port.parse().ok()?,
        login: login.to_owned(),
        password: password.to_owned(),
    })
}

pub(crate) struct Remote {
    pub(crate) server: String,
    pub(crate) prefix: String,
    kind: ServerKind,
    target: Address,
}

impl Remote {
    pub(crate) fn name(&self, tail: &str) -> String {
        format!("{}_{tail}", self.prefix)
    }

    pub(crate) fn login(&self) -> &str {
        &self.target.login
    }

    pub(crate) fn password(&self) -> &str {
        &self.target.password
    }

    fn client_server(&self) -> Server {
        Server {
            kind: self.kind,
            host: self.target.host.clone(),
            port: self.target.port,
            socket: None,
            login: self.target.login.clone(),
            password: Password::new(self.target.password.clone()),
            maintenance_db: "postgres".to_owned(),
            tls: Tls::Off,
        }
    }
}

fn prefix() -> String {
    let id = Id::generate().to_string().to_ascii_lowercase();
    format!("k7b{}", &id[id.len() - 10..])
}

pub(crate) async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute(Statement::from_string(DbBackend::Postgres, sql.to_owned()))
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

pub(crate) async fn on_postgres(harness: &Harness) -> Remote {
    let found = address("KEEL_TEST_DATABASE_URL")
        .expect("KEEL_TEST_DATABASE_URL names the test PostgreSQL");
    let prefix = prefix();
    let login = format!("{prefix}_panel");
    let password = format!("Pw{prefix}Zx9");
    execute(
        harness,
        &format!("CREATE ROLE \"{login}\" LOGIN CREATEDB CREATEROLE PASSWORD '{password}'"),
    )
    .await;
    let created = harness
        .call(
            Who::Admin,
            "hosting.database.server.create",
            json!({
                "name": prefix,
                "kind": "postgresql",
                "host": found.host,
                "port": found.port,
                "login": login,
                "password": password,
                "maintenanceDb": "postgres",
                "tls": "off",
            }),
        )
        .await;
    Remote {
        server: data(&created)["id"].as_str().expect("an id").to_owned(),
        prefix,
        kind: ServerKind::Postgresql,
        target: Address {
            login,
            password,
            ..found
        },
    }
}

pub(crate) async fn on_mariadb(harness: &Harness) -> Option<Remote> {
    let Some(found) = address("KEEL_TEST_MARIADB_URL") else {
        eprintln!("KEEL_TEST_MARIADB_URL is not set; the MariaDB part is skipped");
        return None;
    };
    let prefix = prefix();
    let created = harness
        .call(
            Who::Admin,
            "hosting.database.server.create",
            json!({
                "name": prefix,
                "kind": "mariadb",
                "host": found.host,
                "port": found.port,
                "login": found.login,
                "password": found.password,
                "tls": "off",
            }),
        )
        .await;
    Some(Remote {
        server: data(&created)["id"].as_str().expect("an id").to_owned(),
        prefix,
        kind: ServerKind::Mariadb,
        target: found,
    })
}

pub(crate) async fn waits_on_server(harness: &Harness, remote: &Remote, statement: &str) {
    let sql = format!(
        "SELECT count(*)::text FROM pg_stat_activity WHERE usename = '{}' AND wait_event_type = 'Lock' AND query LIKE '{statement}%'",
        remote.login()
    );
    eventually(&format!("{statement} waits on the server"), async || {
        count(harness, &sql).await == "1"
    })
    .await;
}

pub(crate) async fn row_held(harness: &Harness, table: &str, id: &str) {
    let probe = format!("SELECT 1 FROM {table} WHERE id = '{id}' FOR UPDATE NOWAIT");
    eventually(&format!("a hook holds the row {id}"), async || {
        let tx = harness.db().begin().await.expect("a transaction");
        let held = tx
            .execute(Statement::from_string(DbBackend::Postgres, probe.clone()))
            .await
            .is_err();
        tx.rollback().await.expect("the probe ends");
        held
    })
    .await;
}

pub(crate) async fn count(harness: &Harness, sql: &str) -> String {
    rows(harness, sql).await.concat()
}

pub(crate) async fn databases(harness: &Harness, remote: &Remote) -> Vec<String> {
    match remote.kind {
        ServerKind::Postgresql => {
            rows(
                harness,
                &format!(
                    "SELECT datname FROM pg_database WHERE datname LIKE '{}\\_%' ORDER BY 1",
                    remote.prefix
                ),
            )
            .await
        }
        ServerKind::Mariadb => client(harness)
            .databases(&remote.client_server())
            .await
            .expect("the databases of the MariaDB server")
            .into_iter()
            .map(|found| found.name)
            .filter(|name| name.starts_with(&format!("{}_", remote.prefix)))
            .collect(),
    }
}

pub(crate) async fn logins(harness: &Harness, remote: &Remote) -> Vec<(String, Vec<String>)> {
    client(harness)
        .logins(&remote.client_server())
        .await
        .expect("the logins of the server")
        .into_iter()
        .filter(|found| found.name.starts_with(&format!("{}_", remote.prefix)))
        .map(|found| (found.name, found.hosts))
        .collect()
}

pub(crate) async fn keep_address(harness: &Harness, remote: &Remote, login: &str, host: &str) {
    let kept = ClientHost::kept(host).expect("an address a server may hold");
    client(harness)
        .set_hosts(&remote.client_server(), login, &[kept])
        .await
        .expect("the login moves to the address");
    execute(
        harness,
        &format!("UPDATE hosting_database_user SET hosts = '{{{host}}}' WHERE name = '{login}'"),
    )
    .await;
}

async fn session(database: &str) -> DatabaseConnection {
    let found = address("KEEL_TEST_DATABASE_URL")
        .expect("KEEL_TEST_DATABASE_URL names the test PostgreSQL");
    let url = format!(
        "postgres://{}:{}@{}:{}/{database}",
        found.login, found.password, found.host, found.port
    );
    Database::connect(url)
        .await
        .expect("a session in the database")
}

pub(crate) async fn execute_inside(database: &str, sql: &str) {
    let db = session(database).await;
    db.execute_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
    db.close().await.expect("the session ends");
}

pub(crate) async fn inside(database: &str, sql: &str) -> String {
    let db = session(database).await;
    let row = db
        .query_one(Statement::from_string(DbBackend::Postgres, sql.to_owned()))
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .expect("a row");
    let value: Option<String> = row.try_get_by_index(0).expect("a text column");
    db.close().await.expect("the session ends");
    value.unwrap_or_default()
}

pub(crate) async fn can_log_in(harness: &Harness, login: &str) -> String {
    count(
        harness,
        &format!("SELECT rolcanlogin::text FROM pg_roles WHERE rolname = '{login}'"),
    )
    .await
}

fn client(harness: &Harness) -> Arc<dyn DbClient> {
    harness
        .registry()
        .services()
        .get::<dyn DbClient>()
        .expect("the database client")
}

pub(crate) async fn settled(harness: &Harness, remote: &Remote) {
    let busy = format!(
        "SELECT count(*)::text FROM pg_stat_activity WHERE usename = '{}' AND state <> 'idle'",
        remote.target.login
    );
    eventually("no call of the panel is still on its way", async || {
        count(harness, WAITING_ROWS).await == "0"
            && (remote.kind == ServerKind::Mariadb || count(harness, &busy).await == "0")
    })
    .await;
}

pub(crate) async fn clean(harness: &Harness, remote: &Remote) {
    settled(harness, remote).await;
    match remote.kind {
        ServerKind::Postgresql => {
            for name in databases(harness, remote).await {
                execute(
                    harness,
                    &format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"),
                )
                .await;
            }
            let roles = rows(
                harness,
                &format!(
                    "SELECT rolname FROM pg_roles WHERE rolname LIKE '{}\\_%' ORDER BY rolname = '{}', rolname",
                    remote.prefix, remote.target.login
                ),
            )
            .await;
            for role in roles {
                execute(harness, &format!("DROP ROLE IF EXISTS \"{role}\"")).await;
            }
        }
        ServerKind::Mariadb => {
            let client = client(harness);
            let server = remote.client_server();
            for name in databases(harness, remote).await {
                client
                    .drop_database(&server, &name, None)
                    .await
                    .unwrap_or_else(|error| panic!("{name} is dropped: {error}"));
            }
            for (name, _) in logins(harness, remote).await {
                client
                    .drop_login(&server, &name)
                    .await
                    .unwrap_or_else(|error| panic!("{name} is dropped: {error}"));
            }
        }
    }
}
