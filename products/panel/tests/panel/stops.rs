use std::fs;

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::db_drops::{LOGINS, turn};
use crate::db_network::{made, refused, state_of};
use crate::support::{Site, composed_data, create, data, eventually, rows, run_job, state_becomes};
use crate::unassigned::hex;

const SETTLED: &str =
    "SELECT count(*)::text FROM keel_outbox WHERE type = 'keel.component.settled'";
const DATABASES: &str = "hosting.database";
const UNDUMPED: &str = "hosting_database.undumped";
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

#[tokio::test]
async fn a_login_suspended_while_the_databases_are_off_is_locked_when_they_are_on_and_the_account_goes_after_that()
 {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let base = json!({ "name": "hp_alice_wp" });
    let base = made(&harness, Who::A1, "hosting.database.create", base).await;
    state_of(&harness, "hosting_database", &base, "active").await;
    let login = json!({ "name": "hp_alice_app", "password": "long enough", "databases": [base] });
    let login = made(&harness, Who::A1, "hosting.database.user.create", login).await;
    state_of(&harness, LOGINS, &login, "active").await;
    rows(&harness, REMOTE).await;

    let told = preview(&harness, DATABASES).await;
    assert_eq!(
        told["banner"],
        "mariadb stops now and stays stopped after a restart of the server. Databases, their users and passwords are kept. Databases on other servers keep working, and so does the database of the panel."
    );
    assert_eq!(
        told["items"].as_array().expect("items")[..2],
        [
            "1 database on this server no longer answers",
            "Backups of the sites whose users have databases here are paused",
        ]
    );
    assert_eq!(switch(&harness, "off", DATABASES).await, json!(["mariadb"]));

    turn(&harness, "suspend").await;
    run_job(&harness, "hosting_database.sizes").await;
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
    assert_eq!(
        refused(&delete().await),
        (
            ErrorCode::Conflict,
            "hosting.database.error.account_turned_off".to_owned(),
            None
        )
    );

    switch(&harness, "on", DATABASES).await;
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
    let asked = |call: &String| call.starts_with("mariadb");
    assert!(!calls[off..on].iter().any(asked), "{calls:?}");
    assert!(on < at("ALTER USER 'hp_alice_app'@'localhost' ACCOUNT LOCK;"));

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
async fn a_database_the_restored_backup_has_no_dump_of_fails_only_when_the_server_does_not_have_it()
{
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let mut left = Vec::new();
    for name in ["hp_alice_here", "hp_alice_lost"] {
        let params = json!({ "name": name });
        let id = made(&harness, Who::A1, "hosting.database.create", params).await;
        state_of(&harness, "hosting_database", &id, "active").await;
        left.push(json!({ "id": id, "name": name }));
    }
    switch(&harness, "off", DATABASES).await;

    let dir = tempfile::tempdir().expect("the directory of a source");
    let list = json!({ "reason": "turned_off", "databases": left });
    fs::write(dir.path().join("databases.json"), list.to_string()).expect("the list");
    let restore = harness
        .registry()
        .contributions()
        .of::<BackupSource>()
        .find(|source| source.name() == UNDUMPED)
        .and_then(BackupSource::restore_hook)
        .expect("the list of databases is restored");
    restore(BackupDir::new(
        UNDUMPED,
        dir.path().to_owned(),
        Db::from_connection(harness.db().clone()),
        harness.data_dir(),
        harness.registry().services().clone(),
    ))
    .await
    .expect("the databases are marked");
    let states =
        "SELECT concat_ws(' ', name, state, error, undumped) FROM hosting_database ORDER BY name";
    assert_eq!(
        rows(&harness, states).await,
        ["hp_alice_here active t", "hp_alice_lost active t"]
    );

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
