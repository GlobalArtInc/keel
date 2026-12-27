use std::fs;
use std::net::TcpListener;
use std::os::unix::net::UnixStream;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use keel_testkit::{Harness, Who, tokio};

use crate::db::statements;
use crate::db_drops::{LOGINS, login, opens, turn};
use crate::db_network::{made, state_of};
use crate::db_remote::ready;
use crate::remote::{PASSWORD, Remote, can_log_in, clean, count, execute, on_postgres, settled};
use crate::stops::switch;
use crate::support::{
    Site, composed, composed_data, create, data, eventually, rows, run_job, state_becomes,
};

const USER_CREATE: &str = "hosting.database.user.create";
const CHECK: &str = "hosting.database.server.check";
const EDIT: &str = "hosting.database.server.edit";
const SIZES: &str = "hosting_database.sizes";
const UNREACHED: &str = "error hosting.database.error.lock_unreached";

async fn server(harness: &Harness, remote: &Remote) -> String {
    count(
        harness,
        &format!(
            "SELECT state || ' ' || coalesce(error, '-') FROM hosting_database_server WHERE id = '{}'",
            remote.server
        ),
    )
    .await
}

async fn identity(harness: &Harness, remote: &Remote, value: &str) {
    execute(
        harness,
        &format!(
            "UPDATE hosting_database_server SET identity = {value} WHERE id = '{}'",
            remote.server
        ),
    )
    .await;
}

async fn failed(harness: &Harness, id: &str, name: &str) {
    execute(
        harness,
        &format!("UPDATE hosting_database_user SET state = 'error', error = 'dbclient.error.timeout' WHERE id = '{id}'"),
    )
    .await;
    execute(harness, &format!("ALTER ROLE \"{name}\" LOGIN")).await;
}

async fn moved(harness: &Harness, remote: &Remote, port: u16) -> u16 {
    let sql = format!(
        "UPDATE hosting_database_server s SET port = {port} FROM hosting_database_server old WHERE s.id = '{}' AND old.id = s.id RETURNING old.port::text",
        remote.server
    );
    count(harness, &sql).await.parse().expect("the former port")
}

fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a port nobody listens on")
        .port()
}

async fn account_of_a1(harness: &Harness, state: &str) {
    let a1 = harness.fixtures().accounts.a1;
    execute(
        harness,
        &format!("UPDATE keel_account SET state = '{state}' WHERE id = '{a1}'"),
    )
    .await;
}

async fn behind(harness: &Harness) -> String {
    count(
        harness,
        "SELECT count(*)::text FROM hosting_database_user WHERE behind",
    )
    .await
}

#[tokio::test]
async fn a_lock_a_silent_server_never_took_comes_with_the_hourly_job_beside_a_living_server() {
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::audit::MODULE)
        .section("hosting_database", json!({ "lock_pauses": [1] }))
        .boot()
        .await;
    let silent = ready(&harness).await;
    let bob = create(&harness, Who::A2, "bob").await;
    state_becomes(&harness, &bob, "active").await;
    identity(&harness, &silent, "NULL").await;
    let living = on_postgres(&harness).await;
    let (late, broken, serving) = (
        silent.name("late"),
        living.name("broken"),
        living.name("serving"),
    );
    let waiting = login(&harness, &silent, &late).await;
    let stuck = login(&harness, &living, &broken).await;
    let other = made(
        &harness,
        Who::A2,
        USER_CREATE,
        json!({ "name": serving, "server": living.server, "password": PASSWORD }),
    )
    .await;
    state_of(&harness, LOGINS, &other, "active").await;
    let closed = closed_port();
    let port = moved(&harness, &silent, closed).await;
    turn(&harness, "suspend").await;
    opens(&harness, &broken, "false").await;
    eventually("the repeats give up", async || {
        server(&harness, &silent).await == UNREACHED
    })
    .await;
    settled(&harness, &living).await;
    failed(&harness, &stuck, &broken).await;
    failed(&harness, &other, &serving).await;

    run_job(&harness, SIZES).await;
    assert_eq!(can_log_in(&harness, &broken).await, "false");
    assert_eq!(can_log_in(&harness, &serving).await, "true");
    assert_eq!(server(&harness, &living).await, "connected -");
    assert_eq!(server(&harness, &silent).await, UNREACHED);
    assert_eq!(can_log_in(&harness, &late).await, "true");

    identity(&harness, &living, "'another'").await;
    execute(&harness, &format!("ALTER ROLE \"{broken}\" LOGIN")).await;
    let edited = harness
        .call(
            Who::Admin,
            EDIT,
            json!({
                "id": silent.server,
                "name": silent.prefix,
                "host": "127.0.0.1",
                "port": port,
                "login": silent.login(),
                "password": silent.password(),
                "maintenanceDb": "postgres",
                "tls": "off",
            }),
        )
        .await;
    assert_eq!(
        data(&edited)["error"],
        "hosting.database.error.lock_unreached"
    );
    let checked = harness
        .call(Who::Admin, CHECK, json!({ "id": silent.server }))
        .await;
    assert_eq!(data(&checked)["state"], "error");
    assert_eq!(can_log_in(&harness, &late).await, "true");

    run_job(&harness, SIZES).await;
    assert_eq!(can_log_in(&harness, &late).await, "false");
    assert_eq!(server(&harness, &silent).await, "connected -");
    state_of(&harness, LOGINS, &waiting, "suspended").await;
    assert_eq!(
        server(&harness, &living).await,
        "error hosting.database.server.error.moved"
    );
    assert_eq!(
        can_log_in(&harness, &broken).await,
        "true",
        "another server behind the address gets no lock"
    );
    let audited = format!("SELECT count(*)::text FROM audit_call WHERE function = '{CHECK}'");
    eventually(
        "only the check of the administrator is audited",
        async || count(&harness, &audited).await == "1",
    )
    .await;
    clean(&harness, &living).await;
    clean(&harness, &silent).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_agent_silent_at_the_suspension_locks_with_the_hourly_job() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let near = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": "hp_alice_app", "password": PASSWORD }),
    )
    .await;
    state_of(&harness, LOGINS, &near, "active").await;
    let locks = || {
        statements(&site)
            .iter()
            .filter(|line| *line == "ALTER USER 'hp_alice_app'@'localhost' ACCOUNT LOCK;")
            .count()
    };
    let socket = harness.agent_socket().expect("the socket of the agent");
    fs::remove_file(&socket).expect("the agent is out of reach");
    fs::create_dir(&socket).expect("the agent cannot bind its socket again");
    account_of_a1(&harness, "suspended").await;
    run_job(&harness, SIZES).await;
    assert_eq!(locks(), 0);
    fs::remove_dir(&socket).expect("the socket may be bound again");
    eventually("the agent is back", async || {
        UnixStream::connect(&socket).is_ok()
    })
    .await;
    run_job(&harness, SIZES).await;
    assert_eq!(locks(), 1);
    state_of(&harness, LOGINS, &near, "suspended").await;
    run_job(&harness, SIZES).await;
    assert_eq!(
        locks(),
        1,
        "a lock that was answered is not sent every hour"
    );
    assert_eq!(
        rows(&harness, "SELECT state FROM hosting_database_server").await,
        ["connected"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_server_that_cannot_be_read_does_not_keep_the_lock_from_the_next_login() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let remote = ready(&harness).await;
    let near = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": "hp_alice_app", "password": PASSWORD }),
    )
    .await;
    state_of(&harness, LOGINS, &near, "active").await;
    let app = remote.name("app");
    login(&harness, &remote, &app).await;
    execute(
        &harness,
        "UPDATE hosting_database_server SET default_hosts = ARRAY[NULL]::text[] WHERE id = 'local'",
    )
    .await;
    turn(&harness, "suspend").await;
    opens(&harness, &app, "false").await;
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_lock_and_an_unlock_cut_by_a_restart_come_with_the_next_hourly_job() {
    let site = Site::new();
    let builder = || composed(&site).section("hosting_database", json!({ "lock_pauses": [600] }));
    let mut harness = builder().boot().await;
    let remote = ready(&harness).await;
    let app = remote.name("app");
    login(&harness, &remote, &app).await;
    assert_eq!(behind(&harness).await, "0");
    for (verb, before, after) in [("suspend", "true", "false"), ("resume", "false", "true")] {
        let port = moved(&harness, &remote, closed_port()).await;
        turn(&harness, verb).await;
        eventually("the login is marked behind its account", async || {
            behind(&harness).await == "1"
        })
        .await;
        let key = harness.key().clone();
        let database = harness.stop().await;
        harness = builder().key(key).database(database).boot().await;
        run_job(&harness, SIZES).await;
        assert_eq!(behind(&harness).await, "1", "{verb}: nobody answered");
        moved(&harness, &remote, port).await;
        assert_eq!(can_log_in(&harness, &app).await, before, "{verb}");
        run_job(&harness, SIZES).await;
        assert_eq!(can_log_in(&harness, &app).await, after, "{verb}");
        assert_eq!(behind(&harness).await, "0", "{verb}");
        assert_eq!(server(&harness, &remote).await, "connected -");
    }
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn after_three_silences_in_a_row_the_next_login_waits_for_the_next_hour() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let remote = ready(&harness).await;
    let names = ["a", "b", "c", "d"].map(|tail| remote.name(tail));
    for name in &names {
        login(&harness, &remote, name).await;
    }
    account_of_a1(&harness, "suspended").await;
    let hold = harness.db().begin().await.expect("a transaction");
    for name in &names[..3] {
        hold.execute(Statement::from_string(
            DbBackend::Postgres,
            format!("ALTER ROLE \"{name}\" LOGIN"),
        ))
        .await
        .expect("the role is held");
    }
    run_job(&harness, SIZES).await;
    assert_eq!(behind(&harness).await, "4");
    assert_eq!(can_log_in(&harness, &names[3]).await, "true");
    hold.rollback().await.expect("the roles are let go");
    run_job(&harness, SIZES).await;
    assert_eq!(behind(&harness).await, "0");
    for name in &names {
        assert_eq!(can_log_in(&harness, name).await, "false", "{name}");
    }
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_hourly_job_asks_mariadb_nothing_while_it_is_turned_off_alone() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let measured = || {
        let calls = site.calls();
        let asked = calls
            .iter()
            .filter(|call| call.contains("max_statement_time"));
        asked.count()
    };
    run_job(&harness, SIZES).await;
    let before = measured();
    assert!(before > 0);
    switch(&harness, "off", "hosting.database:mariadb").await;
    run_job(&harness, SIZES).await;
    assert_eq!(measured(), before);
    switch(&harness, "on", "hosting.database:mariadb").await;
    run_job(&harness, SIZES).await;
    assert!(measured() > before);
    harness.finish().await;
}
