use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use keel_dbclient::MODULE;
use keel_dbclient::api::{
    Access, ClientHost, DbClient, Dropped, Flavor, NewLogin, Password, Rights, Server, ServerKind,
    Tls,
};
use keel_sdk::futures::FutureExt;
use keel_sdk::prelude::*;
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection};
use sqlx::{Connection, Executor};

static NEXT: AtomicUsize = AtomicUsize::new(0);
static SERVER_WIDE: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

const VARIABLE: &str = "KEEL_TEST_MARIADB_URL";
const SERVICE_PASSWORD: &str = "service-password-1";
const SERVICE_GRANTS: &str = "SELECT, INSERT, UPDATE, DELETE, CREATE, DROP, INDEX, ALTER, \
    CREATE TEMPORARY TABLES, LOCK TABLES, EXECUTE, CREATE VIEW, SHOW VIEW, CREATE ROUTINE, \
    ALTER ROUTINE, EVENT, TRIGGER, REFERENCES";

const READ: Rights = Rights {
    read: true,
    write: false,
    change: false,
};
const WRITE: Rights = Rights {
    read: true,
    write: true,
    change: false,
};
const CHANGE: Rights = Rights {
    read: true,
    write: true,
    change: true,
};

struct Cluster {
    admin: MySqlConnectOptions,
    server: Server,
    prefix: String,
    client: Arc<dyn DbClient>,
}

fn any() -> ClientHost {
    ClientHost::parse("%").unwrap()
}

impl Cluster {
    fn name(&self, suffix: &str) -> String {
        format!("{}_{suffix}", self.prefix)
    }

    async fn sql(&self, sql: &str) {
        let mut admin = MySqlConnection::connect_with(&self.admin).await.unwrap();
        admin.execute(sql).await.expect(sql);
        admin.close().await.unwrap();
    }

    async fn count(&self, sql: &str, binds: &[&str]) -> i64 {
        let mut admin = MySqlConnection::connect_with(&self.admin).await.unwrap();
        let mut query = sqlx::query_scalar(sql);
        for bind in binds {
            query = query.bind(*bind);
        }
        let count = query.fetch_one(&mut admin).await.expect(sql);
        admin.close().await.unwrap();
        count
    }

    async fn login(&self, name: &str, hosts: &[&str]) {
        self.client
            .create_login(
                &self.server,
                &NewLogin {
                    name: name.to_owned(),
                    password: Password::new(format!("{name}-password")),
                    hosts: hosts
                        .iter()
                        .map(|host| ClientHost::parse(host).unwrap())
                        .collect(),
                },
            )
            .await
            .expect("the login is created");
    }

    async fn access(
        &self,
        database: &str,
        login: &str,
        rights: Rights,
        hosts: &[&str],
    ) -> Result<()> {
        self.client
            .set_access(
                &self.server,
                &Access {
                    database: database.to_owned(),
                    login: login.to_owned(),
                    rights,
                    hosts: hosts
                        .iter()
                        .map(|host| ClientHost::parse(host).unwrap())
                        .collect(),
                },
            )
            .await
    }

    async fn connect_as(
        &self,
        login: &str,
        password: &str,
    ) -> std::result::Result<MySqlConnection, sqlx::Error> {
        let options = self.admin.clone().username(login).password(password);
        MySqlConnection::connect_with(&options).await
    }
}

fn client() -> Arc<dyn DbClient> {
    let mut registrar = Registrar::new(MODULE.id);
    (MODULE.init)(&mut registrar).expect("init registers");
    registrar
        .into_registrations()
        .expect("the registrations are valid")
        .provides
        .get::<dyn DbClient>()
        .expect("the module provides the client")
}

fn prefix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is past the epoch")
        .as_nanos();
    let stamp = (nanos ^ u128::from(std::process::id())) & 0xff_ffff_ffff;
    format!("kdbc{stamp:x}x{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

async fn with_cluster<F, Fut>(test: F)
where
    F: FnOnce(Cluster) -> Fut,
    Fut: Future<Output = ()>,
{
    let _shared = SERVER_WIDE.read().await;
    in_cluster(test).await;
}

async fn with_cluster_alone<F, Fut>(test: F)
where
    F: FnOnce(Cluster) -> Fut,
    Fut: Future<Output = ()>,
{
    let _alone = SERVER_WIDE.write().await;
    in_cluster(test).await;
}

async fn in_cluster<F, Fut>(test: F)
where
    F: FnOnce(Cluster) -> Fut,
    Fut: Future<Output = ()>,
{
    let Ok(url) = std::env::var(VARIABLE) else {
        eprintln!("{VARIABLE} is not set; the MariaDB tests are skipped");
        return;
    };
    let admin = MySqlConnectOptions::from_str(&url).expect("the test URL parses");
    let prefix = prefix();
    let service = format!("{prefix}_svc");
    let mut connection = MySqlConnection::connect_with(&admin)
        .await
        .expect("the administrator connects");
    for statement in [
        format!("CREATE USER '{service}'@'%' IDENTIFIED BY '{SERVICE_PASSWORD}'"),
        format!("GRANT {SERVICE_GRANTS} ON *.* TO '{service}'@'%' WITH GRANT OPTION"),
        format!("GRANT CREATE USER ON *.* TO '{service}'@'%'"),
    ] {
        connection
            .execute(statement.as_str())
            .await
            .expect("the service account is set up");
    }
    let cluster = Cluster {
        server: Server {
            kind: ServerKind::Mariadb,
            host: admin.get_host().to_owned(),
            port: admin.get_port(),
            socket: None,
            login: service,
            password: Password::new(SERVICE_PASSWORD),
            maintenance_db: String::new(),
            tls: Tls::Off,
        },
        admin,
        prefix: prefix.clone(),
        client: client(),
    };
    let outcome = AssertUnwindSafe(test(cluster)).catch_unwind().await;
    let leftovers = clean(&mut connection, &prefix).await;
    connection
        .close()
        .await
        .expect("the administrator disconnects");
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    assert!(leftovers.is_empty(), "left on the server: {leftovers:?}");
}

async fn clean(connection: &mut MySqlConnection, prefix: &str) -> Vec<String> {
    let pattern = format!("{prefix}%");
    let mut leftovers = Vec::new();
    let databases: Vec<String> = sqlx::query_scalar(
        "SELECT CAST(SCHEMA_NAME AS CHAR) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME LIKE ?",
    )
    .bind(&pattern)
    .fetch_all(&mut *connection)
    .await
    .expect("the databases are listed");
    for database in databases {
        if connection
            .execute(format!("DROP DATABASE `{database}`").as_str())
            .await
            .is_err()
        {
            leftovers.push(database);
        }
    }
    let accounts: Vec<(String, String)> = sqlx::query_as(
        "SELECT CAST(User AS CHAR), CAST(Host AS CHAR) FROM mysql.user WHERE User LIKE ?",
    )
    .bind(&pattern)
    .fetch_all(&mut *connection)
    .await
    .expect("the accounts are listed");
    for (user, host) in accounts {
        let drop = if host.is_empty() {
            format!("DROP ROLE '{user}'")
        } else {
            format!("DROP USER '{user}'@'{host}'")
        };
        if connection.execute(drop.as_str()).await.is_err() {
            leftovers.push(format!("{user}@{host}"));
        }
    }
    leftovers
}

fn number(error: &sqlx::Error) -> u16 {
    match error {
        sqlx::Error::Database(database) => database
            .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
            .map(|error| error.number())
            .unwrap_or_default(),
        _ => 0,
    }
}

async fn can(connection: &mut MySqlConnection, sql: &str) -> std::result::Result<(), u16> {
    connection
        .execute(sql)
        .await
        .map(drop)
        .map_err(|error| number(&error))
}

#[tokio::test]
async fn probe_reports_the_flavor_the_version_and_the_rights_of_the_account() {
    with_cluster(|cluster| async move {
        let probe = cluster.client.probe(&cluster.server).await.unwrap();
        assert_eq!(probe.flavor, Flavor::Mariadb);
        assert!(probe.supported, "{probe:?}");
        assert!(!probe.public_schema_open);
        assert_eq!(probe.minimum, "MariaDB 10.6");
        assert!(
            probe
                .login
                .starts_with(&format!("{}@", cluster.server.login))
        );
        assert!(
            probe.create_databases && probe.create_logins && !probe.superuser,
            "{probe:?}"
        );
        let mut wrong = cluster.server.clone();
        wrong.password = Password::new("wrong-password-77");
        let error = cluster.client.probe(&wrong).await.unwrap_err();
        assert_eq!(error.key(), "dbclient.error.auth");
        assert!(!format!("{error} {error:?}").contains("wrong-password-77"));
    })
    .await;
}

#[tokio::test]
async fn read_write_and_change_follow_the_flags_on_one_database_and_only_on_it() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let database = cluster.name("shop");
        let decoy = format!("{}-shop", cluster.prefix);
        let (reader, writer, changer) = (cluster.name("r"), cluster.name("w"), cluster.name("c"));
        client.create_database(server, &database).await.unwrap();
        client.create_database(server, &decoy).await.unwrap();
        cluster
            .sql(&format!("CREATE TABLE `{decoy}`.t (id int)"))
            .await;
        let listed = client.databases(server).await.unwrap();
        let row = listed.iter().find(|row| row.name == database).unwrap();
        assert_eq!(row.encoding.as_deref(), Some("utf8mb4"));
        assert!(!row.reserved);
        assert!(listed.iter().any(|row| row.name == "mysql" && row.reserved));
        for login in [&reader, &writer, &changer] {
            cluster.login(login, &["%"]).await;
        }
        cluster
            .access(&database, &changer, CHANGE, &["%"])
            .await
            .unwrap();
        let mut change = cluster
            .connect_as(&changer, &format!("{changer}-password"))
            .await
            .unwrap();
        can(
            &mut change,
            &format!(
                "CREATE TABLE `{database}`.before_t (id int AUTO_INCREMENT PRIMARY KEY, v text)"
            ),
        )
        .await
        .unwrap();
        cluster
            .access(&database, &reader, READ, &["%"])
            .await
            .unwrap();
        cluster
            .access(&database, &writer, WRITE, &["%"])
            .await
            .unwrap();
        cluster
            .access(&database, &writer, WRITE, &["%"])
            .await
            .unwrap();
        can(
            &mut change,
            &format!(
                "CREATE TABLE `{database}`.after_t (id int AUTO_INCREMENT PRIMARY KEY, v text)"
            ),
        )
        .await
        .unwrap();
        let mut read = cluster
            .connect_as(&reader, &format!("{reader}-password"))
            .await
            .unwrap();
        let mut write = cluster
            .connect_as(&writer, &format!("{writer}-password"))
            .await
            .unwrap();
        for table in ["before_t", "after_t"] {
            let table = format!("`{database}`.{table}");
            can(&mut read, &format!("SELECT * FROM {table}"))
                .await
                .unwrap();
            assert_eq!(
                can(&mut read, &format!("INSERT INTO {table} (v) VALUES ('r')")).await,
                Err(1142)
            );
            can(&mut write, &format!("INSERT INTO {table} (v) VALUES ('w')"))
                .await
                .unwrap();
            can(&mut write, &format!("UPDATE {table} SET v = 'u'"))
                .await
                .unwrap();
            assert_eq!(
                can(&mut write, &format!("DROP TABLE {table}")).await,
                Err(1142)
            );
        }
        assert_eq!(
            can(&mut write, &format!("CREATE TABLE `{database}`.w (id int)")).await,
            Err(1142)
        );
        assert_eq!(
            can(&mut read, &format!("SELECT * FROM `{decoy}`.t")).await,
            Err(1142)
        );
        cluster
            .access(&database, &writer, READ, &["%"])
            .await
            .unwrap();
        write.close().await.unwrap();
        let mut write = cluster
            .connect_as(&writer, &format!("{writer}-password"))
            .await
            .unwrap();
        assert_eq!(
            can(
                &mut write,
                &format!("INSERT INTO `{database}`.before_t (v) VALUES ('w')")
            )
            .await,
            Err(1142)
        );
        can(&mut write, &format!("SELECT * FROM `{database}`.before_t"))
            .await
            .unwrap();
        cluster
            .access(&database, &reader, Rights::NONE, &["%"])
            .await
            .unwrap();
        read.close().await.unwrap();
        let mut read = cluster
            .connect_as(&reader, &format!("{reader}-password"))
            .await
            .unwrap();
        assert_eq!(
            can(&mut read, &format!("USE `{database}`")).await,
            Err(1044)
        );
        cluster
            .access(&database, &reader, Rights::NONE, &["%"])
            .await
            .unwrap();
        can(
            &mut change,
            &format!("CREATE VIEW `{database}`.v AS SELECT 1 AS one"),
        )
        .await
        .unwrap();
        let owned = client.owned_by(server, &changer).await.unwrap();
        assert_eq!(owned.len(), 1, "{owned:?}");
        assert_eq!(owned[0].kind, "view");
        let refused = client.drop_login(server, &changer).await.unwrap_err();
        assert_eq!(refused.key(), "dbclient.error.owns");
        can(&mut change, &format!("DROP VIEW `{database}`.v"))
            .await
            .unwrap();
        for connection in [read, write, change] {
            connection.close().await.unwrap();
        }
        let grants = "SELECT COUNT(*) FROM mysql.db WHERE User = ?";
        assert_eq!(cluster.count(grants, &[&writer]).await, 1);
        assert_eq!(
            client.drop_database(server, &database, None).await.unwrap(),
            Dropped {
                existed: true,
                owner_dropped: false,
                owner_left: None
            }
        );
        assert_eq!(cluster.count(grants, &[&writer]).await, 0);
        assert_eq!(cluster.count(grants, &[&changer]).await, 0);
        for login in [&reader, &writer, &changer] {
            client.drop_login(server, login).await.unwrap();
        }
        assert!(
            !client
                .drop_database(server, &database, None)
                .await
                .unwrap()
                .existed
        );
    })
    .await;
}

#[tokio::test]
async fn rights_follow_the_list_of_client_addresses() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let database = cluster.name("hosts");
        let login = cluster.name("h");
        client.create_database(server, &database).await.unwrap();
        cluster
            .login(&login, &["%", "localhost", "10.0.0.0/8"])
            .await;
        cluster
            .access(&database, &login, READ, &["%", "localhost", "10.0.0.0/8"])
            .await
            .unwrap();
        let grants = "SELECT COUNT(*) FROM mysql.db WHERE User = ? AND Host = ?";
        assert_eq!(cluster.count(grants, &[&login, "localhost"]).await, 1);
        assert_eq!(
            cluster.count(grants, &[&login, "10.0.0.0/255.0.0.0"]).await,
            1
        );
        cluster
            .access(&database, &login, WRITE, &["%"])
            .await
            .unwrap();
        assert_eq!(cluster.count(grants, &[&login, "%"]).await, 1);
        assert_eq!(cluster.count(grants, &[&login, "localhost"]).await, 0);
        assert_eq!(
            cluster.count(grants, &[&login, "10.0.0.0/255.0.0.0"]).await,
            0
        );
        let missing = cluster
            .access(&database, &login, READ, &["192.168.1.1"])
            .await
            .unwrap_err();
        assert_eq!(missing.key(), "dbclient.error.not_found");
        let logins = client.logins(server).await.unwrap();
        let listed = logins.iter().find(|row| row.name == login).unwrap();
        assert_eq!(listed.hosts.len(), 3);
        assert!(listed.can_login && !listed.reserved);
        client.lock_login(server, &login).await.unwrap();
        let locked = cluster
            .connect_as(&login, &format!("{login}-password"))
            .await
            .unwrap_err();
        assert_eq!(number(&locked), 4151);
        let logins = client.logins(server).await.unwrap();
        assert!(
            !logins
                .iter()
                .find(|row| row.name == login)
                .unwrap()
                .can_login
        );
        client.unlock_login(server, &login).await.unwrap();
        client
            .set_password(server, &login, &Password::new("new-password-2"))
            .await
            .unwrap();
        cluster
            .connect_as(&login, "new-password-2")
            .await
            .unwrap()
            .close()
            .await
            .unwrap();
        client.drop_login(server, &login).await.unwrap();
        assert_eq!(
            cluster
                .count("SELECT COUNT(*) FROM mysql.user WHERE User = ?", &[&login])
                .await,
            0
        );
    })
    .await;
}

#[tokio::test]
async fn reserved_objects_and_privileged_accounts_are_never_changed() {
    with_cluster_alone(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let service = server.login.clone();
        let admin = cluster.name("adm");
        cluster
            .sql(&format!(
                "CREATE USER '{admin}'@'%' IDENTIFIED BY 'admin-password-1'"
            ))
            .await;
        cluster
            .sql(&format!("GRANT ALL PRIVILEGES ON *.* TO '{admin}'@'%'"))
            .await;
        let database = cluster.name("kept");
        client.create_database(server, &database).await.unwrap();
        let reserved = "dbclient.error.reserved";
        for name in ["mysql", "information_schema", "performance_schema", "sys"] {
            assert_eq!(
                client
                    .create_database(server, name)
                    .await
                    .unwrap_err()
                    .key(),
                reserved,
                "{name}"
            );
            assert_eq!(
                client
                    .drop_database(server, name, None)
                    .await
                    .unwrap_err()
                    .key(),
                reserved,
                "{name}"
            );
        }
        for name in [
            "root",
            "mysql",
            "debian-sys-maint",
            service.as_str(),
            admin.as_str(),
        ] {
            assert_eq!(
                client.lock_login(server, name).await.unwrap_err().key(),
                reserved,
                "{name}"
            );
            assert_eq!(
                client.drop_login(server, name).await.unwrap_err().key(),
                reserved,
                "{name}"
            );
            assert_eq!(
                client
                    .set_password(server, name, &Password::new("other-password-1"))
                    .await
                    .unwrap_err()
                    .key(),
                reserved,
                "{name}"
            );
            assert_eq!(
                cluster
                    .access(&database, name, READ, &["%"])
                    .await
                    .unwrap_err()
                    .key(),
                reserved,
                "{name}"
            );
        }
        let role = cluster.name("role");
        let privileged: Vec<String> = [
            "sel", "mysqlw", "repl", "binlog", "pattern", "tbl", "holder",
        ]
        .iter()
        .map(|suffix| cluster.name(suffix))
        .collect();
        for name in &privileged {
            cluster
                .sql(&format!(
                    "CREATE USER '{name}'@'%' IDENTIFIED BY 'privileged-password-1'"
                ))
                .await;
        }
        for statement in [
            format!("GRANT SELECT ON *.* TO '{}'@'%'", privileged[0]),
            format!("GRANT INSERT, UPDATE ON mysql.* TO '{}'@'%'", privileged[1]),
            format!("GRANT REPLICATION SLAVE ON *.* TO '{}'@'%'", privileged[2]),
            format!("GRANT BINLOG ADMIN ON *.* TO '{}'@'%'", privileged[3]),
            format!("GRANT SELECT ON `%`.* TO '{}'@'%'", privileged[4]),
            format!("GRANT SELECT ON mysql.user TO '{}'@'%'", privileged[5]),
            format!("CREATE ROLE '{role}'"),
            format!("GRANT '{role}' TO '{}'@'%'", privileged[6]),
        ] {
            cluster.sql(&statement).await;
        }
        let listed = client.logins(server).await.unwrap();
        for name in &privileged {
            assert!(
                listed
                    .iter()
                    .any(|login| &login.name == name && login.reserved),
                "{name}"
            );
            for refused in [
                client
                    .set_password(server, name, &Password::new("other-password-1"))
                    .await,
                client.lock_login(server, name).await,
                client.unlock_login(server, name).await,
                client.drop_login(server, name).await,
                client
                    .set_hosts(server, name, &hosts(&["%", "10.0.0.1"]))
                    .await,
            ] {
                assert_eq!(refused.unwrap_err().key(), reserved, "{name}");
            }
        }
        assert_eq!(
            client
                .drop_database(server, &database, Some("someone"))
                .await
                .unwrap_err()
                .key(),
            "dbclient.error.unsupported"
        );
        let root = NewLogin {
            name: "root".to_owned(),
            password: Password::new("x-password-1"),
            hosts: vec![any()],
        };
        assert_eq!(
            client.create_login(server, &root).await.unwrap_err().key(),
            reserved
        );
        assert_eq!(
            client
                .lock_login(server, "mariadb.sys")
                .await
                .unwrap_err()
                .key(),
            "dbclient.error.name"
        );
        assert_eq!(
            client
                .create_database(server, "MySQL")
                .await
                .unwrap_err()
                .key(),
            "dbclient.error.name"
        );
    })
    .await;
}

#[tokio::test]
async fn a_password_never_reaches_an_error_even_when_the_server_refuses_create_user() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let name = cluster.name("secret");
        cluster.login(&name, &["%"]).await;
        let again = NewLogin {
            name: name.clone(),
            password: Password::new("second-password-2"),
            hosts: vec![any()],
        };
        let exists = client.create_login(server, &again).await.unwrap_err();
        assert_eq!(exists.key(), "dbclient.error.exists");
        assert!(!format!("{exists} {exists:?} {again:?}").contains("second-password"));
        let reader = cluster.name("ro");
        cluster
            .sql(&format!(
                "CREATE USER '{reader}'@'%' IDENTIFIED BY 'reader-password-1'"
            ))
            .await;
        cluster
            .sql(&format!("GRANT SELECT ON *.* TO '{reader}'@'%'"))
            .await;
        let mut limited = server.clone();
        limited.login = reader;
        limited.password = Password::new("reader-password-1");
        let refused = NewLogin {
            name: cluster.name("refused"),
            password: Password::new("third-pass'word-3"),
            hosts: vec![any(), ClientHost::parse("localhost").unwrap()],
        };
        let denied = client.create_login(&limited, &refused).await.unwrap_err();
        assert_eq!(denied.key(), "dbclient.error.denied");
        let printed = format!("{denied} {denied:?} {:?}", denied.to_call_error());
        assert!(!printed.contains("third-pass"), "{printed}");
        assert!(printed.contains("withheld"), "{printed}");
        assert_eq!(
            cluster
                .count(
                    "SELECT COUNT(*) FROM mysql.user WHERE User = ?",
                    &[&refused.name]
                )
                .await,
            0
        );
    })
    .await;
}

async fn hosts_of(cluster: &Cluster, login: &str) -> Vec<String> {
    let mut admin = MySqlConnection::connect_with(&cluster.admin).await.unwrap();
    let hosts =
        sqlx::query_scalar("SELECT CAST(Host AS CHAR) FROM mysql.user WHERE User = ? ORDER BY 1")
            .bind(login)
            .fetch_all(&mut admin)
            .await
            .unwrap();
    admin.close().await.unwrap();
    hosts
}

fn hosts(values: &[&str]) -> Vec<ClientHost> {
    values
        .iter()
        .map(|value| ClientHost::parse(value).unwrap())
        .collect()
}

#[tokio::test]
async fn new_addresses_copy_the_password_the_lock_and_the_rights_and_old_ones_go() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let (shop, logs) = (cluster.name("shop"), cluster.name("logs"));
        let login = cluster.name("m");
        let password = format!("{login}-password");
        client.create_database(server, &shop).await.unwrap();
        client.create_database(server, &logs).await.unwrap();
        cluster
            .sql(&format!("CREATE TABLE `{shop}`.t (v int)"))
            .await;
        cluster
            .sql(&format!("CREATE TABLE `{logs}`.t (v int)"))
            .await;
        cluster.login(&login, &["localhost", "10.1.2.3"]).await;
        cluster
            .access(&shop, &login, WRITE, &["localhost", "10.1.2.3"])
            .await
            .unwrap();
        cluster
            .access(&logs, &login, READ, &["localhost", "10.1.2.3"])
            .await
            .unwrap();
        assert_eq!(
            number(&cluster.connect_as(&login, &password).await.unwrap_err()),
            1045
        );
        client
            .set_hosts(server, &login, &hosts(&["%", "localhost"]))
            .await
            .unwrap();
        assert_eq!(hosts_of(&cluster, &login).await, ["%", "localhost"]);
        let mut connection = cluster.connect_as(&login, &password).await.unwrap();
        can(
            &mut connection,
            &format!("INSERT INTO `{shop}`.t VALUES (1)"),
        )
        .await
        .unwrap();
        can(&mut connection, &format!("SELECT * FROM `{logs}`.t"))
            .await
            .unwrap();
        assert_eq!(
            can(
                &mut connection,
                &format!("INSERT INTO `{logs}`.t VALUES (1)")
            )
            .await,
            Err(1142)
        );
        connection.close().await.unwrap();
        client.lock_login(server, &login).await.unwrap();
        client
            .set_hosts(server, &login, &hosts(&["%", "localhost", "10.0.0.0/8"]))
            .await
            .unwrap();
        let locked = "SELECT COUNT(*) FROM mysql.global_priv WHERE User = ? AND Host = ? \
            AND JSON_VALUE(Priv, '$.account_locked') IN ('1', 'true')";
        assert_eq!(
            cluster.count(locked, &[&login, "10.0.0.0/255.0.0.0"]).await,
            1
        );
        let same = "SELECT COUNT(DISTINCT JSON_VALUE(Priv, '$.authentication_string')) \
            FROM mysql.global_priv WHERE User = ?";
        assert_eq!(cluster.count(same, &[&login]).await, 1);
        client
            .set_hosts(server, &login, &hosts(&["%"]))
            .await
            .unwrap();
        client.unlock_login(server, &login).await.unwrap();
        assert_eq!(hosts_of(&cluster, &login).await, ["%"]);
        cluster
            .connect_as(&login, &password)
            .await
            .unwrap()
            .close()
            .await
            .unwrap();
        let empty = client.set_hosts(server, &login, &[]).await.unwrap_err();
        assert_eq!(empty.key(), "dbclient.error.client_host");
        cluster
            .sql(&format!(
                "CREATE DEFINER = '{login}'@'%' VIEW `{shop}`.v AS SELECT 1 AS one"
            ))
            .await;
        let owns = client
            .set_hosts(server, &login, &hosts(&["localhost"]))
            .await
            .unwrap_err();
        assert_eq!(owns.key(), "dbclient.error.owns");
        cluster.sql(&format!("DROP VIEW `{shop}`.v")).await;
        cluster
            .sql(&format!("GRANT SELECT ON `{shop}`.t TO '{login}'@'%'"))
            .await;
        let table = client
            .set_hosts(server, &login, &hosts(&["%", "localhost"]))
            .await
            .unwrap_err();
        assert_eq!(table.key(), "dbclient.error.rights_left");
        cluster
            .sql(&format!("REVOKE SELECT ON `{shop}`.t FROM '{login}'@'%'"))
            .await;
        assert_eq!(hosts_of(&cluster, &login).await, ["%"]);
        drop((shop, logs));
    })
    .await;
}

#[tokio::test]
async fn copying_addresses_refuses_differing_passwords_privileged_logins_and_undoes_a_half_copy() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let shop = cluster.name("shop");
        let login = cluster.name("d");
        client.create_database(server, &shop).await.unwrap();
        cluster.login(&login, &["%", "localhost"]).await;
        cluster
            .access(&shop, &login, WRITE, &["%", "localhost"])
            .await
            .unwrap();
        cluster
            .sql(&format!(
                "ALTER USER '{login}'@'localhost' IDENTIFIED BY 'another-password-2'"
            ))
            .await;
        let mixed = client
            .set_hosts(server, &login, &hosts(&["%", "localhost", "10.0.0.1"]))
            .await
            .unwrap_err();
        assert_eq!(mixed.key(), "dbclient.error.mixed");
        assert!(!format!("{mixed} {mixed:?}").contains('*'), "{mixed}");
        client
            .set_password(server, &login, &Password::new("same-password-3"))
            .await
            .unwrap();
        let weak = cluster.name("weak");
        cluster
            .sql(&format!(
                "CREATE USER '{weak}'@'%' IDENTIFIED BY 'weak-password-1'"
            ))
            .await;
        cluster
            .sql(&format!("GRANT SELECT, CREATE USER ON *.* TO '{weak}'@'%'"))
            .await;
        let mut limited = server.clone();
        limited.login = weak;
        limited.password = Password::new("weak-password-1");
        let half = client
            .set_hosts(&limited, &login, &hosts(&["%", "localhost", "10.0.0.1"]))
            .await
            .unwrap_err();
        assert_eq!(half.key(), "dbclient.error.denied", "{half}");
        assert!(
            !format!("{half} {half:?} {:?}", half.to_call_error()).contains('*'),
            "{half}"
        );
        assert_eq!(hosts_of(&cluster, &login).await, ["%", "localhost"]);
        let reserved = "dbclient.error.reserved";
        let admin = cluster.name("adm");
        cluster
            .sql(&format!(
                "CREATE USER '{admin}'@'%' IDENTIFIED BY 'admin-password-1'"
            ))
            .await;
        cluster
            .sql(&format!("GRANT ALL PRIVILEGES ON *.* TO '{admin}'@'%'"))
            .await;
        for name in ["root", server.login.as_str(), admin.as_str()] {
            let refused = client
                .set_hosts(server, name, &hosts(&["%", "10.0.0.1"]))
                .await
                .unwrap_err();
            assert_eq!(refused.key(), reserved, "{name}");
        }
        assert_eq!(hosts_of(&cluster, &admin).await, ["%"]);
    })
    .await;
}

async fn rights_on(cluster: &Cluster, login: &str) -> i64 {
    let mut total = 0;
    for table in ["db", "tables_priv", "columns_priv", "procs_priv"] {
        total += cluster
            .count(
                &format!("SELECT COUNT(*) FROM mysql.{table} WHERE User = ?"),
                &[login],
            )
            .await;
    }
    total
}

#[tokio::test]
async fn rights_on_a_dropped_name_are_taken_back_and_no_database_is_created_under_them() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let database = cluster.name("reused");
        let old = cluster.name("old");
        client.create_database(server, &database).await.unwrap();
        cluster.login(&old, &["%"]).await;
        cluster
            .access(&database, &old, CHANGE, &["%"])
            .await
            .unwrap();
        cluster
            .sql(&format!("CREATE TABLE `{database}`.t (v int)"))
            .await;
        cluster
            .sql(&format!("CREATE PROCEDURE `{database}`.p() SELECT 1"))
            .await;
        for grant in [
            format!("GRANT SELECT ON `{database}`.t TO '{old}'@'%'"),
            format!("GRANT UPDATE (v) ON `{database}`.t TO '{old}'@'%'"),
            format!("GRANT EXECUTE ON PROCEDURE `{database}`.p TO '{old}'@'%'"),
        ] {
            cluster.sql(&grant).await;
        }
        cluster.sql(&format!("DROP DATABASE `{database}`")).await;
        assert!(rights_on(&cluster, &old).await > 0);
        let refused = client.create_database(server, &database).await.unwrap_err();
        assert_eq!(refused.key(), "dbclient.error.rights_left", "{refused}");
        assert!(refused.to_string().contains(&old), "{refused}");
        assert!(
            !client
                .drop_database(server, &database, None)
                .await
                .unwrap()
                .existed
        );
        assert_eq!(rights_on(&cluster, &old).await, 0);
        client.create_database(server, &database).await.unwrap();
        let mut connection = cluster
            .connect_as(&old, &format!("{old}-password"))
            .await
            .unwrap();
        assert_eq!(
            can(
                &mut connection,
                &format!("CREATE TABLE `{database}`.stolen (v int)")
            )
            .await,
            Err(1142)
        );
        connection.close().await.unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_password_or_a_lock_reaches_every_address_even_while_set_hosts_adds_one() {
    with_cluster(|cluster| async move {
        let cluster = Arc::new(cluster);
        let login = cluster.name("race");
        let racing = hosts(&["%", "10.0.0.1"]);
        for lock in [false, true] {
            let mut split = 0;
            for run in 0..40u64 {
                cluster.login(&login, &["%"]).await;
                let adding = {
                    let (cluster, login, racing) =
                        (Arc::clone(&cluster), login.clone(), racing.clone());
                    tokio::spawn(async move {
                        cluster
                            .client
                            .set_hosts(&cluster.server, &login, &racing)
                            .await
                    })
                };
                tokio::time::sleep(std::time::Duration::from_micros(400 * (run % 25))).await;
                let other = if lock {
                    cluster.client.lock_login(&cluster.server, &login).await
                } else {
                    cluster
                        .client
                        .set_password(&cluster.server, &login, &Password::new("raced-password-9"))
                        .await
                };
                other.unwrap();
                adding.await.unwrap().unwrap();
                let distinct = if lock {
                    "SELECT COUNT(DISTINCT COALESCE(JSON_VALUE(Priv, '$.account_locked'), '0') \
                     IN ('1', 'true')) FROM mysql.global_priv WHERE User = ?"
                } else {
                    "SELECT COUNT(DISTINCT JSON_VALUE(Priv, '$.authentication_string')) \
                     FROM mysql.global_priv WHERE User = ?"
                };
                if cluster.count(distinct, &[&login]).await != 1 {
                    split += 1;
                }
                for host in hosts_of(&cluster, &login).await {
                    cluster.sql(&format!("DROP USER '{login}'@'{host}'")).await;
                }
            }
            assert_eq!(
                split, 0,
                "lock {lock}: {split} of 40 runs left the addresses apart"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn delete_history_goes_with_the_other_rights_and_a_refused_clean_up_is_an_error_a_repeat_finishes()
 {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let database = cluster.name("hist");
        let login = cluster.name("h");
        client.create_database(server, &database).await.unwrap();
        cluster.login(&login, &["%"]).await;
        cluster
            .access(&database, &login, CHANGE, &["%"])
            .await
            .unwrap();
        cluster
            .sql(&format!(
                "GRANT DELETE HISTORY ON `{database}`.* TO '{login}'@'%'"
            ))
            .await;
        let refused = client
            .drop_database(server, &database, None)
            .await
            .unwrap_err();
        assert_eq!(refused.key(), "dbclient.error.denied", "{refused}");
        assert_eq!(
            client
                .create_database(server, &database)
                .await
                .unwrap_err()
                .key(),
            "dbclient.error.rights_left"
        );
        cluster
            .sql(&format!(
                "GRANT DELETE HISTORY ON *.* TO '{}'@'%'",
                server.login
            ))
            .await;
        let finished = client.drop_database(server, &database, None).await.unwrap();
        assert!(!finished.existed);
        assert_eq!(rights_on(&cluster, &login).await, 0);
        client.create_database(server, &database).await.unwrap();
        cluster
            .access(&database, &login, CHANGE, &["%"])
            .await
            .unwrap();
        cluster
            .sql(&format!(
                "GRANT DELETE HISTORY ON `{}`.* TO '{login}'@'%'",
                database.replace('_', "\\_")
            ))
            .await;
        cluster
            .access(&database, &login, READ, &["%"])
            .await
            .unwrap();
        let history = "SELECT COUNT(*) FROM mysql.db WHERE User = ? AND Delete_history_priv = 'Y'";
        assert_eq!(cluster.count(history, &[&login]).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_right_the_client_does_not_know_by_name_is_counted_taken_back_and_never_lost_in_a_copy() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let database = cluster.name("routines");
        let escaped = database.replace('_', "\\_");
        let (lone, all) = (cluster.name("lone"), cluster.name("all"));
        cluster.login(&lone, &["%"]).await;
        cluster.login(&all, &["%"]).await;
        cluster
            .sql(&format!(
                "GRANT SHOW CREATE ROUTINE ON `{escaped}`.* TO '{lone}'@'%'"
            ))
            .await;
        let refused = client.create_database(server, &database).await.unwrap_err();
        assert_eq!(refused.key(), "dbclient.error.rights_left", "{refused}");
        assert!(refused.to_string().contains(&lone), "{refused}");
        let copy = client
            .set_hosts(server, &lone, &hosts(&["%", "10.0.0.1"]))
            .await
            .unwrap_err();
        assert_eq!(copy.key(), "dbclient.error.rights_left", "{copy}");
        assert!(copy.to_string().contains("SHOW CREATE ROUTINE"), "{copy}");
        assert_eq!(hosts_of(&cluster, &lone).await, ["%"]);
        cluster
            .sql(&format!(
                "GRANT SHOW CREATE ROUTINE, DELETE HISTORY ON *.* TO '{}'@'%'",
                server.login
            ))
            .await;
        assert!(
            !client
                .drop_database(server, &database, None)
                .await
                .unwrap()
                .existed
        );
        assert_eq!(rights_on(&cluster, &lone).await, 0);
        client.create_database(server, &database).await.unwrap();
        cluster
            .sql(&format!("GRANT ALL ON `{escaped}`.* TO '{all}'@'%'"))
            .await;
        assert!(
            client
                .drop_database(server, &database, None)
                .await
                .unwrap()
                .existed
        );
        assert_eq!(rights_on(&cluster, &all).await, 0);
        client.create_database(server, &database).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_raw_name_that_also_covers_another_database_is_left_on_a_drop_and_named() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let database = cluster.name("a_b");
        let sibling = cluster.name("a-b");
        let old = cluster.name("raw");
        cluster.login(&old, &["%"]).await;
        client.create_database(server, &database).await.unwrap();
        cluster.sql(&format!("CREATE DATABASE `{sibling}`")).await;
        cluster
            .sql(&format!("GRANT SELECT ON `{database}`.* TO '{old}'@'%'"))
            .await;
        let left = client
            .drop_database(server, &database, None)
            .await
            .unwrap_err();
        assert_eq!(left.key(), "dbclient.error.rights_left", "{left}");
        assert!(left.to_string().contains(&old), "{left}");
        let raw = "SELECT COUNT(*) FROM mysql.db WHERE User = ? AND Db = ?";
        assert_eq!(cluster.count(raw, &[&old, &database]).await, 1);
        cluster.sql(&format!("DROP DATABASE `{sibling}`")).await;
        let finished = client.drop_database(server, &database, None).await.unwrap();
        assert!(!finished.existed);
        assert_eq!(cluster.count(raw, &[&old, &database]).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_copy_of_the_addresses_refuses_settings_it_would_lose_and_names_them() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let login = cluster.name("opt");
        cluster.login(&login, &["%"]).await;
        for (set, setting, reset) in [
            ("REQUIRE SSL", "REQUIRE SSL", "REQUIRE NONE"),
            (
                "WITH MAX_USER_CONNECTIONS 1",
                "MAX_USER_CONNECTIONS",
                "WITH MAX_USER_CONNECTIONS 0",
            ),
            (
                "WITH MAX_QUERIES_PER_HOUR 100",
                "MAX_QUERIES_PER_HOUR",
                "WITH MAX_QUERIES_PER_HOUR 0",
            ),
            (
                "PASSWORD EXPIRE INTERVAL 30 DAY",
                "PASSWORD EXPIRE INTERVAL",
                "PASSWORD EXPIRE DEFAULT",
            ),
            (
                "PASSWORD EXPIRE",
                "PASSWORD EXPIRE",
                "IDENTIFIED BY 'opt-password-2'",
            ),
        ] {
            cluster
                .sql(&format!("ALTER USER '{login}'@'%' {set}"))
                .await;
            let refused = client
                .set_hosts(server, &login, &hosts(&["%", "10.0.0.1"]))
                .await
                .unwrap_err();
            assert_eq!(refused.key(), "dbclient.error.unsupported", "{set}");
            assert!(refused.to_string().contains(setting), "{set}: {refused}");
            assert_eq!(hosts_of(&cluster, &login).await, ["%"]);
            cluster
                .sql(&format!("ALTER USER '{login}'@'%' {reset}"))
                .await;
        }
        client
            .set_hosts(server, &login, &hosts(&["%", "10.0.0.1"]))
            .await
            .unwrap();
        assert_eq!(hosts_of(&cluster, &login).await, ["%", "10.0.0.1"]);
    })
    .await;
}

#[tokio::test]
async fn a_long_value_from_the_server_is_clipped_in_the_list_of_logins() {
    with_cluster(|cluster| async move {
        let login = cluster.name("long");
        let host = format!("{}.example.org", "a".repeat(230));
        cluster
            .sql(&format!(
                "CREATE USER '{login}'@'{host}' IDENTIFIED BY 'long-password-1'"
            ))
            .await;
        let listed = cluster.client.logins(&cluster.server).await.unwrap();
        let row = listed.iter().find(|row| row.name == login).unwrap();
        assert_eq!(row.hosts.len(), 1);
        assert_eq!(row.hosts[0].chars().count(), 201);
        assert!(row.hosts[0].ends_with('…'));
    })
    .await;
}

#[tokio::test]
async fn a_password_reaches_the_server_log_only_as_a_hash_unless_the_server_checks_passwords() {
    with_cluster_alone(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let login = cluster.name("log");
        let checked = cluster.name("chk");
        cluster.sql("SET GLOBAL log_output = 'TABLE'").await;
        cluster.sql("TRUNCATE mysql.general_log").await;
        cluster.sql("SET GLOBAL general_log = 1").await;
        client
            .create_login(
                server,
                &NewLogin {
                    name: login.clone(),
                    password: Password::new("Logged-Pass-1x!"),
                    hosts: hosts(&["%", "localhost", "10.0.0.1"]),
                },
            )
            .await
            .unwrap();
        client
            .set_password(server, &login, &Password::new("Second-Pass-2y!"))
            .await
            .unwrap();
        cluster
            .connect_as(&login, "Second-Pass-2y!")
            .await
            .unwrap()
            .close()
            .await
            .unwrap();
        cluster.sql("INSTALL SONAME 'simple_password_check'").await;
        let created = client
            .create_login(
                server,
                &NewLogin {
                    name: checked.clone(),
                    password: Password::new("Checked-Pass-3z!"),
                    hosts: hosts(&["%"]),
                },
            )
            .await;
        let weak = client
            .set_password(server, &checked, &Password::new("weak"))
            .await;
        cluster
            .sql("UNINSTALL SONAME 'simple_password_check'")
            .await;
        cluster.sql("SET GLOBAL general_log = 0").await;
        created.unwrap();
        assert!(weak.is_err());
        let logged = "SELECT COUNT(*) FROM mysql.general_log \
            WHERE INSTR(CONVERT(argument USING utf8mb4), ?) > 0";
        let plain = cluster.count(logged, &["Logged-Pass"]).await
            + cluster.count(logged, &["Second-Pass"]).await;
        let creates = cluster
            .count(logged, &[&format!("CREATE USER '{login}'")])
            .await;
        let fallback = cluster.count(logged, &["Checked-Pass"]).await;
        cluster.sql("TRUNCATE mysql.general_log").await;
        cluster.sql("SET GLOBAL log_output = 'FILE'").await;
        assert_eq!(plain, 0);
        assert_eq!(creates, 1);
        assert_eq!(fallback, 1);
        let same = "SELECT COUNT(DISTINCT JSON_VALUE(Priv, '$.authentication_string')) \
            FROM mysql.global_priv WHERE User = ?";
        assert_eq!(cluster.count(same, &[&login]).await, 1);
        assert_eq!(hosts_of(&cluster, &login).await.len(), 3);
    })
    .await;
}
