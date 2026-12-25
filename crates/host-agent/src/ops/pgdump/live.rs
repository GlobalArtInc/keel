use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::net::TcpListener;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use super::{Dump, Import, dump, import};
use crate::ops::{Call, parse};
use crate::policy::Policy;
use crate::protocol::{ERROR_EXEC_FAILED, Failure};
use crate::stub::write_tool;

const BINARIES: &str = "KEEL_TEST_POSTGRESQL_BIN";
const ROOT: &str = "keel-panel-pg";
const LEFT: &str = "SELECT count(*) FROM (SELECT datname FROM pg_database UNION ALL SELECT rolname FROM pg_roles) n(name) WHERE name LIKE 'keel.%'";

struct Live {
    dir: tempfile::TempDir,
    bin: PathBuf,
    policy: Policy,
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
        Self { dir, bin, policy }
    }

    fn sql(&self, user: &str, database: &str, sql: &str) -> Result<String, String> {
        let port = super::port(&self.dir.path().join("run")).unwrap();
        ran(
            &self.bin.join("psql"),
            &[
                "-XAtq".to_owned(),
                "--set=ON_ERROR_STOP=1".to_owned(),
                format!("--host={}/run", self.dir.path().display()),
                format!("--port={port}"),
                format!("--username={user}"),
                format!("--dbname={database}"),
                format!("--command={sql}"),
            ],
        )
    }

    fn call<T>(&self, run: impl FnOnce(&Call<'_>) -> T) -> T {
        let compiled = BTreeMap::new();
        run(&Call {
            policy: &self.policy,
            admitted: std::fs::metadata(self.dir.path()).unwrap().uid(),
            templates: Path::new("/nonexistent"),
            compiled: &compiled,
            product: self.policy.product("panel").unwrap(),
            naming: self.policy.naming("panel").unwrap(),
            product_id: "panel",
        })
    }

    fn dump(&self) {
        let args: Dump = parse(&json!({
            "database": "shop",
            "dest": { "root": "dumps", "name": "keel-panel-1.dump" },
        }))
        .unwrap();
        self.call(|call| dump(call, args)).unwrap();
    }

    fn import(&self) -> Result<Value, Failure> {
        let args: Import = parse(&json!({
            "database": "shop",
            "source": { "root": "dumps", "name": "keel-panel-1.dump" },
            "access": [{ "login": "app", "write": true }, { "login": "reader", "write": false }],
        }))
        .unwrap();
        self.call(|call| import(call, args))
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
        live.sql(ROOT, "postgres", sql).unwrap();
    }
    let app = |sql: &str| live.sql("app", "shop", sql);
    let reader = |sql: &str| live.sql("reader", "shop", sql);
    app("CREATE TABLE goods (id int PRIMARY KEY); INSERT INTO goods VALUES (1), (2); CREATE SCHEMA crm; CREATE TABLE crm.leads (id int); CREATE EXTENSION pg_trgm").unwrap();
    live.dump();

    app("CREATE TABLE later (id int REFERENCES goods); DELETE FROM goods").unwrap();
    live.import().unwrap();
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
    assert_eq!(live.sql(ROOT, "postgres", LEFT).unwrap(), "0");

    live.sql(
        ROOT,
        "shop",
        "CREATE FUNCTION evil() RETURNS int LANGUAGE internal AS 'pg_backend_pid'",
    )
    .unwrap();
    live.dump();
    app("INSERT INTO goods VALUES (3)").unwrap();
    let failure = live.import().unwrap_err();
    assert_eq!(failure.key, ERROR_EXEC_FAILED, "{}", failure.detail);
    assert!(
        failure.detail.contains("permission denied"),
        "{}",
        failure.detail
    );
    assert_eq!(app("SELECT count(*) FROM goods").unwrap(), "3");
    assert_eq!(live.sql(ROOT, "postgres", LEFT).unwrap(), "0");
}
