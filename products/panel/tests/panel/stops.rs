use std::fs;
use std::path::Path;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::db_drops::{LOGINS, gone_from, turn};
use crate::db_network::{made, refused, state_of};
use crate::support::{Site, composed_data, create, data, eventually, rows, run_job, state_becomes};
use crate::unassigned::hex;

const SETTLED: &str =
    "SELECT count(*)::text FROM keel_outbox WHERE type = 'keel.component.settled'";
const DATABASES: &str = "hosting.database";
const SIZES: &str = "hosting_database.sizes";
const DUMPS: &str = "hosting_database.dumps";
const UNDUMPED: &str = "hosting_database.undumped";
const LOCK: &str = "ALTER USER 'hp_alice_app'@'localhost' ACCOUNT LOCK;";
const REMOTE: &str = "INSERT INTO hosting_database_server (id, name, kind, via, host, port, login, password_enc, tls, state, created_at, updated_at) VALUES ('remote', 'Remote', 'postgresql', 'network', 'db.example.net', 5432, 'keel', 'sealed', 'off', 'connected', now(), now()) RETURNING id";

pub(crate) async fn preview(harness: &Harness, id: &str) -> Value {
    let ids = json!({ "ids": [id] });
    let reply = harness
        .call(Who::Admin, "keel.component.preview", ids)
        .await;
    data(&reply).clone()
}

pub(crate) async fn switch(harness: &Harness, verb: &str, id: &str) -> Value {
    let before = rows(harness, SETTLED).await;
    let function = format!("keel.component.{verb}");
    let ids = json!({ "ids": [id] });
    let pressed = harness.call(Who::Admin, &function, ids).await;
    let services = data(&pressed)["services"].clone();
    eventually(&format!("{id} is {verb}"), async || {
        rows(harness, SETTLED).await != before
    })
    .await;
    services
}

async fn database(harness: &Harness, name: &str) -> String {
    let params = json!({ "name": name });
    let id = made(harness, Who::A1, "hosting.database.create", params).await;
    state_of(harness, "hosting_database", &id, "active").await;
    id
}

pub(crate) async fn furnished(harness: &Harness) -> String {
    let alice = create(harness, Who::A1, "alice").await;
    state_becomes(harness, &alice, "active").await;
    let base = database(harness, "hp_alice_wp").await;
    let login = json!({ "name": "hp_alice_app", "password": "long enough", "databases": [base] });
    let login = made(harness, Who::A1, "hosting.database.user.create", login).await;
    state_of(harness, LOGINS, &login, "active").await;
    login
}

pub(crate) fn source<'a>(
    harness: &'a Harness,
    root: &Path,
    name: &str,
) -> (&'a BackupSource, BackupDir) {
    let source = harness
        .registry()
        .contributions()
        .of::<BackupSource>()
        .find(|source| source.name() == name)
        .unwrap_or_else(|| panic!("{name} is not a backup source"));
    let path = root.join(name);
    fs::create_dir_all(&path).expect("the directory of a source");
    let dir = BackupDir::new(
        name,
        path,
        Db::from_connection(harness.db().clone()),
        harness.data_dir(),
        harness.registry().services().clone(),
    );
    (source, dir)
}

#[tokio::test]
async fn a_login_suspended_while_the_databases_are_off_is_locked_when_they_are_on_and_the_account_goes_after_that()
 {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let login = furnished(&harness).await;
    rows(&harness, REMOTE).await;

    let told = preview(&harness, DATABASES).await;
    assert_eq!(
        told["banner"],
        "mariadb stops now and stays stopped after a restart of the server. Databases, their users and passwords are kept. Databases on other servers keep working, and so does the database of the panel."
    );
    assert_eq!(
        told["items"].as_array().expect("items")[..4],
        [
            "1 database on this server no longer answers",
            "Databases on this server that are not in the panel stop too",
            "Backups of the sites whose users have databases here are paused",
            "Backups of the panel are made without these databases",
        ]
    );
    assert_eq!(switch(&harness, "off", DATABASES).await, json!(["mariadb"]));

    turn(&harness, "suspend").await;
    run_job(&harness, SIZES).await;
    let owed = format!("SELECT state || ' ' || behind::text FROM {LOGINS} WHERE id = '{login}'");
    assert_eq!(rows(&harness, &owed).await, ["suspended true"]);
    let remote = "SELECT state FROM hosting_database_server WHERE id = 'remote'";
    assert_eq!(rows(&harness, remote).await, ["connected"]);
    let account = json!({ "id": harness.fixtures().accounts.a1 });
    let delete = async || {
        harness
            .call(Who::Reseller, "keel.account.delete", account.clone())
            .await
    };
    for origin in ["adopted", "created"] {
        assert_eq!(
            refused(&delete().await),
            (
                ErrorCode::Conflict,
                "hosting.database.error.account_turned_off".to_owned(),
                None
            )
        );
        for table in ["hosting_database", LOGINS] {
            let origin = format!("UPDATE {table} SET origin = '{origin}' RETURNING id");
            rows(&harness, &origin).await;
        }
    }

    let other = format!(
        "INSERT INTO {LOGINS} (id, account_id, user_id, server_id, name, hosts, origin, state, behind, created_at, updated_at) SELECT 'other', '{}', user_id, server_id, 'hp_aaa', hosts, origin, 'active', true, now(), now() FROM {LOGINS} WHERE id = '{login}' RETURNING id",
        harness.fixtures().accounts.a2
    );
    rows(&harness, &other).await;
    fs::write(site.path("mute-status"), "").expect("one silence of systemctl");
    switch(&harness, "on", DATABASES).await;
    assert!(!site.path("mute-status").exists());
    assert_eq!(rows(&harness, &owed).await, ["suspended false"]);
    let calls = site.calls();
    let at = |line: &str| {
        calls
            .iter()
            .position(|call| call == line)
            .unwrap_or_else(|| panic!("{line} in {calls:?}"))
    };
    let off = at("systemctl disable --now mariadb");
    let on = at("systemctl enable --now mariadb");
    let measured = |call: &String| call.contains("max_statement_time");
    assert!(!calls[off..on].iter().any(measured), "{calls:?}");
    let unlock = at("ALTER USER 'hp_aaa'@'localhost' ACCOUNT UNLOCK;");
    assert!(on < unlock, "{calls:?}");
    assert!(
        calls[on..unlock].iter().any(|call| call == LOCK),
        "{calls:?}"
    );
    let other = format!("DELETE FROM {LOGINS} WHERE id = 'other' RETURNING id");
    rows(&harness, &other).await;

    data(&delete().await);
    eventually("the account leaves nothing behind", async || {
        site.calls()
            .contains(&"DROP DATABASE IF EXISTS `hp_alice_wp`;".to_owned())
            && site.passwd_line("hp_alice").is_none()
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_database_a_restore_did_not_bring_back_fails_only_when_the_server_does_not_have_it() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let mut left = Vec::new();
    for name in ["hp_alice_here", "hp_alice_lost"] {
        let id = database(&harness, name).await;
        left.push(json!({ "id": id, "name": name }));
    }
    switch(&harness, "off", DATABASES).await;

    let root = tempfile::tempdir().expect("the sources of an archive");
    let (undumped, dir) = source(&harness, root.path(), UNDUMPED);
    let list = json!({ "reason": "turned_off", "databases": left });
    fs::write(dir.path().join("databases.json"), list.to_string()).expect("the list");
    let restore = undumped
        .restore_hook()
        .expect("the list of databases is restored");
    restore(dir).await.expect("the databases are marked");
    let states =
        "SELECT concat_ws(' ', name, state, error, undumped) FROM hosting_database ORDER BY name";
    let marked = ["hp_alice_here active t", "hp_alice_lost active t"];
    assert_eq!(rows(&harness, states).await, marked);

    let unmark = "UPDATE hosting_database SET undumped = false RETURNING id";
    assert_eq!(rows(&harness, unmark).await.len(), 2);
    let without = tempfile::tempdir().expect("the sources of an archive without customer data");
    let (undumped, dir) = source(&harness, without.path(), UNDUMPED);
    let dir = dir.with_customer_data(false);
    (undumped.write_hook())(dir.clone())
        .await
        .expect("the databases are listed");
    let list = fs::read(dir.path().join("databases.json")).expect("the list");
    let list: Value = serde_json::from_slice(&list).expect("a list in JSON");
    assert_eq!(list, json!({ "reason": "omitted", "databases": left }));
    let restore = undumped.restore_hook().expect("a restore hook");
    restore(dir).await.expect("the databases are marked again");
    assert_eq!(rows(&harness, states).await, marked);

    assert_eq!(rows(&harness, unmark).await.len(), 2);
    let whole = tempfile::tempdir().expect("the sources of an archive with customer data");
    let (undumped, dir) = source(&harness, whole.path(), UNDUMPED);
    (undumped.write_hook())(dir.clone())
        .await
        .expect("nothing to list");
    assert!(!dir.path().join("databases.json").exists());
    let restore = undumped.restore_hook().expect("a restore hook");
    restore(dir)
        .await
        .expect("a copy with the data of customers");
    assert_eq!(rows(&harness, states).await, marked);

    assert_eq!(rows(&harness, unmark).await.len(), 2);
    let forgotten = [("hosting_database".to_owned(), "undumped".to_owned())];
    assert_eq!(undumped.forgotten(), forgotten);
    let forget = "UPDATE hosting_database SET undumped = DEFAULT RETURNING id";
    assert_eq!(rows(&harness, forget).await.len(), 2);
    assert_eq!(
        rows(&harness, states).await,
        marked,
        "an archive without the list"
    );
    let (dumps, _) = source(&harness, without.path(), DUMPS);
    assert!(dumps.has_customer_data());

    let here = hex("hp_alice_here");
    let answer = format!("keel-row\tunassigned\t{here}\t4096\nkeel-end\n");
    fs::write(site.path("mariadb-databases"), answer).expect("the databases of the server");
    let before = site.calls().len();
    switch(&harness, "on", DATABASES).await;
    assert_eq!(
        rows(&harness, states).await,
        [
            "hp_alice_here active f",
            "hp_alice_lost error hosting.database.error.no_dump f",
        ]
    );
    let calls = site.calls()[before..].to_vec();
    let touched = |call: &String| call.contains("hp_alice_");
    assert!(!calls.iter().any(touched), "{calls:?}");
    harness.finish().await;
}

#[tokio::test]
async fn while_mariadb_outlives_its_component_a_lock_goes_out_and_an_unlock_waits() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let login = furnished(&harness).await;
    let state = format!("SELECT state || ' ' || behind::text FROM {LOGINS} WHERE id = '{login}'");
    let stuck = site.path("stuck-mariadb");
    fs::write(&stuck, "").expect("mariadb does not stop");
    switch(&harness, "off", DATABASES).await;
    let off = site.calls().len();

    site.refuse_mariadb_once("ERROR 1396 (HY000) at line 3: Operation ALTER USER failed");
    turn(&harness, "suspend").await;
    eventually("the lock is refused", async || {
        !site.path("mariadb-refusal").exists()
    })
    .await;
    assert_eq!(rows(&harness, &state).await, ["suspended true"]);
    run_job(&harness, SIZES).await;
    assert_eq!(rows(&harness, &state).await, ["suspended false"]);
    let locks = || site.calls().iter().filter(|call| *call == LOCK).count();
    let sent = locks();
    for (from, to) in [("suspended", "error"), ("error", "suspended")] {
        let turned = format!(
            "UPDATE {LOGINS} SET state = '{to}' WHERE id = '{login}' AND state = '{from}' RETURNING id"
        );
        assert_eq!(rows(&harness, &turned).await, [login.as_str()]);
        run_job(&harness, SIZES).await;
        assert_eq!(rows(&harness, &state).await, [format!("{to} false")]);
        assert_eq!(locks(), sent + 1, "{to}");
    }
    turn(&harness, "resume").await;
    run_job(&harness, SIZES).await;
    assert_eq!(rows(&harness, &state).await, ["active true"]);
    let calls = site.calls()[off..].to_vec();
    let other = |call: &String| call.contains(" UNLOCK;") || call.contains("max_statement_time");
    assert!(!calls.iter().any(other), "{calls:?}");
    switch(&harness, "on", DATABASES).await;
    assert_eq!(rows(&harness, &state).await, ["active false"]);

    fs::remove_file(&stuck).expect("mariadb stops again");
    switch(&harness, "off", DATABASES).await;
    for table in ["hosting_database", LOGINS] {
        let never = format!("UPDATE {table} SET state = 'error', on_host = false RETURNING id");
        rows(&harness, &never).await;
    }
    let account = json!({ "id": harness.fixtures().accounts.a1 });
    let deleted = harness
        .call(Who::Reseller, "keel.account.delete", account)
        .await;
    data(&deleted);
    gone_from(&harness, LOGINS, &login).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_backup_leaves_out_what_follows_the_stop_of_mariadb_and_fails_when_mariadb_failed() {
    let site = Site::new();
    let dumps = json!({ "dumps_dir": site.path("dumps").display().to_string() });
    let harness = composed_data(&site)
        .section("hosting_database", dumps)
        .boot()
        .await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let mut left = Vec::new();
    for name in ["hp_alice_a", "hp_alice_b", "hp_alice_c"] {
        let id = database(&harness, name).await;
        left.push(json!({ "id": id, "name": name }));
    }
    let root = tempfile::tempdir().expect("the sources of an archive");
    let list = root.path().join(UNDUMPED).join("databases.json");
    let write = async || {
        source(&harness, root.path(), UNDUMPED);
        let (dumps, dir) = source(&harness, root.path(), DUMPS);
        (dumps.write_hook())(dir).await
    };

    let crash =
        ["failed-mariadb", "stopped-mariadb", "disabled-mariadb"].map(|name| site.path(name));
    for flag in &crash {
        fs::write(flag, "").expect("mariadb crashed");
    }
    let error = write()
        .await
        .expect_err("a crash is not a component that is off");
    assert_eq!(error.key(), "host.error.exec_failed");
    assert!(!list.exists());
    for flag in &crash {
        fs::remove_file(flag).expect("mariadb runs again");
    }

    let stopping = ["stopping-mariadb", "disabled-mariadb"].map(|name| site.path(name));
    for flag in &stopping {
        fs::write(flag, "").expect("mariadb is stopping");
    }
    let before = site.calls().len();
    write().await.expect("every database is left out");
    let dumped = |call: &String| call.starts_with("mariadb-dump");
    let calls = site.calls()[before..].to_vec();
    assert!(!calls.iter().any(dumped), "{calls:?}");
    let named = fs::read(&list).expect("the list of databases");
    let named: Value = serde_json::from_slice(&named).expect("a list of databases");
    assert_eq!(named, json!({ "reason": "turned_off", "databases": left }));
    for flag in &stopping {
        fs::remove_file(flag).expect("mariadb runs again");
    }

    left.remove(0);
    fs::write(site.path("stops-at-hp_alice_b"), "").expect("mariadb stops at the second dump");
    write().await.expect("the rest is left out");
    let names: Vec<String> = fs::read_dir(root.path().join(DUMPS))
        .expect("the dumps")
        .map(|entry| {
            let entry = entry.expect("a dump");
            entry.file_name().to_string_lossy().into_owned()
        })
        .collect();
    assert_eq!(names, ["hp_alice_a.sql"]);
    let list = fs::read(&list).expect("the list of databases");
    let list: Value = serde_json::from_slice(&list).expect("a list of databases");
    assert_eq!(list, json!({ "reason": "turned_off", "databases": left }));
    harness.finish().await;
}
