use std::fs;
use std::net::TcpListener;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::db_network::{login_named, made, refused, state_of};
use crate::remote::{
    PASSWORD, Remote, can_log_in, clean, count, execute, keep_address, logins, on_mariadb,
    on_postgres,
};
use crate::support::{
    Site, composed, create, data, eventually, panel, rows, run_job, state_becomes,
};

const CREATE: &str = "hosting.database.create";
const LIST: &str = "hosting.database.list";
const REPAIR: &str = "hosting.database.repair";
const USER_CREATE: &str = "hosting.database.user.create";
const USER_DELETE: &str = "hosting.database.user.delete";
const USER_EDIT: &str = "hosting.database.user.edit";
const USER_REPAIR: &str = "hosting.database.user.repair";

pub(crate) async fn ready(harness: &Harness) -> Remote {
    let alice = create(harness, Who::A1, "alice").await;
    state_becomes(harness, &alice, "active").await;
    on_postgres(harness).await
}

pub(crate) async fn answer(harness: &Harness, table: &str, id: &str) -> String {
    rows(
        harness,
        &format!(
            "SELECT state || ' ' || coalesce(error, '-') || ' ' || coalesce(on_host::text, 'null') FROM {table} WHERE id = '{id}'"
        ),
    )
    .await
    .concat()
}

pub(crate) async fn answered(harness: &Harness, table: &str, id: &str, expected: &str) {
    eventually(&format!("{table} {id} answers {expected}"), async || {
        answer(harness, table, id).await == expected
    })
    .await;
}

async fn stamp(harness: &Harness, table: &str, id: &str) -> String {
    rows(
        harness,
        &format!("SELECT updated_at::text FROM {table} WHERE id = '{id}'"),
    )
    .await
    .concat()
}

#[tokio::test]
async fn retry_goes_on_from_the_failed_step_and_takes_nothing_already_on_the_server() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let (taken, app) = (remote.name("taken"), remote.name("app"));
    execute(&harness, &format!("CREATE DATABASE \"{taken}\"")).await;
    let base = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": taken, "server": remote.server }),
    )
    .await;
    answered(
        &harness,
        "hosting_database",
        &base,
        "error hosting.database.error.exists false",
    )
    .await;
    let before = stamp(&harness, "hosting_database", &base).await;
    harness
        .clock()
        .advance(keel::sdk::chrono::Duration::seconds(1));
    data(&harness.call(Who::A1, REPAIR, json!({ "id": base })).await);
    eventually("the retry answers", async || {
        stamp(&harness, "hosting_database", &base).await != before
    })
    .await;
    assert_eq!(
        answer(&harness, "hosting_database", &base).await,
        "error hosting.database.error.exists false"
    );
    execute(&harness, &format!("DROP DATABASE \"{taken}\"")).await;
    data(&harness.call(Who::A1, REPAIR, json!({ "id": base })).await);
    answered(&harness, "hosting_database", &base, "active - true").await;

    execute(&harness, &format!("CREATE ROLE \"{app}\" LOGIN")).await;
    let login = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": app, "server": remote.server, "password": PASSWORD, "databases": [base] }),
    )
    .await;
    answered(
        &harness,
        "hosting_database_user",
        &login,
        "error hosting.database.error.user_exists false",
    )
    .await;
    let blind = harness
        .call(Who::A1, USER_REPAIR, json!({ "id": login }))
        .await;
    assert_eq!(
        refused(&blind),
        (
            ErrorCode::Validation,
            "hosting.database.error.password_again".to_owned(),
            Some("password".to_owned())
        )
    );
    execute(&harness, &format!("DROP ROLE \"{app}\"")).await;
    data(
        &harness
            .call(
                Who::A1,
                USER_REPAIR,
                json!({ "id": login, "password": PASSWORD }),
            )
            .await,
    );
    answered(&harness, "hosting_database_user", &login, "active - true").await;
    let connect = format!("SELECT has_database_privilege('{app}', '{taken}', 'CONNECT')::text");
    eventually("the right follows the retried login", async || {
        count(&harness, &connect).await == "true"
    })
    .await;
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_network_server_that_does_not_answer_holds_up_no_suspension_and_raises_its_problem() {
    let site = Site::new();
    let harness = composed(&site)
        .section("hosting_database", json!({ "lock_pauses": [1, 1] }))
        .boot()
        .await;
    let a1 = harness.fixtures().accounts.a1;
    let remote = ready(&harness).await;
    let app = remote.name("app");
    let login = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": app, "server": remote.server, "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;
    let closed = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a port nobody listens on")
        .port();
    execute(
        &harness,
        &format!(
            "UPDATE hosting_database_server SET port = {closed} WHERE id = '{}'",
            remote.server
        ),
    )
    .await;

    let lost = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": remote.name("lost"), "server": remote.server }),
    )
    .await;
    answered(
        &harness,
        "hosting_database",
        &lost,
        "error dbclient.error.connect false",
    )
    .await;

    let suspended = harness
        .call(Who::Reseller, "keel.account.suspend", json!({ "id": a1 }))
        .await;
    assert_eq!(data(&suspended)["changed"], json!(true));
    state_of(&harness, "hosting_database_user", &login, "suspended").await;
    let server = format!(
        "SELECT state || ' ' || coalesce(error, '-') FROM hosting_database_server WHERE id = '{}'",
        remote.server
    );
    eventually(
        "the repeated lock gives up and marks the server",
        async || rows(&harness, &server).await == ["error hosting.database.error.lock_unreached"],
    )
    .await;
    run_job(&harness, "notify.problems.poll").await;
    let open = format!(
        "SELECT count(*)::text FROM notify_problem WHERE key = 'hosting.database.server.down' AND subject = '{}' AND open",
        remote.server
    );
    assert_eq!(count(&harness, &open).await, "1");
    assert_eq!(can_log_in(&harness, &app).await, "true");
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_detail_of_a_network_refusal_reaches_administrators_alone() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let taken = remote.name("taken");
    execute(&harness, &format!("CREATE DATABASE \"{taken}\"")).await;
    let base = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": taken, "server": remote.server }),
    )
    .await;
    answered(
        &harness,
        "hosting_database",
        &base,
        "error hosting.database.error.exists false",
    )
    .await;
    let shown = async |who: Who| {
        let listed = harness.call(who, LIST, json!({ "search": taken })).await;
        data(&listed)["data"]
            .as_array()
            .expect("the rows")
            .iter()
            .find(|row| row["id"] == json!(base))
            .cloned()
            .expect("the row")
    };
    let theirs = shown(Who::A1).await;
    assert_eq!(theirs["error"], "hosting.database.error.exists");
    assert!(theirs.get("detail").is_none(), "{theirs}");
    let admin = shown(Who::Admin).await;
    let detail = admin["detail"].as_str().expect("the detail");
    assert!(detail.contains(&taken), "{detail}");
    assert!(!detail.contains(PASSWORD));
    for who in [Who::A1, Who::Reseller] {
        for key in ["detail", "nothing"] {
            let guess = json!({ "filters": [{ "key": key, "op": "gte", "value": "" }] });
            let guessed = harness.call(who, LIST, guess).await;
            assert_eq!(
                refused(&guessed),
                (
                    ErrorCode::Validation,
                    "keel.error.list.not_filterable".to_owned(),
                    Some("filters[0].key".to_owned())
                )
            );
        }
    }
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn one_call_for_a_database_and_its_user_checks_both_limits() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, 'hosting.database.user.max', '0'::jsonb)",
            [a1.to_string().into()],
        ))
        .await
        .expect("no database user allowed");
    let over = harness
        .call(
            Who::A1,
            CREATE,
            json!({ "name": "hp_alice_wp", "access": "new", "login": "hp_alice_app", "password": PASSWORD }),
        )
        .await;
    let error = over.error().expect("the user is over the limit");
    assert_eq!(error.code, ErrorCode::LimitExceeded, "{error:?}");
    assert_eq!(error.params["limit"], json!("hosting.database.user.max"));
    assert!(
        rows(&harness, "SELECT id FROM hosting_database")
            .await
            .is_empty()
    );
    let alone = made(&harness, Who::A1, CREATE, json!({ "name": "hp_alice_wp" })).await;
    state_of(&harness, "hosting_database", &alone, "active").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_mariadb_login_takes_only_typed_addresses_and_moves_them_with_its_rights() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let Some(remote) = on_mariadb(&harness).await else {
        return;
    };
    let (shop, app) = (remote.name("shop"), remote.name("app"));
    let base = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": shop, "server": remote.server }),
    )
    .await;
    state_of(&harness, "hosting_database", &base, "active").await;
    let untyped = harness
        .call(
            Who::A1,
            USER_CREATE,
            json!({ "name": app, "server": remote.server, "password": PASSWORD }),
        )
        .await;
    assert_eq!(
        refused(&untyped),
        (
            ErrorCode::Validation,
            "hosting.database.error.no_hosts".to_owned(),
            Some("hosts".to_owned())
        )
    );
    let mistyped = harness
        .call(
            Who::A1,
            USER_CREATE,
            json!({ "name": app, "server": remote.server, "password": PASSWORD, "hosts": ["10.0.0.256"] }),
        )
        .await;
    assert_eq!(
        refused(&mistyped),
        (
            ErrorCode::Validation,
            "hosting.database.error.host".to_owned(),
            Some("hosts".to_owned())
        )
    );
    made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": app, "server": remote.server, "password": PASSWORD, "hosts": ["%"], "rights": [{ "database": base, "read": true }] }),
    )
    .await;
    let login = login_named(&harness, &app).await;
    state_of(&harness, "hosting_database_user", &login, "active").await;
    assert_eq!(
        logins(&harness, &remote).await,
        [(app.clone(), vec!["%".to_owned()])]
    );
    eventually("the right of the login is on the server", async || {
        rows(&harness, "SELECT state FROM hosting_database_grant").await == ["active"]
    })
    .await;
    keep_address(&harness, &remote, &app, "10.0.0.256").await;

    data(
        &harness
            .call(
                Who::A1,
                USER_EDIT,
                json!({ "id": login, "hosts": ["localhost", "10.0.0.6"], "rights": [{ "database": base, "write": true }] }),
            )
            .await,
    );
    eventually("the addresses move on the server", async || {
        let mut found = logins(&harness, &remote).await;
        for (_, hosts) in &mut found {
            hosts.sort();
        }
        found
            == [(
                app.clone(),
                vec!["10.0.0.6".to_owned(), "localhost".to_owned()],
            )]
    })
    .await;
    let grant = format!(
        "SELECT state || ' ' || can_read || can_write || can_change FROM hosting_database_grant WHERE database_user_id = '{login}'"
    );
    eventually("the rights follow the addresses", async || {
        rows(&harness, &grant).await == ["active truetruefalse"]
    })
    .await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT state FROM hosting_database_user WHERE id = '{login}'")
        )
        .await,
        ["active"]
    );

    execute(
        &harness,
        &format!("UPDATE hosting_database SET state = 'error', error = 'dbclient.error.lost' WHERE id = '{base}'"),
    )
    .await;
    data(&harness.call(Who::A1, REPAIR, json!({ "id": base })).await);
    answered(&harness, "hosting_database", &base, "active - true").await;
    clean(&harness, &remote).await;
    data(
        &harness
            .call(Who::A1, USER_DELETE, json!({ "ids": [login] }))
            .await,
    );
    eventually("a login gone from the server is deleted", async || {
        rows(&harness, "SELECT id FROM hosting_database_user")
            .await
            .is_empty()
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_database_of_another_server_is_left_out_of_the_dumps_of_the_panel() {
    let site = Site::new();
    let harness = composed(&site)
        .section(
            "hosting_database",
            json!({ "dumps_dir": site.path("dumps").display().to_string() }),
        )
        .boot()
        .await;
    let remote = ready(&harness).await;
    let local = made(&harness, Who::A1, CREATE, json!({ "name": "hp_alice_wp" })).await;
    state_of(&harness, "hosting_database", &local, "active").await;
    let far = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": remote.name("far"), "server": remote.server }),
    )
    .await;
    state_of(&harness, "hosting_database", &far, "active").await;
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
    .expect("the local databases are dumped");
    let mut written: Vec<String> = fs::read_dir(backup.path())
        .expect("the backup directory")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    written.sort();
    assert_eq!(written, ["hp_alice_wp.sql"]);
    clean(&harness, &remote).await;
    harness.finish().await;
}
