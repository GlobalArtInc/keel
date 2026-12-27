use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use super::{Call, Statement, exec, seal};
use crate::policy::Policy;
use crate::protocol::{ERROR_EXEC_FAILED, Failure};

const CLIENT_DIR: &str = "KEEL_TEST_MARIADB";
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
const OPENED: &str = "SELECT COUNT(*) FROM information_schema.SCHEMA_PRIVILEGES WHERE PRIVILEGE_TYPE = 'SHOW CREATE ROUTINE' AND GRANTEE = \"'hp_kept_own'@'localhost'\"";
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
                panic!("{CLIENT_DIR} names a directory with mariadb and mariadb-dump")
            });
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("dumps")).unwrap();
        Self { bin, dir }
    }

    fn policy(&self) -> Policy {
        Policy::parse(&format!(
            "policy:\n  file_roots: {{ dumps: {root}/dumps }}\n  exec_allow: [{{ mariadb: [{bin}/mariadb, --batch] }}, {{ mariadb-dump: [{bin}/mariadb-dump, --single-transaction, --quick, --routines, --triggers, --events] }}]\n  products:\n    panel: {{ user_prefix: hp_, drop_in_prefix: keel-panel- }}\n",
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
            product_id: "panel",
        };
        let statement: Statement = serde_json::from_value(args).unwrap();
        exec(&call, statement)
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
}

#[test]
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
fn a_live_dump_comes_back_without_loss() {
    let live = Live::new();
    let policy = live.policy();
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
    live.root("DROP USER 'hp_kept_app'@'localhost';");
}

#[test]
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
fn a_live_dump_reaches_its_own_database_alone() {
    let live = Live::new();
    let policy = live.policy();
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
    live.root("DROP DATABASE hp_kept; DROP DATABASE hp_beside; DROP USER 'keel.definer.hp_kept'@'localhost';");
}

#[test]
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
fn a_live_dump_shows_its_routines_to_the_login_that_may_change_them() {
    let live = Live::new();
    let policy = live.policy();
    let run = |args: Value| live.run(&policy, args).unwrap();
    live.root("DROP DATABASE IF EXISTS hp_kept; DROP USER IF EXISTS 'keel.definer.hp_kept'@'localhost', 'hp_kept_own'@'localhost';");
    run(json!({ "statement": "database.create", "database": "hp_kept" }));
    run(json!({ "statement": "user.create", "user": "hp_kept_own", "password": "own" }));
    let rights = |statement: &str| {
        run(json!({ "statement": statement, "user": "hp_kept_own", "database": "hp_kept" }));
    };
    rights("grant");
    live.root("CREATE TABLE hp_kept.t (a INT); CREATE VIEW hp_kept.v AS SELECT a FROM hp_kept.t; CREATE TRIGGER hp_kept.r BEFORE INSERT ON hp_kept.t FOR EACH ROW SET NEW.a = 7; CREATE EVENT hp_kept.e ON SCHEDULE EVERY 1 YEAR STARTS '2030-01-01' DO DELETE FROM hp_kept.t; CREATE PROCEDURE hp_kept.p() SELECT 'seen';");
    let version = live.root("SELECT VERSION()");
    let mut numbers = version
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0));
    let hidden = (numbers.next(), numbers.next()) >= (Some(11), Some(3));
    if hidden {
        live.root(r"REVOKE SHOW CREATE ROUTINE ON `hp\_kept`.* FROM 'hp_kept_own'@'localhost';");
        assert_eq!(live.root(OPENED), "0");
    }
    let dump = json!({ "root": "dumps", "name": "keel-panel-3.sql" });
    run(json!({ "statement": "dump", "database": "hp_kept", "dest": dump }));
    run(json!({ "statement": "import", "database": "hp_kept", "source": dump }));
    assert_eq!(
        live.root(OWNERS),
        ["keel.definer.hp_kept@localhost"; 4].join("\n")
    );
    if hidden {
        let own = ["--user=hp_kept_own", "--password=own"];
        let shown = live.client(&own, "SHOW CREATE PROCEDURE hp_kept.p");
        assert!(
            shown.as_ref().unwrap().contains("SELECT 'seen'"),
            "{shown:?}"
        );
        let copied = Command::new(live.bin.join("mariadb-dump"))
            .args(own)
            .args(["--routines", "hp_kept"])
            .output()
            .unwrap();
        assert!(copied.status.success(), "{copied:?}");
        let copied = String::from_utf8_lossy(&copied.stdout).into_owned();
        assert!(copied.contains("SELECT 'seen'"), "{copied}");
        assert_eq!(live.root(OPENED), "1");
    }
    rights("revoke");
    assert_eq!(live.root(OPENED), "0");
    live.root("DROP DATABASE hp_kept; DROP USER 'keel.definer.hp_kept'@'localhost', 'hp_kept_own'@'localhost';");
}

#[test]
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
fn a_live_dump_leaves_a_database_whose_table_refers_to_another_one() {
    let live = Live::new();
    let policy = live.policy();
    live.root("DROP DATABASE IF EXISTS hp_kept; DROP DATABASE IF EXISTS hp_beside; DROP USER IF EXISTS 'keel.definer.hp_kept'@'localhost'; CREATE DATABASE hp_kept; CREATE DATABASE hp_beside; CREATE TABLE hp_beside.t (id INT PRIMARY KEY); INSERT INTO hp_beside.t VALUES (1); CREATE TABLE hp_kept.a (id INT PRIMARY KEY, up INT, FOREIGN KEY (up) REFERENCES hp_kept.a (id)); CREATE TABLE hp_kept.b (id INT, up INT, FOREIGN KEY (up) REFERENCES hp_beside.t (id)); INSERT INTO hp_kept.b VALUES (7, 1);");
    let failure = live
        .import(&policy, "SET FOREIGN_KEY_CHECKS = 0;\nDROP TABLE b;\n")
        .unwrap_err();
    assert_eq!(
        (failure.key.as_str(), failure.detail.as_str()),
        (
            ERROR_EXEC_FAILED,
            "the database is unchanged: the table b has a foreign key to another database"
        )
    );
    assert_eq!(live.root("SELECT * FROM hp_kept.b"), "7\t1");
    assert_eq!(live.root(LOADER), "");
    live.root("DROP TABLE hp_kept.b;");
    live.import(&policy, "INSERT INTO a VALUES (1, NULL);\n")
        .unwrap();
    live.root("DROP DATABASE hp_kept; DROP DATABASE hp_beside; DROP USER 'keel.definer.hp_kept'@'localhost';");
}

#[test]
#[ignore = "needs root, setpriv and a MariaDB client in KEEL_TEST_MARIADB"]
fn a_live_dump_names_what_uses_another_database_of_the_same_login() {
    let live = Live::new();
    let policy = live.policy();
    live.root("DROP DATABASE IF EXISTS hp_kept; DROP DATABASE IF EXISTS hp_beside; DROP DATABASE IF EXISTS hp_apart; DROP USER IF EXISTS 'keel.definer.hp_kept'@'localhost', 'hp_kept_own'@'localhost'; CREATE DATABASE hp_kept; CREATE DATABASE hp_beside; CREATE DATABASE hp_apart; CREATE USER 'hp_kept_own'@'localhost' IDENTIFIED BY 'own';");
    live.root(r"GRANT ALL ON `hp\_kept`.* TO 'hp_kept_own'@'localhost'; GRANT SELECT ON `hp\_beside`.* TO 'hp_kept_own'@'localhost'; GRANT SELECT ON `hp_ap%`.* TO 'hp_kept_own'@'localhost';");
    let answer = live
        .import(
            &policy,
            "CREATE TABLE t (a INT);
CREATE PROCEDURE plain() SELECT * FROM hp_beside.t;
CREATE PROCEDURE quoted() SELECT * FROM `hp_beside`.`t`;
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
    live.root("DROP DATABASE hp_kept; DROP DATABASE hp_beside; DROP DATABASE hp_apart; DROP USER 'keel.definer.hp_kept'@'localhost', 'hp_kept_own'@'localhost';");
}
