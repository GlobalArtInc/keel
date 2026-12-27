use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use super::{Call, Statement, exec_held};
use crate::policy::Policy;
use crate::protocol::{ERROR_EXISTS, ERROR_NOT_FOUND, ERROR_POLICY, Failure};

const CLIENT_DIR: &str = "KEEL_TEST_MARIADB";
const ALICE: &str = "s3cr'et\\//x";

struct Live {
    bin: PathBuf,
    dir: tempfile::TempDir,
}

impl Live {
    fn new() -> Self {
        let bin = std::env::var_os(CLIENT_DIR)
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                panic!("{CLIENT_DIR} names a directory with the wrappers mariadb and mariadb-dump")
            });
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("dumps")).unwrap();
        Self { bin, dir }
    }

    fn policy(&self, names: &str) -> Policy {
        Policy::parse(&format!(
            "policy:\n  uid_range: {{ from: 100000, to: 100009 }}\n  file_roots: {{ dumps: {root}/dumps }}\n  exec_allow: [{{ mariadb: [{bin}/mariadb, --batch] }}, {{ mariadb-dump: [{bin}/mariadb-dump, --single-transaction] }}]\n  products:\n    panel: {{ user_prefix: hp_, drop_in_prefix: keel-panel-{names} }}\n",
            root = self.dir.path().display(),
            bin = self.bin.display()
        ))
        .unwrap()
    }

    fn run(&self, policy: &Policy, args: Value) -> Result<Value, Failure> {
        let compiled = BTreeMap::new();
        let call = Call {
            policy,
            admitted: std::fs::metadata(self.dir.path()).unwrap().uid(),
            templates: Path::new("/nonexistent"),
            compiled: &compiled,
            product: policy.product("panel").unwrap(),
            naming: policy.naming("panel").unwrap(),
            product_id: "panel",
            jobs: &crate::ops::jobs::Table::default(),
        };
        let statement: Statement = serde_json::from_value(args).unwrap();
        exec_held(&call, statement)
    }

    fn client(&self, login: &[&str], sql: &str) -> Result<String, String> {
        let output = Command::new(self.bin.join("mariadb"))
            .args(login)
            .args(["--batch", "--raw", "--skip-column-names", "-e", sql])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if output.status.success() {
            Ok(text)
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    }

    fn root(&self, sql: &str) -> String {
        self.client(&[], sql)
            .unwrap_or_else(|error| panic!("{sql}: {error}"))
    }

    fn alice(&self, password: &str, sql: &str) -> Result<String, String> {
        self.client(&["--user=alice", &format!("--password={password}")], sql)
    }
}

fn refused(answer: Result<Value, Failure>, key: &str, what: &str) {
    match answer {
        Err(failure) => assert_eq!(failure.key, key, "{what}: {}", failure.detail),
        Ok(value) => panic!("{what} was not refused: {value}"),
    }
}

#[test]
#[ignore = "needs a MariaDB client wrapper in KEEL_TEST_MARIADB"]
fn a_live_mariadb_keeps_the_journal_and_refuses_what_the_agent_did_not_make() {
    let live = Live::new();
    live.root("DROP DATABASE IF EXISTS keel_agent; DROP DATABASE IF EXISTS my_shop; DROP DATABASE IF EXISTS admin_db; DROP DATABASE IF EXISTS hp_old_db; DROP DATABASE IF EXISTS hp_late; DROP DATABASE IF EXISTS hp_s1; DROP DATABASE IF EXISTS shared_db; DROP USER IF EXISTS 'alice'@'localhost', 'alice'@'%', 'alice'@'10.0.0.0/255.255.255.0', 'alice'@'192.168.0.1', 'admin'@'localhost', 'hp_old_app'@'localhost', 'hp_su_app'@'localhost', 'hp_s1_app'@'localhost';");
    live.root("CREATE DATABASE hp_old_db; CREATE USER 'hp_old_app'@'localhost' IDENTIFIED BY 'old'; GRANT USAGE ON *.* TO 'hp_old_app'@'localhost' WITH GRANT OPTION; CREATE USER 'hp_su_app'@'localhost' IDENTIFIED BY 'su'; GRANT RELOAD ON *.* TO 'hp_su_app'@'localhost'; CREATE DATABASE admin_db; CREATE TABLE admin_db.t (a INT); CREATE USER 'admin'@'localhost' IDENTIFIED BY 'adm'; GRANT ALL ON admin_db.* TO 'admin'@'localhost';");
    let bare = live.policy(", names: bare");
    let strict = live.policy("");

    let listed = live
        .run(&bare, json!({ "statement": "database.list" }))
        .unwrap();
    assert_eq!(
        listed["databases"],
        json!([{ "name": "hp_old_db", "bytes": 0, "present": true }])
    );
    assert_eq!(
        listed["unassigned"],
        json!([{ "name": "admin_db", "bytes": 16384 }])
    );
    live.root("CREATE DATABASE hp_late;");
    let listed = live
        .run(&bare, json!({ "statement": "user.list" }))
        .unwrap();
    assert_eq!(
        listed,
        json!({ "users": [{ "name": "hp_old_app", "hosts": [{ "host": "localhost", "present": true }] }] })
    );
    let listed = live
        .run(&bare, json!({ "statement": "database.list" }))
        .unwrap();
    assert_eq!(
        listed["unassigned"].as_array().unwrap().len(),
        2,
        "{listed}"
    );
    assert_eq!(
        live.root("SELECT COUNT(*) FROM keel_agent.seeded; SELECT COUNT(*) FROM keel_agent.owned;"),
        "1\n2"
    );

    live.run(
        &bare,
        json!({ "statement": "database.create", "database": "my_shop" }),
    )
    .unwrap();
    for name in ["my_shop", "admin_db", "hp_late"] {
        refused(
            live.run(
                &bare,
                json!({ "statement": "database.create", "database": name }),
            ),
            ERROR_EXISTS,
            name,
        );
    }
    live.run(&bare, json!({ "statement": "user.create", "user": "alice", "password": ALICE, "hosts": ["localhost", "10.0.0.0/255.255.255.0"] })).unwrap();
    for name in ["alice", "admin"] {
        refused(
            live.run(
                &bare,
                json!({ "statement": "user.create", "user": name, "password": "x" }),
            ),
            ERROR_EXISTS,
            name,
        );
    }

    let set = |read: bool, write: bool, change: bool, hosts: &[&str]| {
        live.run(&bare, json!({ "statement": "privileges.set", "user": "alice", "database": "my_shop", "read": read, "write": write, "change": change, "hosts": hosts }))
    };
    let both = ["localhost", "10.0.0.0/255.255.255.0"];
    set(true, false, false, &both).unwrap();
    assert_eq!(
        live.alice(ALICE, "SHOW DATABASES").unwrap(),
        "information_schema\nmy_shop"
    );
    assert!(live.alice(ALICE, "SELECT * FROM keel_agent.owned").is_err());
    assert!(live.alice(ALICE, "INSERT INTO keel_agent.owned (kind, name, host, product) VALUES ('database', 'admin_db', '', 'panel')").is_err());
    assert!(live.alice(ALICE, "SELECT * FROM admin_db.t").is_err());
    assert!(live.alice(ALICE, "CREATE TABLE my_shop.t (a INT)").is_err());
    for (flags, granted) in [
        (
            (true, true, true),
            "GRANT SELECT, INSERT, UPDATE, DELETE, CREATE, DROP, REFERENCES, INDEX, ALTER, CREATE TEMPORARY TABLES, LOCK TABLES, EXECUTE, CREATE VIEW, SHOW VIEW, CREATE ROUTINE, ALTER ROUTINE, EVENT, TRIGGER ON `my\\_shop`.* TO `alice`@`localhost`",
        ),
        (
            (false, true, false),
            "GRANT INSERT, UPDATE, DELETE, CREATE TEMPORARY TABLES, LOCK TABLES, EXECUTE ON `my\\_shop`.* TO `alice`@`localhost`",
        ),
        (
            (false, false, true),
            "GRANT CREATE, DROP, REFERENCES, INDEX, ALTER, CREATE VIEW, CREATE ROUTINE, ALTER ROUTINE, EVENT, TRIGGER ON `my\\_shop`.* TO `alice`@`localhost`",
        ),
        (
            (true, false, false),
            "GRANT SELECT, SHOW VIEW ON `my\\_shop`.* TO `alice`@`localhost`",
        ),
    ] {
        set(flags.0, flags.1, flags.2, &both).unwrap();
        let grants = live.root("SHOW GRANTS FOR 'alice'@'localhost'; SHOW GRANTS FOR 'alice'@'10.0.0.0/255.255.255.0';");
        assert_eq!(
            grants
                .lines()
                .filter(|line| line.contains("`my\\_shop`"))
                .collect::<Vec<_>>(),
            [
                granted.to_owned(),
                granted.replace("`localhost`", "`10.0.0.0/255.255.255.0`")
            ],
            "{flags:?}"
        );
    }
    live.root("GRANT SELECT ON `my\\_shop`.* TO 'alice'@'localhost' WITH GRANT OPTION;");
    set(false, false, false, &both).unwrap();
    assert_eq!(
        live.root("SELECT COUNT(*) FROM mysql.db WHERE User = 'alice'"),
        "0"
    );

    set(true, false, false, &["localhost"]).unwrap();
    assert_eq!(
        live.root("SELECT Host FROM mysql.global_priv WHERE User = 'alice'"),
        "localhost"
    );
    live.run(&bare, json!({ "statement": "user.lock", "user": "alice" }))
        .unwrap();
    assert!(live.alice(ALICE, "SELECT 1").is_err());
    for (setting, refused) in [
        ("REQUIRE SSL", "REQUIRE SSL"),
        (
            "REQUIRE NONE WITH MAX_USER_CONNECTIONS 5",
            "MAX_USER_CONNECTIONS",
        ),
    ] {
        live.root(&format!("ALTER USER 'alice'@'localhost' {setting};"));
        let failure = set(true, false, false, &["localhost", "%"]).unwrap_err();
        assert_eq!(
            (failure.key.as_str(), failure.detail.as_str()),
            (
                ERROR_POLICY,
                format!(
                    "the login alice has {refused}, which the agent does not copy to a new address"
                )
                .as_str()
            )
        );
    }
    live.root("ALTER USER 'alice'@'localhost' WITH MAX_USER_CONNECTIONS 0;");
    set(true, false, false, &["localhost", "%"]).unwrap();
    assert_eq!(live.root("SELECT COUNT(DISTINCT JSON_VALUE(Priv, '$.authentication_string')), SUM(JSON_VALUE(Priv, '$.account_locked') IN ('1', 'true')) FROM mysql.global_priv WHERE User = 'alice'"), "1\t2");
    live.run(
        &bare,
        json!({ "statement": "user.unlock", "user": "alice" }),
    )
    .unwrap();
    live.run(
        &bare,
        json!({ "statement": "user.password", "user": "alice", "password": "n3w'pass" }),
    )
    .unwrap();
    assert!(live.alice(ALICE, "SELECT 1").is_err());
    assert_eq!(
        live.alice("n3w'pass", "SELECT CURRENT_USER()").unwrap(),
        "alice@localhost"
    );
    assert_eq!(live.root("SELECT COUNT(DISTINCT JSON_VALUE(Priv, '$.authentication_string')) FROM mysql.global_priv WHERE User = 'alice'"), "1");
    assert_eq!(
        live.run(&bare, json!({ "statement": "user.list" }))
            .unwrap()["users"][0],
        json!({ "name": "alice", "hosts": [{ "host": "%", "present": true }, { "host": "localhost", "present": true }] })
    );

    live.root("CREATE DATABASE shared_db; INSERT INTO keel_agent.owned (kind, name, host, product) VALUES ('database', 'shared_db', '', 'other'); GRANT SELECT ON `stale`.* TO 'admin'@'localhost';");
    for (what, args) in [
        (
            "a database not in the journal",
            json!({ "statement": "privileges.set", "user": "alice", "database": "admin_db", "read": true, "write": false, "change": false, "hosts": ["localhost"] }),
        ),
        (
            "a login not in the journal",
            json!({ "statement": "privileges.set", "user": "admin", "database": "my_shop", "read": true, "write": false, "change": false, "hosts": ["localhost"] }),
        ),
        (
            "a database of another product",
            json!({ "statement": "privileges.set", "user": "alice", "database": "shared_db", "read": true, "write": false, "change": false, "hosts": ["localhost"] }),
        ),
        (
            "grant to a login not in the journal",
            json!({ "statement": "grant", "user": "admin", "database": "my_shop" }),
        ),
        (
            "revoke on a database not in the journal",
            json!({ "statement": "revoke", "user": "alice", "database": "admin_db" }),
        ),
        (
            "drop of a database not in the journal",
            json!({ "statement": "database.drop", "database": "admin_db" }),
        ),
        (
            "drop of a later database under the prefix",
            json!({ "statement": "database.drop", "database": "hp_late" }),
        ),
        (
            "drop of a database of another product",
            json!({ "statement": "database.drop", "database": "shared_db" }),
        ),
        (
            "dump of a database not in the journal",
            json!({ "statement": "dump", "database": "admin_db", "dest": { "root": "dumps", "name": "keel-panel-1.sql" } }),
        ),
        (
            "drop of a login not in the journal",
            json!({ "statement": "user.drop", "user": "admin" }),
        ),
        (
            "password of a login not in the journal",
            json!({ "statement": "user.password", "user": "admin", "password": "x" }),
        ),
        (
            "a name a stale grant names",
            json!({ "statement": "database.create", "database": "stale" }),
        ),
    ] {
        refused(live.run(&bare, args), ERROR_POLICY, what);
    }
    let detail = live
        .run(
            &bare,
            json!({ "statement": "database.drop", "database": "admin_db" }),
        )
        .unwrap_err()
        .detail;
    assert_eq!(
        detail,
        "the database admin_db is not one the agent made for the product panel"
    );
    live.root("CREATE USER 'alice'@'192.168.0.1' IDENTIFIED BY 'other';");
    refused(
        set(true, false, false, &["localhost"]),
        ERROR_POLICY,
        "a login sharing its name with a foreign account",
    );
    live.root("DROP USER 'alice'@'192.168.0.1';");
    assert_eq!(live.root("SELECT COUNT(*) FROM admin_db.t; SELECT COUNT(*) FROM mysql.global_priv WHERE User = 'admin'"), "0\n1");
    let listed = live
        .run(&bare, json!({ "statement": "database.list" }))
        .unwrap();
    assert!(!listed.to_string().contains("shared_db"), "{listed}");

    live.run(
        &bare,
        json!({ "statement": "user.lock", "user": "hp_old_app" }),
    )
    .unwrap();
    live.root("CREATE TABLE my_shop.t (a VARCHAR(8)); INSERT INTO my_shop.t VALUES ('x\\\\y'); SET GLOBAL sql_mode = 'ORACLE,NO_BACKSLASH_ESCAPES';");
    set(true, false, false, &["localhost"]).unwrap();
    set(true, true, false, &["localhost", "%"]).unwrap();
    live.run(
        &bare,
        json!({ "statement": "user.password", "user": "alice", "password": ALICE }),
    )
    .unwrap();
    assert_eq!(
        live.alice(ALICE, "SELECT a FROM my_shop.t").unwrap(),
        "x\\y"
    );
    let dumped = live.run(&bare, json!({ "statement": "dump", "database": "my_shop", "dest": { "root": "dumps", "name": "keel-panel-1.sql" } })).unwrap();
    assert!(dumped["bytes"].as_u64().unwrap() > 0);
    live.root("DROP TABLE my_shop.t;");
    live.run(&bare, json!({ "statement": "import", "database": "my_shop", "source": { "root": "dumps", "name": "keel-panel-1.sql" } })).unwrap();
    live.root("SET GLOBAL sql_mode = DEFAULT;");
    assert_eq!(live.root("SELECT a FROM my_shop.t"), "x\\y");

    set(true, true, true, &["localhost", "%"]).unwrap();
    live.run(
        &bare,
        json!({ "statement": "database.drop", "database": "my_shop" }),
    )
    .unwrap();
    assert_eq!(live.root("SELECT COUNT(*) FROM mysql.db WHERE Db LIKE 'my%shop'; SELECT COUNT(*) FROM keel_agent.owned WHERE name = 'my_shop'"), "0\n0");
    live.run(
        &bare,
        json!({ "statement": "database.create", "database": "my_shop" }),
    )
    .unwrap();
    live.root("DROP USER 'alice'@'%';");
    live.run(&bare, json!({ "statement": "user.lock", "user": "alice" }))
        .unwrap();
    assert!(live.alice(ALICE, "SELECT 1").is_err());
    live.run(
        &bare,
        json!({ "statement": "user.unlock", "user": "alice" }),
    )
    .unwrap();
    assert_eq!(
        live.alice(ALICE, "SELECT CURRENT_USER()").unwrap(),
        "alice@localhost"
    );
    live.root("DROP USER 'alice'@'localhost';");
    refused(
        live.run(
            &bare,
            json!({ "statement": "user.password", "user": "alice", "password": "x" }),
        ),
        ERROR_NOT_FOUND,
        "a password of a login with no account left",
    );
    live.run(&bare, json!({ "statement": "user.drop", "user": "alice" }))
        .unwrap();
    assert_eq!(live.root("SELECT COUNT(*) FROM mysql.global_priv WHERE User = 'alice'; SELECT COUNT(*) FROM keel_agent.owned WHERE name = 'alice'"), "0\n0");

    live.run(
        &strict,
        json!({ "statement": "database.create", "database": "hp_s1" }),
    )
    .unwrap();
    live.run(
        &strict,
        json!({ "statement": "user.create", "user": "hp_s1_app", "password": "x" }),
    )
    .unwrap();
    assert_eq!(
        live.root(
            "SELECT kind, name, host FROM keel_agent.owned WHERE name LIKE 'hp\\_s1%' ORDER BY kind"
        ),
        "database\thp_s1\t\nuser\thp_s1_app\tlocalhost"
    );
    refused(
        live.run(
            &strict,
            json!({ "statement": "database.create", "database": "hp_late" }),
        ),
        "host.error.exec_failed",
        "a strict create of an existing database",
    );
    live.run(
        &strict,
        json!({ "statement": "grant", "user": "hp_s1_app", "database": "hp_late" }),
    )
    .unwrap();
    live.run(
        &strict,
        json!({ "statement": "user.drop", "user": "hp_s1_app" }),
    )
    .unwrap();
    live.run(
        &strict,
        json!({ "statement": "database.drop", "database": "hp_s1" }),
    )
    .unwrap();
    assert_eq!(
        live.root(
            "SELECT COUNT(*) FROM keel_agent.owned WHERE name LIKE 'hp\\_s1%' OR name = 'hp_late'"
        ),
        "0"
    );

    live.root("DROP DATABASE keel_agent; DROP DATABASE my_shop; DROP DATABASE admin_db; DROP DATABASE hp_old_db; DROP DATABASE hp_late; DROP DATABASE shared_db; DROP USER 'admin'@'localhost', 'hp_old_app'@'localhost', 'hp_su_app'@'localhost';");
}
