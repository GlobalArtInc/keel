use std::fs;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use keel::types::{ErrorCode, TaskState};
use keel_host::api::{HostExecutor, Origin};
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Who, tokio};

use crate::db_drops::gone_from;
use crate::remote::execute;
use crate::support::{
    PATIENCE, Site, composed, create, data, eventually, panel, rows, state_becomes,
};

const CLIENT: &str = "mariadb --batch --sandbox --skip-column-names --binary-mode --skip-force --default-character-set=utf8mb4";
const SESSION: &str = "SET SESSION sql_mode = 'STRICT_TRANS_TABLES,ERROR_FOR_DIVISION_BY_ZERO,NO_AUTO_CREATE_USER,NO_ENGINE_SUBSTITUTION';";
const JOURNAL: [&str; 15] = [
    "SET SESSION sql_mode = CONCAT_WS(',', NULLIF(@@SESSION.sql_mode, ''), 'NO_AUTO_CREATE_USER');",
    "CREATE DATABASE IF NOT EXISTS `keel_agent` CHARACTER SET utf8mb4 COLLATE utf8mb4_bin;",
    "CREATE TABLE IF NOT EXISTS `keel_agent`.`owned` (`kind` VARCHAR(16) NOT NULL, `name` VARCHAR(64) NOT NULL, `host` VARCHAR(255) NOT NULL, `product` VARCHAR(64) NOT NULL, `created_at` DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP, PRIMARY KEY (`kind`, `name`, `host`)) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;",
    "CREATE TABLE IF NOT EXISTS `keel_agent`.`seeded` (`product` VARCHAR(64) NOT NULL, `prefix` VARCHAR(64) NOT NULL, `seeded_at` DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP, PRIMARY KEY (`product`)) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;",
    "DELIMITER //",
    "BEGIN NOT ATOMIC",
    "DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN ROLLBACK; RESIGNAL; END;",
    "IF NOT EXISTS (SELECT 1 FROM `keel_agent`.`seeded` WHERE `product` = 'panel') THEN",
    "START TRANSACTION;",
    r"INSERT IGNORE INTO `keel_agent`.`owned` (`kind`, `name`, `host`, `product`) SELECT 'database', `SCHEMA_NAME`, '', 'panel' FROM `information_schema`.`SCHEMATA` WHERE BINARY `SCHEMA_NAME` LIKE 'hp\\__%' AND BINARY `SCHEMA_NAME` REGEXP '^[a-z0-9_-]{1,64}$' AND LOWER(`SCHEMA_NAME`) NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys', 'keel_agent', 'root', 'mariadb.sys', 'debian-sys-maint', 'public');",
    r"INSERT IGNORE INTO `keel_agent`.`owned` (`kind`, `name`, `host`, `product`) SELECT 'user', `User`, `Host`, 'panel' FROM `mysql`.`global_priv` WHERE `Host` = 'localhost' AND BINARY `User` LIKE 'hp\\__%' AND BINARY `User` REGEXP '^[a-z0-9_-]{1,64}$' AND LOWER(`User`) NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys', 'keel_agent', 'root', 'mariadb.sys', 'debian-sys-maint', 'public') AND (CAST(JSON_VALUE(`Priv`, '$.access') AS UNSIGNED) | 1024) = 1024;",
    "INSERT INTO `keel_agent`.`seeded` (`product`, `prefix`) VALUES ('panel', 'hp_');",
    "COMMIT;",
    "END IF;",
    "END//",
];
const PASSWORD: &str = "it's a \"pass\\word\"";
const WAITING: &str = "SELECT count(*)::text FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND wait_event IN ('transactionid', 'tuple')";

pub(crate) fn statements(site: &Site) -> Vec<String> {
    site.calls()
        .into_iter()
        .filter(|line| line == CLIENT || line.starts_with(|c: char| c.is_ascii_uppercase()))
        .collect()
}

fn plain(lines: &[&str]) -> Vec<String> {
    [CLIENT, SESSION]
        .iter()
        .chain(lines)
        .map(|line| (*line).to_owned())
        .collect()
}

fn journaled(statement: &str, journal: &str) -> Vec<String> {
    [CLIENT, SESSION]
        .into_iter()
        .chain(JOURNAL)
        .chain(["BEGIN NOT ATOMIC"])
        .chain(statement.lines())
        .chain([journal, "END//", "DELIMITER ;"])
        .map(str::to_owned)
        .collect()
}

fn rights_taken(scope: &str) -> String {
    let account = "QUOTE(r.`u`), '@', QUOTE(r.`h`)";
    format!(
        "FOR r IN (SELECT o.`name` AS `u`, o.`host` AS `h` FROM `keel_agent`.`owned` o WHERE o.`kind` = 'user' AND o.`product` = 'panel') DO\nIF EXISTS (SELECT 1 FROM `mysql`.`db` x WHERE x.`User` = r.`u` AND x.`Host` = r.`h` AND x.`Db` = '{scope}') THEN\nEXECUTE IMMEDIATE CONCAT('GRANT SELECT ON `{scope}`.* TO ', {account});\nEXECUTE IMMEDIATE CONCAT('REVOKE GRANT OPTION ON `{scope}`.* FROM ', {account});\nEXECUTE IMMEDIATE CONCAT('REVOKE ALL PRIVILEGES ON `{scope}`.* FROM ', {account});\nEND IF;\nEND FOR;"
    )
}

const EVERY_RIGHT: &str = "SELECT, SHOW VIEW, INSERT, UPDATE, DELETE, LOCK TABLES, CREATE TEMPORARY TABLES, EXECUTE, CREATE, ALTER, DROP, INDEX, REFERENCES, CREATE VIEW, CREATE ROUTINE, ALTER ROUTINE, EVENT, TRIGGER";

fn privileges(user: &str, database: &str, scope: &str, granted: Option<&str>) -> Vec<String> {
    let owned = |kind: &str, name: &str| {
        format!("SELECT 1 FROM `keel_agent`.`owned` WHERE `kind` = '{kind}' AND `name` = '{name}'")
    };
    let stranger = |table: &str| {
        format!(
            "EXISTS (SELECT 1 FROM `mysql`.`{table}` x WHERE x.`User` = '{user}' AND NOT EXISTS (SELECT 1 FROM `keel_agent`.`owned` o WHERE o.`kind` = 'user' AND o.`name` = x.`User` AND o.`host` = x.`Host` AND o.`product` = 'panel'))"
        )
    };
    let strangers = [
        "global_priv",
        "db",
        "tables_priv",
        "columns_priv",
        "procs_priv",
        "proxies_priv",
        "roles_mapping",
    ]
    .map(stranger)
    .join(" OR ");
    let login = format!("'{user}'@'localhost'");
    let mut apply = vec![
        "BEGIN NOT ATOMIC".to_owned(),
        format!(
            "IF (SELECT COUNT(*) FROM `keel_agent`.`owned` WHERE `kind` = 'user' AND `name` = '{user}' AND `product` = 'panel') <> 1 OR (SELECT COUNT(*) FROM `keel_agent`.`owned` WHERE `kind` = 'user' AND `name` = '{user}' AND `product` = 'panel' AND `host` IN ('localhost')) <> 1 THEN SIGNAL SQLSTATE 'KA001' SET MESSAGE_TEXT = 'the addresses of the login {user} changed while the agent read them'; END IF;"
        ),
        format!(
            "IF NOT EXISTS ({} AND `host` = '' AND `product` = 'panel') THEN SIGNAL SQLSTATE 'KA001' SET MESSAGE_TEXT = 'the database {database} is not one the agent made for the product panel'; END IF;",
            owned("database", database)
        ),
        format!(
            "IF {strangers} THEN SIGNAL SQLSTATE 'KA001' SET MESSAGE_TEXT = 'the login {user} shares its name with accounts or privileges the agent did not make'; END IF;"
        ),
        format!("GRANT SELECT ON `{scope}`.* TO {login};"),
        format!("REVOKE GRANT OPTION ON `{scope}`.* FROM {login};"),
        format!("REVOKE ALL PRIVILEGES ON `{scope}`.* FROM {login};"),
    ];
    if let Some(granted) = granted {
        apply.push(format!("GRANT {granted} ON `{scope}`.* TO {login};"));
        let escaped = scope.replace('\\', "\\\\");
        apply.extend([
            format!(
                "IF EXISTS (SELECT 1 FROM `information_schema`.`COLUMNS` WHERE `TABLE_SCHEMA` = 'mysql' AND `TABLE_NAME` = 'db' AND `COLUMN_NAME` = 'Show_create_routine_priv') AND EXISTS (SELECT 1 FROM `mysql`.`global_priv` WHERE `User` = 'keel.definer.{database}' AND `Host` = 'localhost') THEN"
            ),
            format!(
                "FOR r IN (SELECT x.`User` AS `u`, x.`Host` AS `h` FROM `mysql`.`db` x JOIN `mysql`.`global_priv` g ON g.`User` = x.`User` AND g.`Host` = x.`Host` WHERE x.`Db` = '{escaped}' AND x.`Alter_routine_priv` = 'Y' AND x.`Host` <> '' AND x.`User` = '{user}' AND x.`Host` IN ('localhost')) DO"
            ),
            format!(
                "EXECUTE IMMEDIATE CONCAT('GRANT SHOW CREATE ROUTINE ON `{escaped}`.* TO ', QUOTE(r.`u`), '@', QUOTE(r.`h`));"
            ),
            "END FOR;".to_owned(),
            "END IF;".to_owned(),
        ]);
    }
    apply.extend(["END//".to_owned(), "DELIMITER ;".to_owned()]);
    [CLIENT, SESSION]
        .into_iter()
        .chain(JOURNAL)
        .map(str::to_owned)
        .chain([
            "DELIMITER ;".to_owned(),
            format!(
                "SELECT 'keel-row' AS `k`, HEX(`host`) AS `h` FROM `keel_agent`.`owned` WHERE `kind` = 'user' AND `name` = '{user}' AND `product` = 'panel' ORDER BY `host`;"
            ),
            "SELECT 'keel-end' AS `k`;".to_owned(),
        ])
        .chain([CLIENT, SESSION].into_iter().chain(JOURNAL).map(str::to_owned))
        .chain(apply)
        .collect()
}

fn created_database(name: &str) -> Vec<String> {
    journaled(
        &format!("CREATE DATABASE `{name}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;"),
        &format!(
            "REPLACE INTO `keel_agent`.`owned` (`kind`, `name`, `host`, `product`) VALUES ('database', '{name}', '', 'panel');"
        ),
    )
}

async fn sent(site: &Site, blocks: &[Vec<String>]) {
    let expected = blocks.concat();
    eventually(&format!("{} mariadb lines", expected.len()), async || {
        statements(site).len() >= expected.len()
    })
    .await;
    assert_eq!(statements(site), expected);
}

async fn created(harness: &Harness, who: Who, function: &str, params: Value) -> String {
    let reply = harness.call(who, function, params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

async fn state_of(harness: &Harness, table: &str, id: &str, state: &str) {
    let sql = format!("SELECT state FROM {table} WHERE id = '{id}'");
    eventually(&format!("{table} {id} in state {state}"), async || {
        rows(harness, &sql).await == [state]
    })
    .await;
}

fn covers(scope: &str, database: &str) -> bool {
    let mut chars = scope.chars();
    let mut pattern = Vec::new();
    while let Some(c) = chars.next() {
        pattern.push(match c {
            '\\' => chars.next(),
            '_' => None,
            other => Some(other),
        });
    }
    pattern.len() == database.chars().count()
        && pattern
            .iter()
            .zip(database.chars())
            .all(|(expected, c)| expected.is_none_or(|expected| expected == c))
}

fn refused_name(reply: &keel_testkit::Reply, key: &str) {
    let error = reply.error().expect("the name is refused");
    assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
    assert_eq!(error.fields[0].path, "name", "{error:?}");
    assert_eq!(error.fields[0].key.as_deref(), Some(key), "{error:?}");
}

async fn account(harness: &Harness, verb: &str, account: Id) -> Value {
    harness
        .call(
            Who::Reseller,
            &format!("keel.account.{verb}"),
            json!({ "id": account }),
        )
        .await
        .data()
        .cloned()
        .unwrap_or_else(|| panic!("keel.account.{verb} answers"))
}

#[tokio::test]
async fn a_database_and_user_are_created_with_quoted_identifiers() {
    let site = Site::new();
    let harness = composed(&site)
        .section(
            "hosting_database",
            json!({ "dumps_dir": site.path("dumps").display().to_string() }),
        )
        .boot()
        .await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;

    let wp = created(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "hp_alice_wp" }),
    )
    .await;
    state_of(&harness, "hosting_database", &wp, "active").await;
    let app = created(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "hp_alice_app", "password": PASSWORD, "databases": [wp] }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &app, "active").await;
    let mut expected = vec![
        created_database("hp_alice_wp"),
        journaled(
            "CREATE USER 'hp_alice_app'@'localhost' IDENTIFIED BY 'it\\'s a \\\"pass\\\\word\\\"';",
            "REPLACE INTO `keel_agent`.`owned` (`kind`, `name`, `host`, `product`) VALUES ('user', 'hp_alice_app', 'localhost', 'panel');",
        ),
        privileges(
            "hp_alice_app",
            "hp_alice_wp",
            "hp\\_alice\\_wp",
            Some(EVERY_RIGHT),
        ),
    ];
    sent(&site, &expected).await;
    let read = harness
        .call(Who::A1, "hosting.database.user.get", json!({ "id": app }))
        .await;
    assert_eq!(data(&read)["databases"], json!([wp]));
    assert!(data(&read).get("password").is_none(), "{:?}", data(&read));

    let blog = created(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "hp_alice_blog" }),
    )
    .await;
    state_of(&harness, "hosting_database", &blog, "active").await;
    for password in ["short".to_owned(), "a".repeat(129)] {
        let refused = harness
            .call(
                Who::A1,
                "hosting.database.user.edit",
                json!({ "id": app, "password": password, "databases": [wp] }),
            )
            .await;
        let error = refused.error().expect("the password is out of bounds");
        assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
        assert_eq!(error.fields[0].path, "password", "{error:?}");
    }
    let edited = harness
        .call(
            Who::A1,
            "hosting.database.user.edit",
            json!({ "id": app, "password": "an0ther pass", "databases": [blog] }),
        )
        .await;
    data(&edited);
    expected.extend([
        created_database("hp_alice_blog"),
        plain(&["ALTER USER 'hp_alice_app'@'localhost' IDENTIFIED BY 'an0ther pass';"]),
        privileges(
            "hp_alice_app",
            "hp_alice_blog",
            "hp\\_alice\\_blog",
            Some(EVERY_RIGHT),
        ),
        privileges("hp_alice_app", "hp_alice_wp", "hp\\_alice\\_wp", None),
    ]);
    sent(&site, &expected).await;

    let foreign = harness
        .call(
            Who::A2,
            "hosting.database.user.edit",
            json!({ "id": app, "databases": [] }),
        )
        .await;
    assert!(foreign.error().is_some());
    let busy = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": [alice] }))
        .await;
    let error = busy.error().expect("a user with databases stays");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("hosting.database.error.user_busy")
    );

    let backup = tempfile::tempdir().expect("a backup directory");
    let source = harness
        .registry()
        .contributions()
        .of::<BackupSource>()
        .find(|source| source.name() == "hosting_database.dumps")
        .expect("the databases are a backup source")
        .write_hook();
    source(BackupDir::new(
        "hosting_database.dumps",
        backup.path().to_owned(),
        Db::from_connection(harness.db().clone()),
        harness.data_dir(),
        harness.registry().services().clone(),
    ))
    .await
    .expect("every database is dumped");
    for name in ["hp_alice_blog", "hp_alice_wp"] {
        assert_eq!(
            fs::read_to_string(backup.path().join(format!("{name}.sql"))).expect("the dump"),
            format!("-- dump of {name}\n")
        );
        assert!(
            site.calls()
                .contains(&format!(
                    "mariadb-dump --single-transaction --skip-comments --default-character-set=utf8mb4 {name}"
                ))
        );
    }
    assert_eq!(
        fs::read_dir(site.path("dumps"))
            .expect("the dump root")
            .count(),
        0
    );

    let deleted = harness
        .call(Who::A1, "hosting.database.delete", json!({ "ids": [blog] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    expected.extend([
        plain(&[
            "GRANT SELECT ON `hp\\_alice\\_blog`.* TO 'hp_alice_app'@'localhost';",
            "REVOKE ALL PRIVILEGES ON `hp\\_alice\\_blog`.* FROM 'hp_alice_app'@'localhost';",
        ]),
        journaled(
            &format!(
                "{}\nDROP DATABASE IF EXISTS `hp_alice_blog`;\nDROP USER IF EXISTS 'keel.definer.hp_alice_blog'@'localhost';",
                rights_taken("hp\\\\_alice\\\\_blog")
            ),
            "DELETE FROM `keel_agent`.`owned` WHERE `kind` = 'database' AND `name` = 'hp_alice_blog';",
        ),
    ]);
    sent(&site, &expected).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_right_that_was_not_taken_back_first_does_not_keep_its_database() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let shop = created(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "hp_alice_shop" }),
    )
    .await;
    state_of(&harness, "hosting_database", &shop, "active").await;
    let app = created(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "hp_alice_app", "password": PASSWORD, "databases": [shop] }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &app, "active").await;
    eventually("the login reaches the database", async || {
        rows(&harness, "SELECT state FROM hosting_database_grant").await == ["active"]
    })
    .await;

    site.refuse_mariadb_once("ERROR 1205 (HY000) at line 3: Lock wait timeout exceeded");
    let deleted = harness
        .call(Who::A1, "hosting.database.delete", json!({ "ids": [shop] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    let sent = |line: &str| statements(&site).iter().any(|call| call == line);
    eventually("the database is dropped all the same", async || {
        sent("DROP DATABASE IF EXISTS `hp_alice_shop`;")
    })
    .await;
    assert!(sent(
        "REVOKE ALL PRIVILEGES ON `hp\\_alice\\_shop`.* FROM 'hp_alice_app'@'localhost';"
    ));
    gone_from(&harness, "hosting_database", &shop).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_name_outside_the_account_prefix_is_refused() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    let bob = create(&harness, Who::A2, "bob").await;
    state_becomes(&harness, &alice, "active").await;
    state_becomes(&harness, &bob, "active").await;

    for name in ["hp_bob_wp", "hp_nobody_wp", "hp_alice_w_p"] {
        let reply = harness
            .call(Who::A1, "hosting.database.create", json!({ "name": name }))
            .await;
        refused_name(&reply, "hosting.database.error.prefix");
        let reply = harness
            .call(
                Who::A1,
                "hosting.database.user.create",
                json!({ "name": name, "password": "long enough" }),
            )
            .await;
        refused_name(&reply, "hosting.database.error.prefix");
    }
    for name in [
        "wp",
        "mysql",
        "hp_alice_wp`; DROP DATABASE mysql; --",
        "hp_alice_WP",
    ] {
        let reply = harness
            .call(Who::A1, "hosting.database.create", json!({ "name": name }))
            .await;
        assert_eq!(
            reply.error().expect("the name is refused").code,
            ErrorCode::Validation,
            "{name}"
        );
    }
    let theirs = created(
        &harness,
        Who::A2,
        "hosting.database.create",
        json!({ "name": "hp_bob_wp" }),
    )
    .await;
    let reply = harness
        .call(
            Who::A1,
            "hosting.database.user.create",
            json!({ "name": "hp_alice_app", "password": "long enough", "databases": [theirs] }),
        )
        .await;
    let error = reply.error().expect("a foreign database is refused");
    assert_eq!(error.fields[0].path, "databases", "{error:?}");
    let taken = harness
        .call(
            Who::A2,
            "hosting.database.create",
            json!({ "name": "hp_bob_wp" }),
        )
        .await;
    refused_name(&taken, "hosting.database.error.exists");
    state_of(&harness, "hosting_database", &theirs, "active").await;
    sent(&site, &[created_database("hp_bob_wp")]).await;
    let before = site.calls().len();

    let host = harness
        .registry()
        .services()
        .get::<dyn HostExecutor>()
        .expect("the host module provides the executor");
    let origin = Origin::installation("panel", "outside-the-prefix");
    for database in ["mysql", "hp_", "hp_a`b"] {
        let refused = host
            .on(origin.clone())
            .op::<_, Value>(
                "mariadb.exec",
                &json!({ "statement": "database.drop", "database": database }),
            )
            .await
            .expect_err("the agent refuses a name outside the product prefix");
        assert_eq!(refused.key(), "host.error.policy", "{database}");
    }
    let refused = host
        .on(Origin::installation("dns", "outside-the-prefix"))
        .op::<_, Value>(
            "mariadb.exec",
            &json!({ "statement": "database.create", "database": "hp_bob_x" }),
        )
        .await
        .expect_err("a product without a user prefix reaches no database");
    assert_eq!(refused.key(), "host.error.policy");
    assert_eq!(site.calls().len(), before);
    harness.finish().await;
}

#[tokio::test]
async fn a_grant_reaches_no_database_of_another_account() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a_b = create(&harness, Who::A1, "a_b").await;
    let aab = create(&harness, Who::A2, "aab").await;
    state_becomes(&harness, &a_b, "active").await;
    state_becomes(&harness, &aab, "active").await;

    let mine = created(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "hp_a_b_c" }),
    )
    .await;
    state_of(&harness, "hosting_database", &mine, "active").await;
    let theirs = created(
        &harness,
        Who::A2,
        "hosting.database.create",
        json!({ "name": "hp_aab_c" }),
    )
    .await;
    state_of(&harness, "hosting_database", &theirs, "active").await;
    let login = created(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "hp_a_b_x", "password": "long enough", "databases": [mine] }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;

    let grant = format!("GRANT {EVERY_RIGHT} ON `hp\\_a\\_b\\_c`.* TO 'hp_a_b_x'@'localhost';");
    sent(
        &site,
        &[
            created_database("hp_a_b_c"),
            created_database("hp_aab_c"),
            journaled(
                "CREATE USER 'hp_a_b_x'@'localhost' IDENTIFIED BY 'long enough';",
                "REPLACE INTO `keel_agent`.`owned` (`kind`, `name`, `host`, `product`) VALUES ('user', 'hp_a_b_x', 'localhost', 'panel');",
            ),
            privileges("hp_a_b_x", "hp_a_b_c", "hp\\_a\\_b\\_c", Some(EVERY_RIGHT)),
        ],
    )
    .await;
    assert!(site.calls().contains(&grant));
    let scope = grant
        .split('`')
        .nth(1)
        .expect("the database scope is quoted");
    assert!(covers(scope, "hp_a_b_c"));
    assert!(!covers(scope, "hp_aab_c"));
    assert!(covers("hp_a_b_c", "hp_aab_c"));
    harness.finish().await;
}

#[tokio::test]
async fn deleting_the_account_drops_its_databases() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = create(&harness, Who::A1, "alice").await;
    let bob = create(&harness, Who::A2, "bob").await;
    state_becomes(&harness, &alice, "active").await;
    state_becomes(&harness, &bob, "active").await;
    let wp = created(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "hp_alice_wp" }),
    )
    .await;
    state_of(&harness, "hosting_database", &wp, "active").await;
    let app = created(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "hp_alice_app", "password": PASSWORD, "databases": [wp] }),
    )
    .await;
    let theirs = created(
        &harness,
        Who::A2,
        "hosting.database.create",
        json!({ "name": "hp_bob_wp" }),
    )
    .await;
    state_of(&harness, "hosting_database", &wp, "active").await;
    state_of(&harness, "hosting_database_user", &app, "active").await;
    state_of(&harness, "hosting_database", &theirs, "active").await;

    assert_eq!(
        account(&harness, "suspend", a1).await["changed"],
        json!(true)
    );
    state_of(&harness, "hosting_database_user", &app, "suspended").await;
    eventually("hp_alice_app is locked", async || {
        statements(&site)
            .contains(&"ALTER USER 'hp_alice_app'@'localhost' ACCOUNT LOCK;".to_owned())
    })
    .await;
    assert_eq!(
        account(&harness, "resume", a1).await["changed"],
        json!(true)
    );
    state_of(&harness, "hosting_database_user", &app, "active").await;
    eventually("hp_alice_app is unlocked", async || {
        statements(&site)
            .contains(&"ALTER USER 'hp_alice_app'@'localhost' ACCOUNT UNLOCK;".to_owned())
    })
    .await;

    let queued = account(&harness, "delete", a1).await;
    let task: Id = queued["task"]["id"]
        .as_str()
        .expect("the task id")
        .parse()
        .expect("a ulid");
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    let state = tokio::time::timeout(PATIENCE, drain.wait(task))
        .await
        .expect("the job ends in time")
        .expect("the state is read");
    let detail = harness
        .call(Who::Reseller, "task.get", json!({ "id": task }))
        .await;
    assert_eq!(state, TaskState::Done, "{}", data(&detail));
    assert!(
        data(&detail)["logTail"].to_string().contains(&format!(
            "removed 1 database(s) and 1 database user(s) of account {a1}"
        )),
        "{}",
        data(&detail)
    );
    eventually(
        "the databases and users of the account are dropped",
        async || {
            let lines = statements(&site);
            lines.contains(&"DROP USER IF EXISTS 'hp_alice_app'@'localhost';".to_owned())
                && lines.contains(&"DROP DATABASE IF EXISTS `hp_alice_wp`;".to_owned())
        },
    )
    .await;
    assert!(
        !statements(&site)
            .iter()
            .any(|line| line.contains("hp_bob_wp") && line.starts_with("DROP"))
    );
    eventually("the hosting user of the account is removed", async || {
        site.passwd_line("hp_alice").is_none()
    })
    .await;
    assert_eq!(
        rows(&harness, "SELECT name FROM hosting_database ORDER BY name").await,
        ["hp_bob_wp"]
    );
    assert!(
        rows(&harness, "SELECT name FROM hosting_database_user")
            .await
            .is_empty()
    );
    harness.finish().await;
}

async fn seed(harness: &Harness, table: &str, owner: &str, name: &str, state: &str) -> String {
    let id = Id::generate().to_string();
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            format!("INSERT INTO {table} (id, account_id, user_id, name, state, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, now(), now())"),
            [
                id.as_str().into(),
                harness.fixtures().accounts.a1.to_string().into(),
                owner.into(),
                name.into(),
                state.into(),
            ],
        ))
        .await
        .expect("a row made before on_host");
    id
}

#[tokio::test]
async fn a_row_left_pending_by_a_restart_becomes_an_interrupted_error_and_others_stay() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let mut ids = Vec::new();
    for (table, name, state) in [
        ("hosting_database", "hp_alice_wp", "pending"),
        ("hosting_database", "hp_alice_kept", "active"),
        ("hosting_database_user", "hp_alice_app", "pending"),
        ("hosting_database_user", "hp_alice_old", "suspended"),
    ] {
        ids.push(seed(&harness, table, &alice, name, state).await);
    }
    let [wp, kept, app, old] = ids.try_into().expect("four rows");
    let unmade = seed(
        &harness,
        "hosting_database_user",
        &alice,
        "hp_alice_zero",
        "error",
    )
    .await;
    execute(
        &harness,
        &format!("UPDATE hosting_database_user SET on_host = false WHERE id = '{unmade}'"),
    )
    .await;
    for (login, base, state) in [
        (&unmade, &kept, "pending"),
        (&app, &kept, "pending"),
        (&old, &kept, "pending"),
        (&old, &wp, "active"),
    ] {
        execute(&harness, &format!("INSERT INTO hosting_database_grant (database_user_id, database_id, can_read, state, detail) VALUES ('{login}', '{base}', true, '{state}', 'said before')")).await;
    }
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    let stored = "SELECT name || ' ' || state || ' ' || coalesce(error, '-') || ' ' || coalesce(on_host::text, 'unknown') FROM (SELECT name, state, error, on_host FROM hosting_database UNION ALL SELECT name, state, error, on_host FROM hosting_database_user) AS r ORDER BY name";
    assert_eq!(
        rows(&harness, stored).await,
        [
            "hp_alice_app error hosting.database.error.interrupted unknown",
            "hp_alice_kept active - unknown",
            "hp_alice_old suspended - unknown",
            "hp_alice_wp error hosting.database.error.interrupted unknown",
            "hp_alice_zero error - false",
        ]
    );
    let granted = "SELECT login.name || ' ' || base.name || ' ' || held.state || ' ' || coalesce(held.error, '-') || ' ' || coalesce(held.detail, '-') FROM hosting_database_grant AS held JOIN hosting_database AS base ON base.id = held.database_id JOIN hosting_database_user AS login ON login.id = held.database_user_id ORDER BY 1";
    assert_eq!(
        rows(&harness, granted).await,
        [
            "hp_alice_app hp_alice_kept error hosting.database.error.interrupted -",
            "hp_alice_old hp_alice_kept error hosting.database.error.interrupted -",
            "hp_alice_old hp_alice_wp active - said before",
            "hp_alice_zero hp_alice_kept pending - said before",
        ]
    );
    for (function, params) in [
        ("hosting.database.user.apply", json!({ "id": old })),
        (
            "hosting.database.user.repair",
            json!({ "id": app, "password": PASSWORD }),
        ),
    ] {
        data(&harness.call(Who::A1, function, params).await);
    }
    eventually("both rights are sent again", async || {
        let held = rows(&harness, granted).await;
        held[..2]
            == [
                "hp_alice_app hp_alice_kept active - -",
                "hp_alice_old hp_alice_kept active - -",
            ]
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_login_made_while_its_account_is_suspended_is_locked_by_its_own_hook() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let one = created(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "hp_alice_one", "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &one, "active").await;

    site.hold("mariadb");
    let two = created(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "hp_alice_two", "password": PASSWORD }),
    )
    .await;
    eventually("the agent makes hp_alice_two", async || {
        site.held("mariadb")
    })
    .await;
    assert_eq!(
        account(&harness, "suspend", a1).await["changed"],
        json!(true)
    );
    state_of(&harness, "hosting_database_user", &one, "suspended").await;
    site.release("mariadb");

    state_of(&harness, "hosting_database_user", &two, "suspended").await;
    eventually("hp_alice_two is locked", async || {
        statements(&site)
            .contains(&"ALTER USER 'hp_alice_two'@'localhost' ACCOUNT LOCK;".to_owned())
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_row_made_before_on_host_sends_the_drop_in_active_and_in_error() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let mut databases = Vec::new();
    let mut logins = Vec::new();
    for state in ["active", "error"] {
        databases.push(
            seed(
                &harness,
                "hosting_database",
                &alice,
                &format!("hp_alice_d{state}"),
                state,
            )
            .await,
        );
        logins.push(
            seed(
                &harness,
                "hosting_database_user",
                &alice,
                &format!("hp_alice_l{state}"),
                state,
            )
            .await,
        );
    }
    for (function, ids) in [
        ("hosting.database.delete", &databases),
        ("hosting.database.user.delete", &logins),
    ] {
        let deleted = harness.call(Who::A1, function, json!({ "ids": ids })).await;
        assert_eq!(data(&deleted)["deleted"], json!(2), "{function}");
    }
    eventually("every row of unknown answer is dropped", async || {
        let lines = statements(&site);
        ["active", "error"].iter().all(|state| {
            lines.contains(&format!("DROP DATABASE IF EXISTS `hp_alice_d{state}`;"))
                && lines.contains(&format!(
                    "DROP USER IF EXISTS 'hp_alice_l{state}'@'localhost';"
                ))
        })
    })
    .await;
    for (table, ids) in [
        ("hosting_database", &databases),
        ("hosting_database_user", &logins),
    ] {
        for id in ids {
            gone_from(&harness, table, id).await;
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn two_deletions_of_one_database_at_once_send_one_drop() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let wp = created(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "hp_alice_wp" }),
    )
    .await;
    state_of(&harness, "hosting_database", &wp, "active").await;
    let app = created(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "hp_alice_app", "password": PASSWORD, "databases": [wp] }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &app, "active").await;

    let held = harness
        .db()
        .begin()
        .await
        .expect("a transaction of the test");
    held.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT 1 FROM hosting_database WHERE id = $1 FOR UPDATE",
        [wp.as_str().into()],
    ))
    .await
    .expect("the row of the database is held");
    let delete = || harness.call(Who::A1, "hosting.database.delete", json!({ "ids": [wp] }));
    let watched = &harness;
    let (first, second, ()) = tokio::join!(delete(), delete(), async move {
        eventually("both deletions wait for a row", async || {
            rows(watched, WAITING).await == ["2"]
        })
        .await;
        held.commit()
            .await
            .expect("the row of the database is let go");
    });
    let total = data(&first)["deleted"].as_u64().expect("a count")
        + data(&second)["deleted"].as_u64().expect("a count");
    assert!((1..=2).contains(&total), "{total}");

    let drops = || {
        statements(&site)
            .into_iter()
            .filter(|line| line == "DROP DATABASE IF EXISTS `hp_alice_wp`;")
            .count()
    };
    gone_from(&harness, "hosting_database", &wp).await;
    let after = created(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "hp_alice_after" }),
    )
    .await;
    state_of(&harness, "hosting_database", &after, "active").await;
    assert_eq!(drops(), 1, "{:#?}", site.calls());
    harness.finish().await;
}

fn position(site: &Site, line: &str) -> Option<usize> {
    statements(site).iter().rposition(|sent| sent == line)
}

#[tokio::test]
async fn a_new_password_leaves_only_while_the_row_of_its_login_is_held() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let app = created(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "hp_alice_app", "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &app, "active").await;

    site.hold("mariadb");
    data(
        &harness
            .call(
                Who::A1,
                "hosting.database.user.edit",
                json!({ "id": app, "password": "fresh pass" }),
            )
            .await,
    );
    eventually("the agent sets the password", async || site.held("mariadb")).await;
    let (watched, held) = (&harness, &site);
    let (deleted, ()) = tokio::join!(
        harness.call(
            Who::A1,
            "hosting.database.user.delete",
            json!({ "ids": [app] })
        ),
        async move {
            eventually(
                "the deletion waits for the row the password holds",
                async || rows(watched, WAITING).await == ["1"],
            )
            .await;
            held.release("mariadb");
        }
    );
    assert_eq!(data(&deleted)["deleted"], json!(1));
    let dropped = "DROP USER IF EXISTS 'hp_alice_app'@'localhost';";
    eventually("hp_alice_app is dropped", async || {
        position(&site, dropped).is_some()
    })
    .await;
    let password = "ALTER USER 'hp_alice_app'@'localhost' IDENTIFIED BY 'fresh pass';";
    assert!(
        position(&site, password) < position(&site, dropped),
        "{:#?}",
        statements(&site)
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_lock_that_reaches_the_agent_after_a_resumption_follows_the_row_as_it_is_then() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let app = created(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "hp_alice_app", "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &app, "active").await;

    site.hold("mariadb");
    assert_eq!(
        account(&harness, "suspend", a1).await["changed"],
        json!(true)
    );
    eventually("the agent locks hp_alice_app", async || {
        site.held("mariadb")
    })
    .await;
    assert_eq!(
        account(&harness, "resume", a1).await["changed"],
        json!(true)
    );
    eventually(
        "the resumption waits for the row the lock holds",
        async || rows(&harness, WAITING).await == ["1"],
    )
    .await;
    site.release("mariadb");

    state_of(&harness, "hosting_database_user", &app, "active").await;
    let (lock, unlock) = (
        "ALTER USER 'hp_alice_app'@'localhost' ACCOUNT LOCK;",
        "ALTER USER 'hp_alice_app'@'localhost' ACCOUNT UNLOCK;",
    );
    eventually("hp_alice_app is unlocked", async || {
        position(&site, unlock).is_some()
    })
    .await;
    assert!(
        position(&site, lock) < position(&site, unlock),
        "{:#?}",
        statements(&site)
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_login_still_being_made_refuses_a_password_and_grants() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let wp = created(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "hp_alice_wp" }),
    )
    .await;
    state_of(&harness, "hosting_database", &wp, "active").await;

    site.hold("mariadb");
    let app = created(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "hp_alice_app", "password": PASSWORD }),
    )
    .await;
    eventually("the agent makes hp_alice_app", async || {
        site.held("mariadb")
    })
    .await;
    for change in [
        json!({ "id": app, "password": "fresh pass" }),
        json!({ "id": app, "databases": [wp] }),
    ] {
        let reply = harness
            .call(Who::A1, "hosting.database.user.edit", change)
            .await;
        let error = reply.error().expect("the login is still being made");
        assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
        assert_eq!(
            error.key, "hosting.database.error.user_pending",
            "{error:?}"
        );
    }
    data(
        &harness
            .call(Who::A1, "hosting.database.user.edit", json!({ "id": app }))
            .await,
    );
    site.release("mariadb");
    state_of(&harness, "hosting_database_user", &app, "active").await;
    assert!(
        rows(&harness, "SELECT database_id FROM hosting_database_grant")
            .await
            .is_empty()
    );
    harness.finish().await;
}
