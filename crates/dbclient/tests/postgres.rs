use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use keel_dbclient::MODULE;
use keel_dbclient::api::{
    Access, DbClient, Dropped, NewLogin, Password, Rights, Server, ServerKind, Tls,
};
use keel_sdk::futures::FutureExt;
use keel_sdk::futures::future::join_all;
use keel_sdk::prelude::*;
use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{Connection, Executor};

#[path = "postgres/dump.rs"]
mod dump;
#[path = "postgres/restore.rs"]
mod restore;

static NEXT: AtomicUsize = AtomicUsize::new(0);

const VARIABLE: &str = "KEEL_TEST_DATABASE_URL";
const SERVICE_PASSWORD: &str = "service-password-1";
const CHURNERS: usize = 3;
const CHURNS: usize = 25;
const READERS: usize = 3;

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
    admin: PgConnectOptions,
    server: Server,
    prefix: String,
    client: Arc<dyn DbClient>,
}

impl Cluster {
    fn name(&self, suffix: &str) -> String {
        format!("{}_{suffix}", self.prefix)
    }

    async fn admin(&self) -> PgConnection {
        PgConnection::connect_with(&self.admin)
            .await
            .expect("the superuser connects")
    }

    async fn sql(&self, sql: &str) {
        let mut admin = self.admin().await;
        admin.execute(sql).await.expect(sql);
        admin.close().await.expect("the superuser disconnects");
    }

    async fn login(&self, name: &str, password: &str) {
        self.client
            .create_login(
                &self.server,
                &NewLogin {
                    name: name.to_owned(),
                    password: Password::new(password),
                    hosts: Vec::new(),
                },
            )
            .await
            .expect("the login is created");
    }

    async fn access(&self, database: &str, login: &str, rights: Rights) -> Result<()> {
        self.client
            .set_access(
                &self.server,
                &Access {
                    database: database.to_owned(),
                    login: login.to_owned(),
                    rights,
                    hosts: Vec::new(),
                },
            )
            .await
    }

    async fn connect_as(
        &self,
        login: &str,
        password: &str,
        database: &str,
    ) -> std::result::Result<PgConnection, sqlx::Error> {
        let options = self
            .admin
            .clone()
            .username(login)
            .password(password)
            .database(database);
        PgConnection::connect_with(&options).await
    }

    async fn version(&self) -> i32 {
        let mut admin = self.admin().await;
        sqlx::query_scalar("SELECT current_setting('server_version_num')::int")
            .fetch_one(&mut admin)
            .await
            .expect("the version is read")
    }
}

fn provided<T: ?Sized + Send + Sync + 'static>() -> Arc<T> {
    let mut registrar = Registrar::new(MODULE.id);
    (MODULE.init)(&mut registrar).expect("init registers");
    registrar
        .into_registrations()
        .expect("the registrations are valid")
        .provides
        .get::<T>()
        .expect("the module provides the service")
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
    let url = std::env::var(VARIABLE)
        .unwrap_or_else(|_| panic!("{VARIABLE} names a Postgres superuser for these tests"));
    let admin = PgConnectOptions::from_str(&url).expect("the test URL parses");
    let prefix = prefix();
    let service = format!("{prefix}_svc");
    let mut connection = PgConnection::connect_with(&admin)
        .await
        .expect("the superuser connects");
    connection
        .execute(
            format!(
                "CREATE ROLE {service} LOGIN CREATEDB CREATEROLE PASSWORD '{SERVICE_PASSWORD}'"
            )
            .as_str(),
        )
        .await
        .expect("the service role is created");
    connection
        .execute(format!("GRANT pg_read_all_stats TO {service}").as_str())
        .await
        .expect("the service role reads statistics");
    let cluster = Cluster {
        server: Server {
            kind: ServerKind::Postgresql,
            host: admin.get_host().to_owned(),
            port: admin.get_port(),
            socket: None,
            login: service,
            password: Password::new(SERVICE_PASSWORD),
            maintenance_db: "postgres".to_owned(),
            tls: Tls::Off,
        },
        admin,
        prefix: prefix.clone(),
        client: provided::<dyn DbClient>(),
    };
    let outcome = AssertUnwindSafe(test(cluster)).catch_unwind().await;
    let leftovers = clean(&mut connection, &prefix).await;
    connection.close().await.expect("the superuser disconnects");
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    assert!(leftovers.is_empty(), "left on the server: {leftovers:?}");
}

async fn clean(connection: &mut PgConnection, prefix: &str) -> Vec<String> {
    let pattern = format!("{prefix}%");
    let mut leftovers = Vec::new();
    let databases: Vec<String> =
        sqlx::query_scalar("SELECT datname::text FROM pg_database WHERE datname LIKE $1")
            .bind(&pattern)
            .fetch_all(&mut *connection)
            .await
            .expect("the databases are listed");
    for database in databases {
        let drop = format!("DROP DATABASE \"{database}\" WITH (FORCE)");
        if connection.execute(drop.as_str()).await.is_err() {
            leftovers.push(database);
        }
    }
    let roles: Vec<String> = sqlx::query_scalar(
        "SELECT rolname::text FROM pg_roles WHERE rolname LIKE $1 \
        OR rolname LIKE 'keel\\_restore\\_' || $1 ORDER BY rolname LIKE '%\\_svc'",
    )
    .bind(&pattern)
    .fetch_all(&mut *connection)
    .await
    .expect("the roles are listed");
    for role in roles {
        let drop = format!("DROP ROLE \"{role}\"");
        if connection.execute(drop.as_str()).await.is_err() {
            leftovers.push(role);
        }
    }
    leftovers
}

fn state(error: &sqlx::Error) -> String {
    match error {
        sqlx::Error::Database(database) => database.code().unwrap_or_default().into_owned(),
        other => format!("{other}"),
    }
}

async fn can(connection: &mut PgConnection, sql: &str) -> std::result::Result<(), String> {
    connection
        .execute(sql)
        .await
        .map(drop)
        .map_err(|error| state(&error))
}

#[tokio::test]
async fn probe_reports_the_version_the_login_and_its_rights() {
    with_cluster(|cluster| async move {
        let probe = cluster.client.probe(&cluster.server).await.unwrap();
        assert!(probe.supported);
        assert!(probe.major >= 14);
        assert_eq!(probe.minimum, "PostgreSQL 14");
        assert_eq!(probe.login, cluster.server.login);
        assert!(probe.create_databases && probe.create_logins && !probe.superuser);
        assert_eq!(probe.public_schema_open, probe.major < 15);
        let mut wrong = cluster.server.clone();
        wrong.password = Password::new("wrong-password-77");
        let error = cluster.client.probe(&wrong).await.unwrap_err();
        assert_eq!(error.key(), "dbclient.error.auth");
        assert!(!format!("{error} {error:?}").contains("wrong-password-77"));
    })
    .await;
}

#[tokio::test]
async fn read_write_and_change_reach_old_and_new_tables_and_a_cleared_flag_leaves_both() {
    with_cluster(|cluster| async move {
        let fifteen = cluster.version().await >= 150_000;
        let client = &cluster.client;
        let server = &cluster.server;
        let database = cluster.name("shop");
        let owner = format!("{database}_owner");
        let (reader, writer, changer) = (cluster.name("r"), cluster.name("w"), cluster.name("c"));
        client.create_database(server, &database).await.unwrap();
        let listed = client.databases(server).await.unwrap();
        let row = listed.iter().find(|row| row.name == database).unwrap();
        assert_eq!(row.owner.as_deref(), Some(owner.as_str()));
        assert!(!row.reserved && row.accepts_connections && row.size_bytes.is_some());
        assert!(
            listed
                .iter()
                .any(|row| row.name == "template1" && row.reserved)
        );
        let sizes = client.sizes(server).await.unwrap();
        assert!(
            sizes
                .iter()
                .any(|size| size.database == database && size.bytes > 0)
        );
        for login in [&reader, &writer, &changer] {
            cluster.login(login, &format!("{login}-password")).await;
        }
        cluster.access(&database, &changer, CHANGE).await.unwrap();
        let mut change = cluster
            .connect_as(&changer, &format!("{changer}-password"), &database)
            .await
            .unwrap();
        can(
            &mut change,
            "CREATE TABLE before_t (id serial PRIMARY KEY, v text)",
        )
        .await
        .unwrap();
        let table_owner: String = sqlx::query_scalar(
            "SELECT tableowner::text FROM pg_tables WHERE tablename = 'before_t'",
        )
        .fetch_one(&mut change)
        .await
        .unwrap();
        assert_eq!(table_owner, owner);
        cluster.access(&database, &reader, READ).await.unwrap();
        cluster.access(&database, &writer, WRITE).await.unwrap();
        cluster.access(&database, &writer, WRITE).await.unwrap();
        can(
            &mut change,
            "CREATE TABLE after_t (id serial PRIMARY KEY, v text)",
        )
        .await
        .unwrap();
        let mut read = cluster
            .connect_as(&reader, &format!("{reader}-password"), &database)
            .await
            .unwrap();
        let mut write = cluster
            .connect_as(&writer, &format!("{writer}-password"), &database)
            .await
            .unwrap();
        for table in ["before_t", "after_t"] {
            can(&mut read, &format!("SELECT * FROM {table}"))
                .await
                .unwrap();
            assert_eq!(
                can(&mut read, &format!("INSERT INTO {table} (v) VALUES ('r')")).await,
                Err("42501".to_owned())
            );
            can(&mut write, &format!("INSERT INTO {table} (v) VALUES ('w')"))
                .await
                .unwrap();
            can(&mut write, &format!("UPDATE {table} SET v = 'u'"))
                .await
                .unwrap();
            can(&mut write, &format!("DELETE FROM {table}"))
                .await
                .unwrap();
            assert_eq!(
                can(&mut write, &format!("DROP TABLE {table}")).await,
                Err("42501".to_owned())
            );
        }
        if fifteen {
            assert_eq!(
                can(&mut write, "CREATE TABLE writer_t (id int)").await,
                Err("42501".to_owned())
            );
        }
        cluster.access(&database, &writer, READ).await.unwrap();
        can(
            &mut change,
            "CREATE TABLE later_t (id serial PRIMARY KEY, v text)",
        )
        .await
        .unwrap();
        for table in ["before_t", "after_t", "later_t"] {
            can(&mut write, &format!("SELECT * FROM {table}"))
                .await
                .unwrap();
            assert_eq!(
                can(&mut write, &format!("INSERT INTO {table} (v) VALUES ('w')")).await,
                Err("42501".to_owned())
            );
        }
        cluster
            .access(&database, &reader, Rights::NONE)
            .await
            .unwrap();
        let refused = cluster
            .connect_as(&reader, &format!("{reader}-password"), &database)
            .await
            .unwrap_err();
        assert_eq!(state(&refused), "42501");
        cluster.access(&database, &changer, WRITE).await.unwrap();
        change.close().await.unwrap();
        let mut change = cluster
            .connect_as(&changer, &format!("{changer}-password"), &database)
            .await
            .unwrap();
        let current: String = sqlx::query_scalar("SELECT current_user::text")
            .fetch_one(&mut change)
            .await
            .unwrap();
        assert_eq!(current, changer);
        assert_eq!(
            can(&mut change, "DROP TABLE before_t").await,
            Err("42501".to_owned())
        );
        can(&mut change, "INSERT INTO before_t (v) VALUES ('c')")
            .await
            .unwrap();
        for connection in [read, write, change] {
            connection.close().await.unwrap();
        }
        let logins = client.logins(server).await.unwrap();
        assert!(
            logins
                .iter()
                .any(|login| login.name == writer && login.can_login && !login.reserved)
        );
        assert!(
            logins
                .iter()
                .any(|login| login.name == cluster.server.login && login.reserved)
        );
        let left = client.drop_login(server, &writer).await.unwrap_err();
        assert_eq!(left.key(), "dbclient.error.rights_left");
        assert!(left.to_string().contains(&database), "{left}");
        for login in [&writer, &changer] {
            client
                .revoke_access(server, &database, login)
                .await
                .unwrap();
        }
        for login in [&reader, &writer, &changer] {
            client.drop_login(server, login).await.unwrap();
        }
        assert_eq!(
            client
                .drop_database(server, &database, Some(&owner))
                .await
                .unwrap(),
            Dropped {
                existed: true,
                owner_dropped: true,
                owner_left: None
            }
        );
        assert!(
            !client
                .logins(server)
                .await
                .unwrap()
                .iter()
                .any(|login| login.name == owner)
        );
        assert_eq!(
            client
                .drop_database(server, &database, Some(&owner))
                .await
                .unwrap(),
            Dropped {
                existed: false,
                owner_dropped: false,
                owner_left: None
            }
        );
    })
    .await;
}

#[tokio::test]
async fn change_is_refused_on_a_database_a_login_owns_and_other_rights_need_its_role() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let (owner, other) = (cluster.name("owner"), cluster.name("other"));
        let adopted = cluster.name("adopted");
        cluster.login(&owner, "owner-password-1").await;
        cluster.login(&other, "other-password-1").await;
        cluster
            .sql(&format!("CREATE DATABASE {adopted} OWNER {owner}"))
            .await;
        let change = cluster.access(&adopted, &other, CHANGE).await.unwrap_err();
        assert_eq!(change.key(), "dbclient.error.owner");
        let own = cluster.access(&adopted, &owner, READ).await.unwrap_err();
        assert_eq!(own.key(), "dbclient.error.owner");
        let read = cluster.access(&adopted, &other, READ).await.unwrap_err();
        assert_eq!(read.key(), "dbclient.error.denied");
        let owned = client.owned_by(server, &owner).await.unwrap();
        assert!(
            owned.iter().any(|item| item.kind == "database"
                && item.database.as_deref() == Some(adopted.as_str()))
        );
        let refused = client.drop_login(server, &owner).await.unwrap_err();
        assert_eq!(refused.key(), "dbclient.error.owns");
        assert!(refused.to_string().contains(&adopted), "{refused}");
        assert!(client.owned_by(server, &other).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn reserved_objects_privileged_roles_and_owner_roles_are_never_changed() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let service = cluster.server.login.clone();
        let superuser = cluster.name("su");
        cluster
            .sql(&format!("CREATE ROLE {superuser} SUPERUSER LOGIN"))
            .await;
        let database = cluster.name("kept");
        client.create_database(server, &database).await.unwrap();
        let owner = format!("{database}_owner");
        let reserved = "dbclient.error.reserved";
        for name in ["postgres", "template0", "template1", "keel", "pg_shop"] {
            assert_eq!(
                client
                    .create_database(server, name)
                    .await
                    .unwrap_err()
                    .key(),
                reserved,
                "{name}"
            );
        }
        for name in ["postgres", "template1", "keel"] {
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
        for name in ["pg_monitor", "postgres", "keel", service.as_str()] {
            let login = NewLogin {
                name: name.to_owned(),
                password: Password::new("some-password-1"),
                hosts: Vec::new(),
            };
            assert_eq!(
                client.create_login(server, &login).await.unwrap_err().key(),
                reserved,
                "{name}"
            );
            assert_eq!(
                client.drop_login(server, name).await.unwrap_err().key(),
                reserved,
                "{name}"
            );
        }
        for name in [superuser.as_str(), owner.as_str(), service.as_str()] {
            assert_eq!(
                client.lock_login(server, name).await.unwrap_err().key(),
                reserved,
                "{name}"
            );
            assert_eq!(
                client.unlock_login(server, name).await.unwrap_err().key(),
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
                client.drop_login(server, name).await.unwrap_err().key(),
                reserved,
                "{name}"
            );
            assert_eq!(
                cluster
                    .access(&database, name, READ)
                    .await
                    .unwrap_err()
                    .key(),
                reserved,
                "{name}"
            );
        }
        assert_eq!(
            cluster
                .access("postgres", &superuser, READ)
                .await
                .unwrap_err()
                .key(),
            reserved
        );
        assert_eq!(
            client
                .create_database(server, "Shop")
                .await
                .unwrap_err()
                .key(),
            "dbclient.error.name"
        );
        assert_eq!(
            client.drop_login(server, "a;b").await.unwrap_err().key(),
            "dbclient.error.name"
        );
        let privileged: Vec<String> = ["cr", "db", "bypass", "repl", "member", "indirect", "root"]
            .iter()
            .map(|suffix| cluster.name(suffix))
            .collect();
        let middle = cluster.name("mid");
        let superuser = cluster.name("super");
        for statement in [
            format!("CREATE ROLE {} LOGIN CREATEROLE", privileged[0]),
            format!("CREATE ROLE {} LOGIN CREATEDB", privileged[1]),
            format!("CREATE ROLE {} LOGIN BYPASSRLS", privileged[2]),
            format!("CREATE ROLE {} LOGIN REPLICATION", privileged[3]),
            format!("CREATE ROLE {} LOGIN", privileged[4]),
            format!("GRANT pg_read_all_data TO {}", privileged[4]),
            format!("CREATE ROLE {middle} NOLOGIN"),
            format!("GRANT pg_monitor TO {middle}"),
            format!("CREATE ROLE {} LOGIN", privileged[5]),
            format!("GRANT {middle} TO {}", privileged[5]),
            format!("CREATE ROLE {superuser} NOLOGIN SUPERUSER"),
            format!("CREATE ROLE {} LOGIN", privileged[6]),
            format!("GRANT {superuser} TO {}", privileged[6]),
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
            ] {
                assert_eq!(refused.unwrap_err().key(), reserved, "{name}");
            }
        }
        let mut admin = cluster.admin().await;
        let can_login: bool =
            sqlx::query_scalar("SELECT rolcanlogin FROM pg_roles WHERE rolname = $1")
                .bind(&owner)
                .fetch_one(&mut admin)
                .await
                .unwrap();
        assert!(!can_login);
        admin.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_password_never_reaches_an_error_even_when_the_server_refuses_the_statement() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let name = cluster.name("secret");
        cluster.login(&name, "first-password-1").await;
        let again = NewLogin {
            name: name.clone(),
            password: Password::new("second-password-2"),
            hosts: Vec::new(),
        };
        let exists = client.create_login(server, &again).await.unwrap_err();
        assert_eq!(exists.key(), "dbclient.error.exists");
        assert!(!format!("{exists} {exists:?} {again:?}").contains("second-password"));
        cluster
            .sql(&format!("ALTER ROLE {} NOCREATEROLE", server.login))
            .await;
        let refused = NewLogin {
            name: cluster.name("refused"),
            password: Password::new("third-password-3"),
            hosts: Vec::new(),
        };
        let denied = client.create_login(server, &refused).await.unwrap_err();
        cluster
            .sql(&format!("ALTER ROLE {} CREATEROLE", server.login))
            .await;
        assert_eq!(denied.key(), "dbclient.error.denied");
        let printed = format!("{denied} {denied:?} {:?}", denied.to_call_error());
        assert!(!printed.contains("third-password"), "{printed}");
        assert!(printed.contains("withheld"), "{printed}");
        let connection = cluster
            .connect_as(&name, "first-password-1", "postgres")
            .await
            .unwrap();
        let stored: Option<String> =
            sqlx::query_scalar("SELECT rolpassword FROM pg_authid WHERE rolname = $1")
                .bind(&name)
                .fetch_one(&mut cluster.admin().await)
                .await
                .unwrap();
        assert!(stored.unwrap().starts_with("SCRAM-SHA-256$4096:"));
        client
            .set_password(server, &name, &Password::new("fourth-password-4"))
            .await
            .unwrap();
        connection.close().await.unwrap();
        cluster
            .connect_as(&name, "fourth-password-4", "postgres")
            .await
            .unwrap()
            .close()
            .await
            .unwrap();
        client.lock_login(server, &name).await.unwrap();
        assert_eq!(
            state(
                &cluster
                    .connect_as(&name, "fourth-password-4", "postgres")
                    .await
                    .unwrap_err()
            ),
            "28000"
        );
        client.unlock_login(server, &name).await.unwrap();
        cluster
            .connect_as(&name, "fourth-password-4", "postgres")
            .await
            .unwrap()
            .close()
            .await
            .unwrap();
    })
    .await;
}

async fn scalar_bool(cluster: &Cluster, sql: &str, binds: &[&str]) -> bool {
    let mut admin = cluster.admin().await;
    let mut query = sqlx::query_scalar(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    let value = query.fetch_one(&mut admin).await.expect(sql);
    admin.close().await.expect("the superuser disconnects");
    value
}

#[tokio::test]
async fn settings_the_owner_puts_on_a_database_do_not_bend_the_session_of_the_panel() {
    with_cluster(|cluster| async move {
        let database = cluster.name("bent");
        let owner = format!("{database}_owner");
        let (changer, reader) = (cluster.name("c"), cluster.name("r"));
        cluster
            .client
            .create_database(&cluster.server, &database)
            .await
            .unwrap();
        cluster.login(&changer, "changer-password-1").await;
        cluster.login(&reader, "reader-password-1").await;
        cluster.access(&database, &changer, CHANGE).await.unwrap();
        let mut change = cluster
            .connect_as(&changer, "changer-password-1", &database)
            .await
            .unwrap();
        for setting in [
            format!("ALTER DATABASE \"{database}\" SET role = '{owner}'"),
            format!("ALTER DATABASE \"{database}\" SET default_transaction_read_only = on"),
            format!(
                "ALTER DATABASE \"{database}\" SET default_transaction_isolation = 'serializable'"
            ),
            format!("ALTER DATABASE \"{database}\" SET exit_on_error = on"),
            format!("ALTER DATABASE \"{database}\" SET search_path = 'evil'"),
        ] {
            can(&mut change, &setting).await.unwrap();
        }
        change.close().await.unwrap();
        cluster.access(&database, &reader, READ).await.unwrap();
        cluster.access(&database, &changer, WRITE).await.unwrap();
        let member = "SELECT pg_has_role($1, $2, 'MEMBER')";
        assert!(!scalar_bool(&cluster, member, &[&changer, &owner]).await);
        cluster
            .access(&database, &reader, Rights::NONE)
            .await
            .unwrap();
        cluster
            .access(&database, &changer, Rights::NONE)
            .await
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_create_goes_on_only_from_its_own_mark_and_set_access_seals_a_database_again() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let database = cluster.name("seal");
        let owner = format!("{database}_owner");
        let stranger = cluster.name("s");
        cluster.login(&stranger, "stranger-password-1").await;
        let mark = format!(
            "COMMENT ON ROLE \"{owner}\" IS 'keel-dbclient is creating the database {database}'"
        );
        cluster
            .sql(&format!("CREATE ROLE \"{owner}\" NOLOGIN"))
            .await;
        let unmarked = client.create_database(server, &database).await.unwrap_err();
        assert_eq!(unmarked.key(), "dbclient.error.exists", "{unmarked}");
        cluster.sql(&format!("ALTER ROLE \"{owner}\" LOGIN")).await;
        cluster.sql(&mark).await;
        let signs_in = client.create_database(server, &database).await.unwrap_err();
        assert_eq!(signs_in.key(), "dbclient.error.exists", "{signs_in}");
        cluster.sql(&format!("DROP ROLE \"{owner}\"")).await;
        client.create_database(server, &database).await.unwrap();
        let unmarked =
            "SELECT shobj_description(oid, 'pg_authid') IS NULL FROM pg_roles WHERE rolname = $1";
        assert!(scalar_bool(&cluster, unmarked, &[&owner]).await);
        cluster
            .sql(&format!(
                "ALTER DATABASE \"{database}\" ALLOW_CONNECTIONS false"
            ))
            .await;
        let closed = client.create_database(server, &database).await.unwrap_err();
        assert_eq!(closed.key(), "dbclient.error.exists", "{closed}");
        let allowed = "SELECT datallowconn FROM pg_database WHERE datname = $1";
        assert!(!scalar_bool(&cluster, allowed, &[&database]).await);
        cluster
            .sql(&format!(
                "ALTER DATABASE \"{database}\" ALLOW_CONNECTIONS true"
            ))
            .await;
        cluster
            .sql(&format!("GRANT ALL ON DATABASE \"{database}\" TO PUBLIC"))
            .await;
        let open = "SELECT has_database_privilege($1, $2, 'CONNECT')";
        assert!(scalar_bool(&cluster, open, &[&stranger, &database]).await);
        let reader = cluster.name("r");
        cluster.login(&reader, "reader-password-1").await;
        cluster.access(&database, &reader, READ).await.unwrap();
        assert!(!scalar_bool(&cluster, open, &[&stranger, &database]).await);
        let again = client.create_database(server, &database).await.unwrap_err();
        assert_eq!(again.key(), "dbclient.error.exists");
        cluster
            .access(&database, &reader, Rights::NONE)
            .await
            .unwrap();
        cluster.sql(&format!("DROP DATABASE \"{database}\"")).await;
        assert_eq!(
            client
                .drop_database(server, &database, Some(&owner))
                .await
                .unwrap(),
            Dropped {
                existed: false,
                owner_dropped: true,
                owner_left: None
            }
        );
        let other = cluster.name("other");
        client.create_database(server, &database).await.unwrap();
        cluster
            .sql(&format!("CREATE DATABASE \"{other}\" OWNER \"{owner}\""))
            .await;
        let kept = client
            .drop_database(server, &database, Some(&owner))
            .await
            .unwrap();
        assert!(kept.existed && !kept.owner_dropped, "{kept:?}");
        let reason = kept.owner_left.unwrap();
        assert!(reason.contains(&other), "{reason}");
        cluster.sql(&format!("DROP DATABASE \"{other}\"")).await;
        let finished = client
            .drop_database(server, &database, Some(&owner))
            .await
            .unwrap();
        assert!(!finished.existed && finished.owner_dropped, "{finished:?}");
    })
    .await;
}

#[tokio::test]
async fn lowering_the_rights_takes_back_every_right_the_owner_gave_on_the_objects() {
    with_cluster(|cluster| async move {
        let database = cluster.name("lower");
        let login = cluster.name("l");
        cluster
            .client
            .create_database(&cluster.server, &database)
            .await
            .unwrap();
        cluster.login(&login, "lowered-password-1").await;
        cluster.access(&database, &login, CHANGE).await.unwrap();
        let mut change = cluster
            .connect_as(&login, "lowered-password-1", &database)
            .await
            .unwrap();
        for statement in [
            "CREATE TABLE kept (id int PRIMARY KEY)".to_owned(),
            format!("GRANT TRIGGER, REFERENCES ON kept TO \"{login}\""),
        ] {
            can(&mut change, &statement).await.unwrap();
        }
        change.close().await.unwrap();
        let mut inside = PgConnection::connect_with(&cluster.admin.clone().database(&database))
            .await
            .unwrap();
        for (rights, held) in [
            (WRITE, [false, false, true, true]),
            (READ, [false, false, false, true]),
        ] {
            cluster.access(&database, &login, rights).await.unwrap();
            let now: (bool, bool, bool, bool) = sqlx::query_as(
                "SELECT has_table_privilege($1, 'public.kept', 'TRIGGER'), \
                 has_table_privilege($1, 'public.kept', 'REFERENCES'), \
                 has_table_privilege($1, 'public.kept', 'INSERT'), \
                 has_table_privilege($1, 'public.kept', 'SELECT')",
            )
            .bind(&login)
            .fetch_one(&mut inside)
            .await
            .unwrap();
            assert_eq!(<[bool; 4]>::from(now), held, "{rights:?}");
        }
        inside.close().await.unwrap();
        cluster
            .access(&database, &login, Rights::NONE)
            .await
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn global_default_privileges_given_by_a_changer_are_taken_back_with_the_rights() {
    with_cluster(|cluster| async move {
        let database = cluster.name("defaults");
        let owner = format!("{database}_owner");
        let (changer, reader) = (cluster.name("c"), cluster.name("r"));
        cluster.client.create_database(&cluster.server, &database).await.unwrap();
        cluster.login(&changer, "changer-password-1").await;
        cluster.login(&reader, "reader-password-1").await;
        cluster.access(&database, &changer, CHANGE).await.unwrap();
        cluster.access(&database, &reader, READ).await.unwrap();
        let mut change = cluster
            .connect_as(&changer, "changer-password-1", &database)
            .await
            .unwrap();
        for statement in [
            format!("ALTER DEFAULT PRIVILEGES FOR ROLE \"{owner}\" GRANT ALL ON TABLES TO \"{reader}\""),
            format!("ALTER DEFAULT PRIVILEGES FOR ROLE \"{owner}\" GRANT ALL ON SEQUENCES TO \"{reader}\""),
            format!("ALTER DEFAULT PRIVILEGES FOR ROLE \"{owner}\" GRANT CREATE ON SCHEMAS TO \"{reader}\""),
        ] {
            can(&mut change, &statement).await.unwrap();
        }
        cluster.access(&database, &reader, READ).await.unwrap();
        can(&mut change, "CREATE TABLE later_t (id int)").await.unwrap();
        let mut read = cluster
            .connect_as(&reader, "reader-password-1", &database)
            .await
            .unwrap();
        assert_eq!(
            can(&mut read, "INSERT INTO later_t VALUES (1)").await,
            Err("42501".to_owned())
        );
        read.close().await.unwrap();
        change.close().await.unwrap();
        cluster
            .access(&database, &reader, Rights::NONE)
            .await
            .unwrap();
        cluster
            .access(&database, &changer, Rights::NONE)
            .await
            .unwrap();
        cluster.client.drop_login(&cluster.server, &reader).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_session_of_another_login_makes_a_drop_busy_and_a_wrong_owner_or_hosts_are_refused() {
    with_cluster(|cluster| async move {
        let client = &cluster.client;
        let server = &cluster.server;
        let database = cluster.name("held");
        let owner = format!("{database}_owner");
        let reader = cluster.name("r");
        client.create_database(server, &database).await.unwrap();
        cluster.login(&reader, "reader-password-1").await;
        cluster.access(&database, &reader, READ).await.unwrap();
        for expected in [None, Some(reader.as_str()), Some("postgres")] {
            let wrong = client
                .drop_database(server, &database, expected)
                .await
                .unwrap_err();
            assert_eq!(wrong.key(), "dbclient.error.owner", "{expected:?}");
        }
        let session = cluster
            .connect_as(&reader, "reader-password-1", &database)
            .await
            .unwrap();
        let busy = client
            .drop_database(server, &database, Some(&owner))
            .await
            .unwrap_err();
        assert_eq!(busy.key(), "dbclient.error.busy", "{busy}");
        session.close().await.unwrap();
        let hosts = vec![keel_dbclient::api::ClientHost::parse("%").unwrap()];
        let login = NewLogin {
            name: cluster.name("h"),
            password: Password::new("hosted-password-1"),
            hosts: hosts.clone(),
        };
        let refused = client.create_login(server, &login).await.unwrap_err();
        assert_eq!(refused.key(), "dbclient.error.unsupported");
        let access = Access {
            database: database.clone(),
            login: reader.clone(),
            rights: READ,
            hosts,
        };
        let refused = client.set_access(server, &access).await.unwrap_err();
        assert_eq!(refused.key(), "dbclient.error.unsupported");
        cluster
            .access(&database, &reader, Rights::NONE)
            .await
            .unwrap();
        assert!(
            client
                .drop_database(server, &database, Some(&owner))
                .await
                .unwrap()
                .existed
        );
    })
    .await;
}

#[tokio::test]
async fn a_login_tells_whether_it_is_a_member_and_whether_the_service_may_alter_it() {
    with_cluster(|cluster| async move {
        let service = &cluster.server.login;
        let [plain, granted, member, group, shop, owner] =
            ["plain", "granted", "inside", "group", "shop", "shop_owner"]
                .map(|suffix| cluster.name(suffix));
        for statement in [
            format!("CREATE ROLE {plain} LOGIN"),
            format!("GRANT {plain} TO {service}"),
            format!("CREATE ROLE {granted} LOGIN"),
            format!("GRANT {granted} TO {service} WITH ADMIN OPTION"),
            format!("CREATE ROLE {group} NOLOGIN"),
            format!("CREATE ROLE {member} LOGIN"),
            format!("GRANT {group} TO {member}"),
            format!("CREATE ROLE {owner} LOGIN"),
            format!("CREATE DATABASE {shop} OWNER {owner}"),
        ] {
            cluster.sql(&statement).await;
        }
        let bound = cluster.version().await >= 160_000;
        let listed = cluster.client.logins(&cluster.server).await.unwrap();
        for (name, inside, alterable) in [
            (&plain, false, !bound),
            (&granted, false, true),
            (&member, true, !bound),
        ] {
            let login = listed.iter().find(|login| &login.name == name).unwrap();
            assert_eq!(
                (login.member, login.alterable),
                (Some(inside), Some(alterable)),
                "{name}"
            );
            let locked = cluster.client.lock_login(&cluster.server, name).await;
            assert_eq!(locked.is_ok(), alterable, "{name} {locked:?}");
        }
        let kept: Vec<&str> = listed
            .iter()
            .filter(|login| login.name.starts_with(&cluster.prefix) && login.reserved)
            .map(|login| login.name.as_str())
            .collect();
        assert_eq!(
            kept,
            [owner.as_str(), service],
            "the owner role of a database is reserved with LOGIN too"
        );
    })
    .await;
}

#[tokio::test]
async fn databases_dropped_by_others_during_a_listing_do_not_fail_it() {
    with_cluster(|cluster| async move {
        let cluster = &cluster;
        let churners = AtomicUsize::new(CHURNERS);
        let churn = join_all((0..CHURNERS).map(|churner| {
            let churners = &churners;
            async move {
                let mut admin = cluster.admin().await;
                let name = cluster.name(&format!("gone{churner}"));
                for _ in 0..CHURNS {
                    for sql in [
                        format!("CREATE DATABASE {name}"),
                        format!("DROP DATABASE {name}"),
                    ] {
                        admin.execute(sql.as_str()).await.expect(&sql);
                    }
                }
                admin.close().await.expect("the superuser disconnects");
                churners.fetch_sub(1, Ordering::Relaxed);
            }
        }));
        let read = join_all((0..READERS).map(|_| async {
            let (mut calls, mut failures) = (0, Vec::new());
            while churners.load(Ordering::Relaxed) > 0 {
                let listed = cluster.client.databases(&cluster.server).await;
                let sizes = cluster.client.sizes(&cluster.server).await;
                calls += 2;
                failures.extend(listed.err().map(|failure| failure.to_string()));
                failures.extend(sizes.err().map(|failure| failure.to_string()));
            }
            (calls, failures)
        }));
        let (_, read) = tokio::join!(churn, read);
        for (calls, failures) in read {
            assert!(calls > 0 && failures.is_empty(), "{calls}: {failures:?}");
        }
    })
    .await;
}
