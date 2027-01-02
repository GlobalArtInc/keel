use std::ffi::OsStr;
use std::net::TcpListener;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::script::Staging;
use super::{Cluster, swept};
use crate::ops::{Context, answered};
use crate::policy::Policy;
use crate::protocol::{ERROR_BUSY, ERROR_EXEC_FAILED, Failure};
use crate::stub::write_tool;

const BINARIES: &str = "KEEL_TEST_POSTGRESQL_BIN";
const ROOT: &str = "keel-panel-pg";
const LEFT: &str = "SELECT count(*) FROM (SELECT datname FROM pg_database UNION ALL SELECT rolname FROM pg_roles) n(name) WHERE name LIKE 'keel.%'";

struct Live {
    dir: tempfile::TempDir,
    bin: PathBuf,
    context: Arc<Context>,
}

fn ran<S: AsRef<OsStr>>(program: &Path, args: &[S]) -> Result<String, String> {
    let output = Command::new(program).args(args).output().unwrap();
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

impl Live {
    fn start() -> Self {
        let bin = std::env::var_os(BINARIES)
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                panic!("{BINARIES} names the directory of the PostgreSQL 17 binaries")
            });
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().display().to_string();
        for sub in ["dumps", "run"] {
            std::fs::create_dir(dir.path().join(sub)).unwrap();
        }
        write_tool(
            &dir.path().join("setpriv"),
            "#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
        );
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let data = format!("--pgdata={root}/data");
        ran(
            &bin.join("initdb"),
            &[
                data.as_str(),
                "--username=keel-panel-pg",
                "--auth-local=trust",
                "--auth-host=scram-sha-256",
                "--encoding=UTF8",
                "--locale=C",
            ],
        )
        .unwrap();
        ran(
            &bin.join("pg_ctl"),
            &[
                data.as_str(),
                "--wait",
                &format!("--log={root}/server.log"),
                &format!("--options=-k {root}/run -p {port} -c listen_addresses=127.0.0.1"),
                "start",
            ],
        )
        .unwrap();
        let policy = Policy::parse(&format!(
            "policy:\n  file_roots: {{ dumps: {root}/dumps }}\n  software: {{ allow: [postgresql] }}\n  products:\n    panel: {{ drop_in_prefix: keel-panel- }}\n  tools: {{ setpriv: {root}/setpriv, postgresql_bin: {bin}, postgresql_socket: {root}/run }}\n",
            bin = bin.display()
        ))
        .unwrap();
        let uid = std::fs::metadata(dir.path()).unwrap().uid();
        Self {
            dir,
            bin,
            context: Arc::new(Context::new(policy, uid, PathBuf::from("/nonexistent"))),
        }
    }

    fn session(&self, user: &str, database: &str, sql: &str) -> [String; 7] {
        let port = super::port(&self.dir.path().join("run")).unwrap();
        [
            "-XAtq".to_owned(),
            "--set=ON_ERROR_STOP=1".to_owned(),
            format!("--host={}/run", self.dir.path().display()),
            format!("--port={port}"),
            format!("--username={user}"),
            format!("--dbname={database}"),
            format!("--command={sql}"),
        ]
    }

    fn sql(&self, user: &str, database: &str, sql: &str) -> Result<String, String> {
        ran(&self.bin.join("psql"), &self.session(user, database, sql))
    }

    fn root(&self, sql: &str) -> String {
        self.sql(ROOT, "postgres", sql).unwrap()
    }

    fn shop(&self) {
        for sql in [
            "CREATE ROLE shop_owner NOLOGIN",
            "CREATE ROLE app LOGIN",
            "CREATE ROLE reader LOGIN",
            "CREATE DATABASE shop OWNER shop_owner TEMPLATE template0 ENCODING 'UTF8'",
            "REVOKE ALL ON DATABASE shop FROM PUBLIC",
            "GRANT CONNECT, TEMPORARY ON DATABASE shop TO app, reader",
            "ALTER DATABASE shop CONNECTION LIMIT 40",
            "GRANT shop_owner TO app WITH INHERIT TRUE, SET TRUE",
            "ALTER ROLE app IN DATABASE shop SET role = 'shop_owner'",
        ] {
            self.root(sql);
        }
    }

    fn run(&self, op: &str, args: Value) -> Result<Value, Failure> {
        let request = serde_json::from_value(json!({
            "id": 1,
            "op": op,
            "actor": { "login": "alice", "level": "user" },
            "request_id": "req-1",
            "product": "panel",
            "args": args,
        }))
        .unwrap();
        answered(&self.context, &request).map(|returned| returned.data)
    }

    fn dump(&self) -> u64 {
        self.run(
            "host.postgres.dump",
            json!({
                "database": "shop",
                "dest": { "root": "dumps", "name": "keel-panel-1.dump" },
            }),
        )
        .unwrap()["size"]
            .as_u64()
            .unwrap()
    }

    fn import(&self, size: u64) -> Result<Value, Failure> {
        self.run(
            "host.postgres.import",
            json!({
                "database": "shop",
                "source": { "root": "dumps", "name": "keel-panel-1.dump" },
                "size": size,
                "access": [{ "login": "app", "write": true }, { "login": "reader", "write": false }],
            }),
        )
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let data = format!("--pgdata={}/data", self.dir.path().display());
        if let Err(error) = ran(
            &self.bin.join("pg_ctl"),
            &[data.as_str(), "--mode=immediate", "stop"],
        ) {
            eprintln!("the test cluster was not stopped: {error}");
        }
    }
}

#[test]
#[ignore = "needs the PostgreSQL 17 binaries in KEEL_TEST_POSTGRESQL_BIN"]
fn a_live_cluster_gets_the_dumped_state_back_and_gives_a_dump_no_superuser() {
    let live = Live::start();
    live.shop();
    let app = |sql: &str| live.sql("app", "shop", sql);
    let reader = |sql: &str| live.sql("reader", "shop", sql);
    app("CREATE TABLE goods (id int PRIMARY KEY); INSERT INTO goods VALUES (1), (2); CREATE SCHEMA crm; CREATE TABLE crm.leads (id int); CREATE EXTENSION pg_trgm").unwrap();
    let size = live.dump();
    assert!(size > 1024 * 1024, "{size}");

    app("CREATE TABLE later (id int REFERENCES goods); DELETE FROM goods").unwrap();
    live.import(size).unwrap();
    assert_eq!(app("SELECT count(*) FROM goods").unwrap(), "2");
    assert_eq!(app("SELECT to_regclass('later') IS NULL").unwrap(), "t");
    assert_eq!(app("SELECT current_user").unwrap(), "shop_owner");
    assert_eq!(
        app("SELECT string_agg(DISTINCT pg_get_userbyid(relowner)::text, ',') FROM pg_class WHERE relname IN ('goods', 'leads')").unwrap(),
        "shop_owner"
    );
    assert_eq!(
        app("SELECT datconnlimit FROM pg_database WHERE datname = 'shop'").unwrap(),
        "40"
    );
    app("CREATE TABLE fresh (id int)").unwrap();
    reader("SELECT * FROM goods, crm.leads, fresh").unwrap();
    assert!(reader("INSERT INTO goods VALUES (3)").is_err());
    assert_eq!(live.root(LEFT), "0");

    live.sql(
        ROOT,
        "shop",
        "CREATE FUNCTION evil() RETURNS int LANGUAGE internal AS 'pg_backend_pid'",
    )
    .unwrap();
    live.dump();
    app("INSERT INTO goods VALUES (3)").unwrap();
    let failure = live.import(size).unwrap_err();
    assert_eq!(failure.key, ERROR_EXEC_FAILED, "{}", failure.detail);
    assert!(
        failure.detail.contains("permission denied"),
        "{}",
        failure.detail
    );
    assert_eq!(app("SELECT count(*) FROM goods").unwrap(), "3");
    assert_eq!(live.root(LEFT), "0");
}

#[test]
#[ignore = "needs the PostgreSQL 17 binaries in KEEL_TEST_POSTGRESQL_BIN"]
fn a_live_cluster_keeps_a_neighbour_out_of_a_restore_and_disarms_a_role_it_holds_on_to() {
    let live = Live::start();
    live.shop();
    for sql in [
        "CREATE ROLE neighbour LOGIN",
        "CREATE DATABASE other OWNER neighbour",
    ] {
        live.root(sql);
    }
    live.sql("app", "shop", "CREATE TABLE goods (id int)")
        .unwrap();
    live.sql("neighbour", "other", "CREATE TABLE bait (id int)")
        .unwrap();
    let size = live.dump();

    let cluster = Cluster::open(&live.context.policy, Instant::now()).unwrap();
    let held = cluster.held("shop").unwrap();
    let staging = Staging::new("shop", held.oid, "0011223344556677", "secret".to_owned());
    let keeper = |script: &str| cluster.keeper(script, None, None).unwrap();
    let name = staging.name();
    let script = staging.create(Duration::from_secs(3600));
    let (made, opened) = script.split_once("BEGIN;").unwrap();
    keeper(made);
    let early = live.sql("neighbour", name, "SELECT 1").unwrap_err();
    assert!(
        early.contains("not currently accepting connections"),
        "{early}"
    );
    assert_eq!(
        live.root(&format!("SELECT rolvaliduntil BETWEEN now() + interval '55 minutes' AND now() + interval '1 hour' FROM pg_roles WHERE rolname = '{name}'")),
        "t"
    );
    keeper(&format!("BEGIN;{opened}"));
    let late = live.sql("neighbour", name, "SELECT 1").unwrap_err();
    assert!(late.contains("permission denied for database"), "{late}");

    live.sql(
        "neighbour",
        "other",
        &format!("GRANT SELECT ON bait TO \"{name}\""),
    )
    .unwrap();
    live.sql(name, name, "ALTER ROLE CURRENT_USER PASSWORD 'known'")
        .unwrap();
    let stale = Staging::new(
        "shop",
        held.oid + 1,
        "0011223344556677",
        "secret".to_owned(),
    );
    let mistaken = cluster.keeper(&stale.swap(), None, None).unwrap_err();
    assert!(
        mistaken.detail.contains("another one than when"),
        "{}",
        mistaken.detail
    );
    keeper(&staging.swap());
    cluster.sweep("shop");
    assert_eq!(
        live.root("SELECT datname FROM pg_database WHERE datname LIKE 'keel.%'"),
        ""
    );
    assert_eq!(
        live.root(&format!("SELECT rolcanlogin, rolpassword IS NULL, (SELECT count(*) FROM pg_auth_members m WHERE m.member = r.oid) FROM pg_authid r WHERE rolname = '{name}'")),
        "f|t|0"
    );
    let signed = live.sql(name, "postgres", "SELECT 1").unwrap_err();
    assert!(signed.contains("not permitted to log in"), "{signed}");

    live.root("REVOKE ALL ON DATABASE shop FROM reader");
    live.import(size).unwrap();
    assert_eq!(live.root(LEFT), "1");
    assert_eq!(
        live.sql(ROOT, "shop", "SELECT has_table_privilege('app', 'goods', 'SELECT'), has_table_privilege('reader', 'goods', 'SELECT')").unwrap(),
        "t|f"
    );
    live.sql(
        "neighbour",
        "other",
        &format!("REVOKE SELECT ON bait FROM \"{name}\""),
    )
    .unwrap();
    live.dump();
    assert_eq!(live.root(LEFT), "0");
}

#[test]
#[ignore = "needs the PostgreSQL 17 binaries in KEEL_TEST_POSTGRESQL_BIN"]
fn a_live_cluster_loses_what_an_interrupted_restore_left_once_an_agent_starts() {
    let live = Live::start();
    live.shop();
    let cluster = Cluster::open(&live.context.policy, Instant::now()).unwrap();
    let held = cluster.held("shop").unwrap();
    for (database, mark) in [("shop", "0011223344556677"), ("gone", "8899aabbccddeeff")] {
        let staging = Staging::new(database, held.oid, mark, "secret".to_owned());
        let script = staging
            .create(Duration::from_secs(3600))
            .replace("gone_owner", "shop_owner");
        cluster.keeper(&script, None, None).unwrap();
    }
    live.root("CREATE DATABASE \"keel.notes\"");
    assert_eq!(live.root(LEFT), "5");
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(swept(&live.context))
        .unwrap();
    assert_eq!(
        live.root("SELECT string_agg(datname::text, ' ' ORDER BY datname) FROM pg_database WHERE datname LIKE 'keel.%' OR datname = 'shop'"),
        "keel.notes shop"
    );
    assert_eq!(live.root(LEFT), "1");
}

#[test]
#[ignore = "needs the PostgreSQL 17 binaries in KEEL_TEST_POSTGRESQL_BIN"]
fn a_live_cluster_gives_up_on_a_database_another_session_keeps_locked() {
    let live = Live::start();
    live.shop();
    live.sql("app", "shop", "CREATE TABLE goods (id int)")
        .unwrap();
    let size = live.dump();
    live.sql("app", "shop", "INSERT INTO goods VALUES (1)")
        .unwrap();
    let mut holder = Command::new(live.bin.join("psql"))
        .args(live.session(
            "app",
            "postgres",
            "BEGIN; COMMENT ON DATABASE shop IS 'held'; SELECT pg_sleep(600)",
        ))
        .spawn()
        .unwrap();
    let patience = Instant::now() + Duration::from_secs(20);
    while live.root("SELECT count(*) FROM pg_stat_activity WHERE wait_event = 'PgSleep'") != "1" {
        assert!(Instant::now() < patience, "the lock was not taken");
        thread::sleep(Duration::from_millis(100));
    }

    let outcome = live.import(size);
    holder.kill().unwrap();
    holder.wait().unwrap();
    let failure = outcome.unwrap_err();
    assert_eq!(failure.key, ERROR_BUSY, "{}", failure.detail);
    assert_eq!(
        live.sql("app", "shop", "SELECT count(*) FROM goods")
            .unwrap(),
        "1"
    );
    assert_eq!(live.root(LEFT), "0");
}
