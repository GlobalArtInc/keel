use std::fs;
use std::path::Path;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::components::descriptor;
use crate::db_drops::{LOGINS, turn};
use crate::db_network::{refused, state_of};
use crate::stops::{furnished, source};
use crate::support::{Site, composed_data, data, eventually, rows, run_job};
use crate::unassigned::hex;

const SOURCE: &str = "hosting_database.logins";
const FILE: &str = "logins.json";
const SIZES: &str = "hosting_database.sizes";
const GET: &str = "hosting.database.user.get";
const EDIT: &str = "hosting.database.user.edit";
const REPAIR: &str = "hosting.database.user.repair";
const NAME: &str = "hp_alice_app";
const METHOD: &str = "mysql_native_password";
const SECRET: &str = "*6BB4837EB74329105EE4568DDA7DC67ED2CA2AD9";
const STATE: &str = "SELECT concat_ws(' ', state, error, on_host, uncompared, kept_secret_enc IS NOT NULL) FROM hosting_database_user";
const SEALED: &str = "SELECT coalesce(kept_secret_enc, '') FROM hosting_database_user";
const FORGET: &str = "UPDATE hosting_database_user SET uncompared = DEFAULT RETURNING id";
const GRANTS: &str = "SELECT state FROM hosting_database_grant";
const FORMER: &str = "CREATE USER 'hp_alice_app'@'localhost' IDENTIFIED VIA mysql_native_password USING '*6BB4837EB74329105EE4568DDA7DC67ED2CA2AD9';";
const TYPED: &str = "CREATE USER 'hp_alice_app'@'localhost' IDENTIFIED BY 'typed again';";
const CHANGED: &str = "ALTER USER 'hp_alice_app'@'localhost' IDENTIFIED BY 'typed again';";
const LOCKED: &str = "ALTER USER 'hp_alice_app'@'localhost' ACCOUNT LOCK;";
const LOST: &str = "ERROR 2013 (HY000) at line 9: Lost connection to server";
const TAKEN: &str =
    "ERROR 1396 (HY000) at line 9: Operation CREATE USER failed for 'hp_alice_app'@'localhost'";

fn answer(site: &Site, file: &str, rows: &[String]) {
    let mut text: String = rows
        .iter()
        .map(|row| format!("keel-row\t{row}\n"))
        .collect();
    text.push_str("keel-end\n");
    fs::write(site.path(file), text).expect("an answer of MariaDB");
}

fn told(site: &Site) {
    let row = format!("{}\t{}\t{}\t0", hex(NAME), hex(METHOD), hex(SECRET));
    answer(site, "mariadb-secrets", &[row]);
    answer(site, "mariadb-databases", &[]);
}

fn listed(site: &Site) {
    let row = format!("{}\t{}\t1", hex(NAME), hex("localhost"));
    answer(site, "mariadb-logins", &[row]);
}

async fn written(harness: &Harness, root: &Path) -> Value {
    let (logins, dir) = source(harness, root, SOURCE);
    let dir = dir.with_customer_data(false);
    (logins.write_hook())(dir.clone())
        .await
        .expect("the backup is made whatever MariaDB answers");
    let list = fs::read(dir.path().join(FILE)).expect("the list of logins");
    serde_json::from_slice(&list).expect("a list in JSON")
}

async fn restored(harness: &Harness, root: &Path) {
    rows(harness, FORGET).await;
    let (logins, dir) = source(harness, root, SOURCE);
    let restore = logins.restore_hook().expect("the logins are restored");
    restore(dir)
        .await
        .expect("a restore goes on whatever the list holds");
}

async fn absent(site: &Site, harness: &Harness, root: &Path) -> String {
    let login = furnished(harness).await;
    told(site);
    written(harness, root).await;
    restored(harness, root).await;
    answer(site, "mariadb-logins", &[]);
    run_job(harness, SIZES).await;
    assert_eq!(
        rows(harness, STATE).await,
        ["error hosting.database.error.login_absent_kept f f t"]
    );
    login
}

fn sent(site: &Site, line: &str) -> usize {
    site.calls().iter().filter(|call| *call == line).count()
}

#[tokio::test]
async fn a_login_a_restored_panel_does_not_find_comes_back_with_its_former_password_and_its_rights()
{
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let login = furnished(&harness).await;
    told(&site);
    let root = tempfile::tempdir().expect("the sources of an archive");
    let list = written(&harness, root.path()).await;
    let carried = &list["logins"][0];
    assert_eq!(
        (&carried["id"], &carried["name"], &carried["method"]),
        (&json!(login), &json!(NAME), &json!(METHOD))
    );
    assert!(!list.to_string().contains(&SECRET[1..]), "{list}");

    restored(&harness, root.path()).await;
    assert_eq!(rows(&harness, STATE).await, ["active t t t"]);
    answer(&site, "mariadb-logins", &[]);
    let before = site.calls().len();
    run_job(&harness, SIZES).await;
    assert_eq!(
        rows(&harness, STATE).await,
        ["error hosting.database.error.login_absent_kept f f t"]
    );
    assert_eq!(rows(&harness, GRANTS).await, ["pending"]);
    let calls = site.calls()[before..].to_vec();
    assert!(!calls.iter().any(|call| call.contains(NAME)), "{calls:?}");

    let read = harness.call(Who::A1, GET, json!({ "id": login })).await;
    let view = data(&read);
    assert_eq!(view["keepsPassword"], true);
    assert_eq!(
        view["passwordHint"],
        "Leave it empty to keep the former password"
    );
    let sealed = rows(&harness, SEALED).await.concat();
    let shown = format!("{view}{}", descriptor(&harness, GET));
    for hidden in [&SECRET[1..], sealed.as_str(), "keptSecret", "uncompared"] {
        assert!(!shown.contains(hidden), "{shown}");
    }

    let again = || harness.call(Who::A1, REPAIR, json!({ "id": login }));
    let (one, two) = tokio::join!(again(), again());
    assert!(one.data().is_some() || two.data().is_some());
    state_of(&harness, LOGINS, &login, "active").await;
    assert_eq!(rows(&harness, STATE).await, ["active t f f"]);
    assert_eq!(rows(&harness, GRANTS).await, ["active"]);
    assert_eq!(sent(&site, FORMER), 1);
    let read = harness.call(Who::A1, GET, json!({ "id": login })).await;
    assert_eq!(data(&read)["keepsPassword"], false);
    assert_eq!(data(&read)["passwordHint"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn a_login_the_server_still_has_keeps_the_password_it_has_there() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    furnished(&harness).await;
    told(&site);
    let root = tempfile::tempdir().expect("the sources of an archive");
    written(&harness, root.path()).await;
    restored(&harness, root.path()).await;
    listed(&site);
    let before = site.calls().len();
    run_job(&harness, SIZES).await;
    assert_eq!(rows(&harness, STATE).await, ["active t f f"]);
    assert_eq!(rows(&harness, GRANTS).await, ["active"]);
    let calls = site.calls()[before..].to_vec();
    assert!(!calls.iter().any(|call| call.contains(NAME)), "{calls:?}");
    harness.finish().await;
}

#[tokio::test]
async fn an_archive_without_the_logins_asks_for_a_password_once_the_server_has_answered() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let login = furnished(&harness).await;
    let root = tempfile::tempdir().expect("the sources of an archive");
    let (logins, _) = source(&harness, root.path(), SOURCE);
    let forgotten = [(LOGINS.to_owned(), "uncompared".to_owned())];
    assert_eq!(logins.forgotten(), forgotten);
    rows(&harness, FORGET).await;
    answer(&site, "mariadb-databases", &[]);
    run_job(&harness, SIZES).await;
    assert_eq!(rows(&harness, STATE).await, ["active t t f"]);
    assert_eq!(rows(&harness, GRANTS).await, ["active"]);

    answer(&site, "mariadb-logins", &[]);
    run_job(&harness, SIZES).await;
    assert_eq!(
        rows(&harness, STATE).await,
        ["error hosting.database.error.login_absent f f f"]
    );
    let empty = harness.call(Who::A1, REPAIR, json!({ "id": login })).await;
    assert_eq!(
        refused(&empty),
        (
            ErrorCode::Validation,
            "hosting.database.error.password_again".to_owned(),
            Some("password".to_owned())
        )
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_failed_retry_keeps_the_former_password_and_a_typed_one_goes_before_it() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let root = tempfile::tempdir().expect("the sources of an archive");
    let login = absent(&site, &harness, root.path()).await;
    let sealed = rows(&harness, SEALED).await;
    fs::remove_file(site.path("mariadb-secrets")).expect("MariaDB does not answer");
    let list = written(&harness, root.path()).await;
    assert_eq!(list["logins"][0]["secret"], sealed[0]);

    site.refuse_mariadb_once(LOST);
    data(&harness.call(Who::A1, REPAIR, json!({ "id": login })).await);
    eventually("the failure is on the row", async || {
        rows(&harness, STATE).await == ["error host.error.exec_failed f f t"]
    })
    .await;
    assert_eq!(rows(&harness, SEALED).await, sealed);
    let typed = json!({ "id": login, "password": "typed again" });
    data(&harness.call(Who::A1, REPAIR, typed).await);
    state_of(&harness, LOGINS, &login, "active").await;
    assert_eq!(rows(&harness, STATE).await, ["active t f f"]);
    assert_eq!((sent(&site, FORMER), sent(&site, TYPED)), (1, 1));
    let list = written(&harness, root.path()).await;
    assert_eq!(list, json!({ "logins": [] }));
    harness.finish().await;
}

#[tokio::test]
async fn a_damaged_list_adds_no_password_and_one_the_panel_cannot_open_ends_in_a_new_one() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let login = furnished(&harness).await;
    answer(&site, "mariadb-databases", &[]);
    answer(&site, "mariadb-logins", &[]);
    let root = tempfile::tempdir().expect("the sources of an archive");
    let file = root.path().join(SOURCE).join(FILE);
    source(&harness, root.path(), SOURCE);
    let list = |name: &str, method: &str| {
        let entry = json!({ "id": login, "name": name, "method": method, "secret": "sealed" });
        json!({ "logins": [entry] }).to_string()
    };
    for (text, state) in [
        ("{".to_owned(), "active t t f"),
        (list("hp_alice_other", METHOD), "active t t f"),
        (list(NAME, "unix_socket"), "active t t f"),
        (list(NAME, METHOD), "active t t t"),
        ("{".to_owned(), "active t t t"),
    ] {
        fs::write(&file, &text).expect("a list of logins");
        restored(&harness, root.path()).await;
        assert_eq!(rows(&harness, STATE).await, [state], "{text}");
    }
    run_job(&harness, SIZES).await;
    assert_eq!(
        rows(&harness, STATE).await,
        ["error hosting.database.error.login_absent f f f"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_login_a_copy_calls_absent_comes_back_by_a_retry_where_the_server_has_it() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let root = tempfile::tempdir().expect("the sources of an archive");
    let login = absent(&site, &harness, root.path()).await;
    answer(&site, "mariadb-secrets", &[]);
    written(&harness, root.path()).await;
    restored(&harness, root.path()).await;
    listed(&site);
    run_job(&harness, SIZES).await;
    assert_eq!(
        rows(&harness, STATE).await,
        ["error hosting.database.error.login_there t f f"]
    );
    data(&harness.call(Who::A1, REPAIR, json!({ "id": login })).await);
    eventually("its right is sent again", async || {
        rows(&harness, GRANTS).await == ["active"]
    })
    .await;
    assert_eq!(rows(&harness, STATE).await, ["active t f f"]);
    assert_eq!(sent(&site, FORMER), 0);
    harness.finish().await;
}

#[tokio::test]
async fn a_copy_made_after_a_failed_retry_comes_back_where_the_server_has_the_login() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let root = tempfile::tempdir().expect("the sources of an archive");
    let login = absent(&site, &harness, root.path()).await;
    site.refuse_mariadb_once(LOST);
    data(&harness.call(Who::A1, REPAIR, json!({ "id": login })).await);
    eventually("the failure is on the row", async || {
        rows(&harness, STATE).await == ["error host.error.exec_failed f f t"]
    })
    .await;
    answer(&site, "mariadb-secrets", &[]);
    written(&harness, root.path()).await;
    restored(&harness, root.path()).await;
    listed(&site);
    run_job(&harness, SIZES).await;
    let there = ["error hosting.database.error.login_there t f f"];
    assert_eq!(rows(&harness, STATE).await, there);

    let key = harness.key().clone();
    let database = harness.stop().await;
    let harness = composed_data(&site)
        .key(key)
        .database(database)
        .boot()
        .await;
    assert_eq!(rows(&harness, STATE).await, there);
    assert_eq!(rows(&harness, GRANTS).await, ["pending"]);
    data(&harness.call(Who::A1, REPAIR, json!({ "id": login })).await);
    eventually("its right is sent again", async || {
        rows(&harness, GRANTS).await == ["active"]
    })
    .await;
    assert_eq!(rows(&harness, STATE).await, ["active t f f"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_login_the_backup_has_no_password_of_is_told_apart_after_a_failed_retry() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let login = furnished(&harness).await;
    rows(&harness, FORGET).await;
    answer(&site, "mariadb-databases", &[]);
    answer(&site, "mariadb-logins", &[]);
    run_job(&harness, SIZES).await;
    let typed = json!({ "id": login, "password": "typed again" });
    site.refuse_mariadb_once(LOST);
    data(&harness.call(Who::A1, REPAIR, typed.clone()).await);
    eventually("the failure is on the row", async || {
        rows(&harness, STATE).await == ["error host.error.exec_failed f f f"]
    })
    .await;
    listed(&site);
    site.refuse_mariadb_once(TAKEN);
    data(&harness.call(Who::A1, REPAIR, typed).await);
    state_of(&harness, LOGINS, &login, "active").await;
    assert_eq!(rows(&harness, STATE).await, ["active t f f"]);
    assert_eq!(sent(&site, CHANGED), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_retry_ends_well_on_the_login_an_unanswered_one_made() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let root = tempfile::tempdir().expect("the sources of an archive");
    let login = absent(&site, &harness, root.path()).await;
    let before = site.calls().len();
    fs::remove_file(site.path("mariadb-logins")).expect("MariaDB lists nothing");
    site.refuse_mariadb_once(LOST);
    data(&harness.call(Who::A1, REPAIR, json!({ "id": login })).await);
    eventually("the failure is on the row", async || {
        rows(&harness, STATE).await == ["error host.error.exec_failed f f t"]
    })
    .await;
    listed(&site);
    site.refuse_mariadb_once(TAKEN);
    data(&harness.call(Who::A1, REPAIR, json!({ "id": login })).await);
    state_of(&harness, LOGINS, &login, "active").await;
    assert_eq!(rows(&harness, STATE).await, ["active t f f"]);
    assert_eq!(rows(&harness, GRANTS).await, ["active"]);
    let calls = site.calls()[before..].to_vec();
    let typed = |call: &String| call.contains("IDENTIFIED BY");
    assert!(!calls.iter().any(typed), "{calls:?}");
    harness.finish().await;
}

#[tokio::test]
async fn a_retry_gives_a_typed_password_to_a_login_of_the_backup_and_to_no_other_the_server_has() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let root = tempfile::tempdir().expect("the sources of an archive");
    let login = absent(&site, &harness, root.path()).await;
    let typed = json!({ "id": login, "password": "typed again" });
    listed(&site);
    site.refuse_mariadb_once(TAKEN);
    data(&harness.call(Who::A1, REPAIR, typed.clone()).await);
    state_of(&harness, LOGINS, &login, "active").await;
    assert_eq!(rows(&harness, STATE).await, ["active t f f"]);
    assert_eq!(sent(&site, CHANGED), 1);

    let never_made = "UPDATE hosting_database_user SET state = 'error', error = 'hosting.database.error.user_exists', on_host = false RETURNING id";
    rows(&harness, never_made).await;
    site.refuse_mariadb_once(TAKEN);
    data(&harness.call(Who::A1, REPAIR, typed).await);
    eventually("the login of the server stays as it is", async || {
        rows(&harness, STATE).await == ["error host.error.exec_failed f f f"]
    })
    .await;
    assert_eq!(sent(&site, CHANGED), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_login_of_a_suspended_account_comes_back_locked() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let root = tempfile::tempdir().expect("the sources of an archive");
    let login = absent(&site, &harness, root.path()).await;
    turn(&harness, "suspend").await;
    data(
        &harness
            .call(Who::Admin, REPAIR, json!({ "id": login }))
            .await,
    );
    eventually("the login is locked", async || {
        rows(&harness, STATE).await == ["suspended t f f"] && sent(&site, LOCKED) == 1
    })
    .await;
    assert_eq!(sent(&site, FORMER), 1);
    assert_eq!(rows(&harness, GRANTS).await, ["active"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_changed_password_erases_the_former_one() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let login = furnished(&harness).await;
    told(&site);
    let root = tempfile::tempdir().expect("the sources of an archive");
    written(&harness, root.path()).await;
    restored(&harness, root.path()).await;
    assert_eq!(rows(&harness, STATE).await, ["active t t t"]);
    let changed = json!({ "id": login, "password": "typed again" });
    data(&harness.call(Who::A1, EDIT, changed).await);
    eventually("the former password goes", async || {
        rows(&harness, STATE).await == ["active t f f"]
    })
    .await;
    assert_eq!(sent(&site, CHANGED), 1);
    harness.finish().await;
}
