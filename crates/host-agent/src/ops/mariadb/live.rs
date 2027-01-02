use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use super::{Call, Statement, exec_held, seal};
use crate::policy::Policy;
use crate::protocol::{ERROR_EXEC_FAILED, ERROR_EXISTS, ERROR_NOT_FOUND, ERROR_POLICY, Failure};

const CLIENT_DIR: &str = "KEEL_TEST_MARIADB";
const ALICE: &str = "s3cr'et\\//x";
const CONTENT: &str = r"
CREATE TABLE hp_kept.t (id INT PRIMARY KEY, raw BLOB, words TEXT, seen INT);
INSERT INTO hp_kept.t VALUES (1, X'00FF0D0A005C27221A2F2A3B3B', 'a\r\nb;; \\ -- c', 0);
CREATE VIEW hp_kept.v AS SELECT id, words FROM hp_kept.t;
CREATE SEQUENCE hp_kept.s START WITH 40;
EXECUTE IMMEDIATE 'CREATE TRIGGER hp_kept.r BEFORE INSERT ON hp_kept.t FOR EACH ROW BEGIN\r\n SET NEW.seen = 7;\r\nEND';
EXECUTE IMMEDIATE 'CREATE FUNCTION hp_kept.f() RETURNS INT READS SQL DATA BEGIN\r\n RETURN (SELECT COUNT(*) FROM hp_kept.v);\r\nEND';
EXECUTE IMMEDIATE 'CREATE PROCEDURE hp_kept.p() BEGIN\r\n -- it''s a note\r\n SELECT ''x\\\\y;;'' AS a;\r\nEND';
EXECUTE IMMEDIATE 'CREATE EVENT hp_kept.e ON SCHEDULE EVERY 1 YEAR STARTS ''2030-01-01'' DO BEGIN\r\n DELETE FROM hp_kept.t WHERE id = 99;\r\nEND';
";
const KEPT: &str = "SELECT HEX(raw), HEX(words), seen FROM hp_kept.t WHERE id = 1;
SELECT id, HEX(words) FROM hp_kept.v WHERE id = 1;
SELECT HEX(ACTION_STATEMENT) FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = 'hp_kept' AND TRIGGER_NAME = 'r';
SELECT ROUTINE_NAME, HEX(ROUTINE_DEFINITION) FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = 'hp_kept' ORDER BY ROUTINE_NAME;
SELECT HEX(EVENT_DEFINITION), STATUS FROM information_schema.EVENTS WHERE EVENT_SCHEMA = 'hp_kept' AND EVENT_NAME = 'e';";
const LOADER: &str = "SELECT JSON_VALUE(Priv, '$.account_locked') IN ('1', 'true'), JSON_VALUE(Priv, '$.access') FROM mysql.global_priv WHERE User = 'keel.definer.hp_kept'";
const LOCKED: &str = "1\t0";
const WORKING: &str =
    "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE STATE = 'User sleep'";
const OWNERS: &str = "SELECT DEFINER FROM information_schema.VIEWS WHERE TABLE_SCHEMA = 'hp_kept' UNION ALL SELECT DEFINER FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = 'hp_kept' UNION ALL SELECT DEFINER FROM information_schema.EVENTS WHERE EVENT_SCHEMA = 'hp_kept' UNION ALL SELECT DEFINER FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = 'hp_kept'";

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
            "policy:\n  uid_range: {{ from: 100000, to: 100009 }}\n  file_roots: {{ dumps: {root}/dumps }}\n  exec_allow: [{{ mariadb: [{bin}/mariadb, --batch] }}, {{ mariadb-dump: [{bin}/mariadb-dump, --single-transaction, --quick, --routines, --triggers, --events] }}]\n  products:\n    panel: {{ user_prefix: hp_, drop_in_prefix: keel-panel-{names} }}\n",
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
            accounts_seen: Default::default(),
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

    fn import(&self, policy: &Policy, text: &str) -> Result<Value, Failure> {
        let path = self.dir.path().join("dumps/keel-panel-9.sql");
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
        seal::record(&path, &mut file).unwrap();
        self.run(
            policy,
            json!({ "statement": "import", "database": "hp_kept", "source": { "root": "dumps", "name": "keel-panel-9.sql" } }),
        )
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
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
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

#[test]
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
fn a_live_dump_comes_back_without_loss() {
    let live = Live::new();
    let policy = live.policy("");
    let run = |args: Value| live.run(&policy, args).unwrap();
    let database = |statement: &str| {
        run(json!({ "statement": statement, "database": "hp_kept" }));
    };
    live.root("DROP DATABASE IF EXISTS hp_kept; DROP USER IF EXISTS 'keel.definer.hp_kept'@'localhost', 'hp_kept_app'@'localhost'; CREATE USER 'hp_kept_app'@'localhost' IDENTIFIED BY 'app'; GRANT ALL ON hp_kept.* TO 'hp_kept_app'@'localhost';");
    database("database.create");
    live.root(CONTENT);
    let before = live.root(KEPT);
    assert_eq!(before.lines().count(), 6, "{before}");
    assert!(before.lines().all(|line| line.contains("0D0A")), "{before}");
    for round in 1..=2 {
        let dump = json!({ "root": "dumps", "name": format!("keel-panel-{round}.sql") });
        run(json!({ "statement": "dump", "database": "hp_kept", "dest": dump }));
        database("database.drop");
        assert_eq!(live.root(LOADER), "");
        database("database.create");
        run(json!({ "statement": "import", "database": "hp_kept", "source": dump }));
        assert_eq!(live.root(KEPT), before);
        assert_eq!(live.root(LOADER), LOCKED);
        let used = live.client(
            &["--user=hp_kept_app", "--password=app"],
            &format!("USE hp_kept; CALL p(); INSERT INTO t (id) VALUES (10 + {round}); SELECT seen, f(), NEXT VALUE FOR s >= 40 FROM t WHERE id = 10 + {round};"),
        );
        assert_eq!(used.unwrap(), format!("x\\y;;\n7\t{}\t1", round + 1));
    }
    database("database.drop");
    live.root("DROP DATABASE keel_agent; DROP USER 'hp_kept_app'@'localhost';");
}

#[test]
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
fn a_live_dump_reaches_its_own_database_alone() {
    let live = Live::new();
    let policy = live.policy("");
    live.root("DROP DATABASE IF EXISTS hp_kept; DROP DATABASE IF EXISTS hp_beside; DROP USER IF EXISTS 'keel.definer.hp_kept'@'localhost'; CREATE DATABASE hp_kept; CREATE DATABASE hp_beside; CREATE TABLE hp_beside.t (a INT);");
    for (round, statement) in [
        "SELECT * FROM hp_beside.t",
        "INSERT INTO hp_beside.t VALUES (1)",
        "CREATE VIEW v AS SELECT * FROM hp_beside.t",
        "CREATE DATABASE hp_more",
        "CREATE USER 'hp_more'@'localhost'",
        "GRANT SELECT ON hp_beside.* TO CURRENT_USER",
        "ALTER USER CURRENT_USER ACCOUNT UNLOCK",
        "SET GLOBAL max_connections = 100",
    ]
    .into_iter()
    .enumerate()
    {
        let failure = live
            .import(&policy, &format!("CREATE TABLE before_{round} (a INT);\n{statement};\nCREATE TABLE after_{round} (a INT);\n"))
            .unwrap_err();
        assert_eq!(failure.key, ERROR_EXEC_FAILED, "{statement}");
        let partly = "the database holds at most a part of the dump: ERROR ";
        assert!(failure.detail.starts_with(partly), "{}", failure.detail);
        assert_eq!(live.root(LOADER), LOCKED, "{statement}");
        assert_eq!(
            live.root("SHOW TABLES FROM hp_kept").lines().count(),
            round + 1,
            "{statement}"
        );
    }
    live.import(&policy, "SET PASSWORD = PASSWORD('known');\n")
        .unwrap();
    assert_eq!(live.root(LOADER), LOCKED);
    let known = ["--user=keel.definer.hp_kept", "--password=known"];
    let shut = live.client(&known, "SELECT 1").unwrap_err();
    assert!(shut.contains("locked"), "{shut}");
    assert_eq!(
        live.root("SELECT COUNT(*) FROM hp_beside.t; SELECT COUNT(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = 'hp_more'; SELECT COUNT(*) FROM mysql.global_priv WHERE User = 'hp_more';"),
        "0\n0\n0"
    );
    live.root("DROP DATABASE hp_kept; DROP DATABASE hp_beside; DROP USER 'keel.definer.hp_kept'@'localhost'; DROP DATABASE IF EXISTS keel_agent;");
}

#[test]
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
fn a_live_dump_shows_its_routines_to_the_login_that_may_change_them() {
    let live = Live::new();
    let policy = live.policy("");
    let run = |args: Value| live.run(&policy, args).unwrap();
    live.root("DROP DATABASE IF EXISTS keel_agent; DROP DATABASE IF EXISTS hp_kept; DROP USER IF EXISTS 'keel.definer.hp_kept'@'localhost', 'hp_kept_own'@'localhost', 'hp_kept_late'@'localhost';");
    run(json!({ "statement": "database.create", "database": "hp_kept" }));
    let create = |login: &str| {
        run(json!({ "statement": "user.create", "user": login, "password": "own" }));
    };
    let rights = |login: &str, change: bool| {
        run(
            json!({ "statement": "privileges.set", "user": login, "database": "hp_kept", "read": true, "write": change, "change": change, "hosts": ["localhost"] }),
        );
    };
    create("hp_kept_own");
    rights("hp_kept_own", true);
    live.root("CREATE TABLE hp_kept.t (a INT); CREATE VIEW hp_kept.v AS SELECT a FROM hp_kept.t; CREATE TRIGGER hp_kept.r BEFORE INSERT ON hp_kept.t FOR EACH ROW SET NEW.a = 7; CREATE EVENT hp_kept.e ON SCHEDULE EVERY 1 YEAR STARTS '2030-01-01' DO DELETE FROM hp_kept.t; CREATE PROCEDURE hp_kept.p() SELECT 'seen';");
    let dump = json!({ "root": "dumps", "name": "keel-panel-3.sql" });
    run(json!({ "statement": "dump", "database": "hp_kept", "dest": dump }));
    run(json!({ "statement": "import", "database": "hp_kept", "source": dump }));
    assert_eq!(
        live.root(OWNERS),
        ["keel.definer.hp_kept@localhost"; 4].join("\n")
    );
    create("hp_kept_late");
    rights("hp_kept_late", true);
    let version = live.root("SELECT VERSION()");
    let mut numbers = version
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0));
    let shows = (numbers.next(), numbers.next()) >= (Some(11), Some(3));
    for login in ["hp_kept_own", "hp_kept_late"] {
        let opened = format!(
            "SELECT COUNT(*) FROM information_schema.SCHEMA_PRIVILEGES WHERE PRIVILEGE_TYPE = 'SHOW CREATE ROUTINE' AND GRANTEE = \"'{login}'@'localhost'\""
        );
        if shows {
            let own = ["--password=own", &format!("--user={login}")];
            let shown = live.client(&own, "SHOW CREATE PROCEDURE hp_kept.p");
            assert!(
                shown.as_ref().unwrap().contains("SELECT 'seen'"),
                "{login}: {shown:?}"
            );
            let copied = Command::new(live.bin.join("mariadb-dump"))
                .args(own)
                .args(["--routines", "hp_kept"])
                .output()
                .unwrap();
            assert!(copied.status.success(), "{login}: {copied:?}");
            let copied = String::from_utf8_lossy(&copied.stdout).into_owned();
            assert!(copied.contains("SELECT 'seen'"), "{login}: {copied}");
            assert_eq!(live.root(&opened), "1", "{login}");
        }
        rights(login, false);
        assert_eq!(live.root(&opened), "0", "{login}");
    }
    live.root("DROP DATABASE hp_kept; DROP DATABASE keel_agent; DROP USER 'keel.definer.hp_kept'@'localhost', 'hp_kept_own'@'localhost', 'hp_kept_late'@'localhost';");
}

#[test]
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
fn a_live_dump_leaves_a_database_whose_table_refers_to_another_one() {
    let live = Live::new();
    let policy = live.policy("");
    live.root("DROP DATABASE IF EXISTS hp_kept; DROP DATABASE IF EXISTS hp_beside; DROP USER IF EXISTS 'keel.definer.hp_kept'@'localhost'; CREATE DATABASE hp_kept; CREATE DATABASE hp_beside;");
    live.import(&policy, "CREATE PROCEDURE waits() SELECT SLEEP(5);\n")
        .unwrap();
    live.root("CREATE TABLE hp_beside.t (id INT PRIMARY KEY); INSERT INTO hp_beside.t VALUES (1); CREATE TABLE hp_kept.a (id INT PRIMARY KEY, up INT, FOREIGN KEY (up) REFERENCES hp_kept.a (id)); CREATE TABLE hp_kept.b (id INT, up INT, FOREIGN KEY (up) REFERENCES hp_beside.t (id)); INSERT INTO hp_kept.b VALUES (7, 1);");
    let failure = thread::scope(|scope| {
        let working = scope.spawn(|| live.client(&[], "CALL hp_kept.waits()"));
        let began = (0..40).any(|_| {
            thread::sleep(Duration::from_millis(50));
            live.root(WORKING) == "1"
        });
        assert!(began, "{:?}", working.join());
        let failure = live
            .import(&policy, "SET FOREIGN_KEY_CHECKS = 0;\nDROP TABLE b;\n")
            .unwrap_err();
        assert_eq!(live.root(WORKING), "1");
        assert_eq!(working.join().unwrap().unwrap(), "0");
        failure
    });
    assert_eq!(
        (failure.key.as_str(), failure.detail.as_str()),
        (
            ERROR_EXEC_FAILED,
            "the database is unchanged: the table b has a foreign key to another database"
        )
    );
    assert_eq!(live.root("SELECT * FROM hp_kept.b"), "7\t1");
    assert_eq!(live.root(LOADER), LOCKED);
    live.root("DROP TABLE hp_kept.b;");
    live.import(&policy, "INSERT INTO a VALUES (1, NULL);\n")
        .unwrap();
    live.root("DROP DATABASE hp_kept; DROP DATABASE hp_beside; DROP USER 'keel.definer.hp_kept'@'localhost'; DROP DATABASE IF EXISTS keel_agent;");
}

#[test]
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
fn a_live_dump_names_what_uses_another_database_of_the_same_login() {
    let live = Live::new();
    let policy = live.policy("");
    live.root("DROP DATABASE IF EXISTS hp_kept; DROP DATABASE IF EXISTS hp_beside; DROP DATABASE IF EXISTS hp_apart; DROP USER IF EXISTS 'keel.definer.hp_kept'@'localhost', 'hp_kept_own'@'localhost'; CREATE DATABASE hp_kept; CREATE DATABASE hp_beside; CREATE DATABASE hp_apart; CREATE USER 'hp_kept_own'@'localhost' IDENTIFIED BY 'own';");
    live.root(r"GRANT ALL ON `hp\_kept`.* TO 'hp_kept_own'@'localhost'; GRANT SELECT ON `hp\_beside`.* TO 'hp_kept_own'@'localhost'; GRANT SELECT ON `hp_ap%`.* TO 'hp_kept_own'@'localhost';");
    let answer = live
        .import(
            &policy,
            "CREATE TABLE t (a INT);
CREATE PROCEDURE plain() SELECT * FROM hp_beside.t;
CREATE PROCEDURE quoted() SELECT * FROM `hp_beside`.`t`;
CREATE PROCEDURE asker() SQL SECURITY INVOKER SELECT * FROM hp_beside.t;
CREATE FUNCTION own() RETURNS INT RETURN (SELECT COUNT(*) FROM hp_kept.t);
CREATE PROCEDURE apart() SELECT * FROM hp_apart.t;
CREATE PROCEDURE longer() SELECT * FROM my_hp_beside.t;
CREATE TRIGGER r BEFORE INSERT ON t FOR EACH ROW INSERT INTO hp_beside.t VALUES (1);
CREATE EVENT e ON SCHEDULE EVERY 1 YEAR STARTS '2030-01-01' DO DELETE FROM hp_beside.t;
",
        )
        .unwrap();
    assert_eq!(
        answer,
        json!({ "usesAnotherDatabase": ["event e", "procedure plain", "procedure quoted", "trigger r"] })
    );
    live.root("DROP DATABASE hp_kept; DROP DATABASE hp_beside; DROP DATABASE hp_apart; DROP USER 'keel.definer.hp_kept'@'localhost', 'hp_kept_own'@'localhost'; DROP DATABASE IF EXISTS keel_agent;");
}

#[test]
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
fn a_live_login_comes_back_with_its_former_password() {
    let live = Live::new();
    let clean = "DROP DATABASE IF EXISTS keel_agent; DROP USER IF EXISTS 'alice'@'localhost', 'alice'@'%', 'hp_alice'@'localhost', 'admin'@'localhost';";
    for (names, user, hosts, taken) in [
        ("", "hp_alice", &["localhost"][..], ERROR_EXEC_FAILED),
        (
            ", names: bare",
            "alice",
            &["%", "localhost"][..],
            ERROR_EXISTS,
        ),
    ] {
        live.root(clean);
        live.root("CREATE USER 'admin'@'localhost' IDENTIFIED BY 'adm';");
        let policy = live.policy(names);
        let run = |args: Value| live.run(&policy, args).unwrap();
        let former = || {
            let answer = run(json!({ "statement": "user.secrets" }));
            let users = answer["users"].as_array().unwrap();
            assert!(users.iter().all(|kept| kept["name"] != "admin"), "{user}");
            let kept = users.iter().find(|kept| kept["name"] == user);
            kept.unwrap().clone()
        };
        let back = |kept: &Value| json!({ "statement": "user.restore", "user": user, "method": kept["method"], "secret": kept["secret"], "hosts": hosts });
        let login = [format!("--user={user}"), format!("--password={ALICE}")];
        let sign_in = || {
            live.client(
                &login.each_ref().map(String::as_str),
                "SELECT CURRENT_USER()",
            )
        };
        run(json!({ "statement": "user.create", "user": user, "password": ALICE, "hosts": hosts }));
        let kept = former();
        assert_eq!(kept["method"], "mysql_native_password");
        refused(live.run(&policy, back(&kept)), taken, user);
        run(json!({ "statement": "user.drop", "user": user }));
        assert!(sign_in().is_err());
        run(back(&kept));
        assert_eq!(sign_in().unwrap(), format!("{user}@localhost"));
        assert_eq!(former(), kept);

        live.root(&format!("INSTALL PLUGIN IF NOT EXISTS ed25519 SONAME 'auth_ed25519'; ALTER USER '{user}'@'{}' IDENTIFIED VIA ed25519 USING PASSWORD('other');", hosts[0]));
        let kept = former();
        assert_eq!(kept["method"], "ed25519");
        run(json!({ "statement": "user.drop", "user": user }));
        run(back(&kept));
        assert_eq!(former(), kept);
        run(json!({ "statement": "user.drop", "user": user }));
    }
    live.root(clean);
    live.root("UNINSTALL PLUGIN IF EXISTS ed25519;");
}

#[test]
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
fn a_live_login_keeps_no_right_on_a_database_taken_from_it_or_dropped_at_any_address() {
    let live = Live::new();
    let clean = "DROP DATABASE IF EXISTS keel_agent; DROP DATABASE IF EXISTS my_shop; DROP DATABASE IF EXISTS hp_shop; DROP USER IF EXISTS 'alice'@'localhost', 'alice'@'%', 'alice'@'10.0.0.7', 'bob'@'10.0.0.7', 'carol'@'10.0.0.7', 'hp_alice'@'localhost';";
    live.root(clean);
    let bare = live.policy(", names: bare");
    let strict = live.policy("");
    let rights = || {
        live.root(
            "SELECT CONCAT(User, '@', Host) FROM mysql.db WHERE Db LIKE '%shop' ORDER BY User, Host",
        )
    };
    let run = |args: Value| live.run(&bare, args).unwrap();
    let opened = |user: &str, hosts: &[&str]| {
        run(
            json!({ "statement": "privileges.set", "user": user, "database": "my_shop", "read": true, "write": true, "change": false, "hosts": hosts }),
        );
    };
    let revoke = json!({ "statement": "revoke", "user": "alice", "database": "my_shop" });
    run(json!({ "statement": "database.create", "database": "my_shop" }));
    for (user, hosts) in [("alice", &["%", "10.0.0.7"][..]), ("bob", &["10.0.0.7"])] {
        run(json!({ "statement": "user.create", "user": user, "password": ALICE, "hosts": hosts }));
        opened(user, hosts);
    }
    assert_eq!(rights(), "alice@%\nalice@10.0.0.7\nbob@10.0.0.7");
    run(revoke.clone());
    assert_eq!(rights(), "bob@10.0.0.7");
    run(revoke);
    refused(
        live.run(
            &bare,
            json!({ "statement": "revoke", "user": "carol", "database": "my_shop" }),
        ),
        ERROR_POLICY,
        "a login not in the journal",
    );
    opened("alice", &["%", "10.0.0.7"]);
    let dropped = json!({ "statement": "database.drop", "database": "my_shop" });
    run(dropped.clone());
    assert_eq!(rights(), "");

    let carol = json!({ "statement": "user.drop", "user": "carol" });
    for (made, key) in [
        ("", ERROR_NOT_FOUND),
        (
            "CREATE DATABASE my_shop; CREATE USER 'carol'@'10.0.0.7';",
            ERROR_POLICY,
        ),
    ] {
        live.root(made);
        refused(live.run(&bare, dropped.clone()), key, "a database");
        refused(live.run(&bare, carol.clone()), key, "a login");
    }

    for args in [
        json!({ "statement": "database.create", "database": "hp_shop" }),
        json!({ "statement": "user.create", "user": "hp_alice", "password": ALICE }),
        json!({ "statement": "grant", "user": "hp_alice", "database": "hp_shop" }),
    ] {
        live.run(&strict, args).unwrap();
    }
    assert_eq!(rights(), "hp_alice@localhost");
    live.run(
        &strict,
        json!({ "statement": "database.drop", "database": "hp_shop" }),
    )
    .unwrap();
    assert_eq!(rights(), "");
    live.root(clean);
}
