use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::db_drops::turn;
use crate::db_network::{made, refused, state_of};
use crate::db_remote::{answer, answered, ready};
use crate::remote::{
    PASSWORD, Remote, address, can_log_in, clean, count, databases, execute, on_postgres, settled,
};
use crate::support::{Site, composed, create, data, eventually, panel, rows, state_becomes};

const CREATE: &str = "hosting.database.create";
const DELETE: &str = "hosting.database.delete";
const REPAIR: &str = "hosting.database.repair";
const USER_CREATE: &str = "hosting.database.user.create";
const USER_DELETE: &str = "hosting.database.user.delete";
const USER_REPAIR: &str = "hosting.database.user.repair";

async fn database(harness: &Harness, who: Who, remote: Option<&Remote>, name: &str) -> String {
    let params = match remote {
        Some(remote) => json!({ "name": name, "server": remote.server }),
        None => json!({ "name": name }),
    };
    let id = made(harness, who, CREATE, params).await;
    state_of(harness, "hosting_database", &id, "active").await;
    id
}

async fn login(harness: &Harness, who: Who, remote: &Remote, name: &str) -> String {
    let id = made(
        harness,
        who,
        USER_CREATE,
        json!({ "name": name, "server": remote.server, "password": PASSWORD }),
    )
    .await;
    state_of(harness, "hosting_database_user", &id, "active").await;
    id
}

async fn seed(harness: &Harness, sql: &str, values: Vec<String>) {
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            values.into_iter().map(Into::into),
        ))
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

#[tokio::test]
async fn a_login_or_database_of_another_account_or_server_is_refused_in_every_field() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    let bob = create(&harness, Who::A2, "bob").await;
    state_becomes(&harness, &alice, "active").await;
    state_becomes(&harness, &bob, "active").await;
    let remote = on_postgres(&harness).await;
    let theirs = database(&harness, Who::A2, Some(&remote), &remote.name("theirs")).await;
    let their_login = login(&harness, Who::A2, &remote, &remote.name("bob")).await;
    let near = database(&harness, Who::A1, None, "hp_alice_near").await;

    let existing = harness
        .call(
            Who::A1,
            CREATE,
            json!({ "name": remote.name("mine"), "server": remote.server, "access": "existing", "existing": their_login }),
        )
        .await;
    assert_eq!(
        refused(&existing),
        (
            ErrorCode::Validation,
            "hosting.database.error.choose_user".to_owned(),
            Some("existing".to_owned())
        )
    );
    for (field, value) in [
        ("rights", json!([{ "database": theirs, "read": true }])),
        ("databases", json!([theirs])),
        ("rights", json!([{ "database": near, "read": true }])),
    ] {
        let reply = harness
            .call(
                Who::A1,
                USER_CREATE,
                json!({ "name": remote.name("app"), "server": remote.server, "password": PASSWORD, field: value }),
            )
            .await;
        assert_eq!(
            refused(&reply),
            (
                ErrorCode::Validation,
                "hosting.database.error.foreign".to_owned(),
                Some(field.to_owned())
            ),
            "{field} {value}"
        );
    }
    let left = format!(
        "SELECT count(*)::text FROM hosting_database_user WHERE name = '{}'",
        remote.name("app")
    );
    assert_eq!(count(&harness, &left).await, "0");
    assert!(
        !databases(&harness, &remote)
            .await
            .contains(&remote.name("mine"))
    );
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn suspend_and_resume_reach_a_login_in_error_and_leave_its_error() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let remote = ready(&harness).await;
    let app = remote.name("app");
    let id = login(&harness, Who::A1, &remote, &app).await;
    execute(
        &harness,
        &format!(
            "UPDATE hosting_database_user SET state = 'error', error = 'dbclient.error.timeout' WHERE id = '{id}'"
        ),
    )
    .await;
    let row = format!("SELECT state || ' ' || error FROM hosting_database_user WHERE id = '{id}'");
    for (verb, open) in [("suspend", "false"), ("resume", "true")] {
        let reply = harness
            .call(
                Who::Reseller,
                &format!("keel.account.{verb}"),
                json!({ "id": a1 }),
            )
            .await;
        assert_eq!(data(&reply)["changed"], json!(true), "{verb}");
        eventually(&format!("{verb} reaches the login in error"), async || {
            can_log_in(&harness, &app).await == open
        })
        .await;
        assert_eq!(rows(&harness, &row).await, ["error dbclient.error.timeout"]);
    }
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn what_was_taken_over_is_never_dropped_not_even_with_its_account() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let remote = ready(&harness).await;
    let alice = rows(&harness, "SELECT id FROM hosting_user").await.concat();
    let (kept, keeper, made_here) = (
        remote.name("kept"),
        remote.name("keeper"),
        remote.name("made"),
    );
    execute(&harness, &format!("CREATE DATABASE \"{kept}\"")).await;
    execute(&harness, &format!("CREATE ROLE \"{keeper}\" LOGIN")).await;
    seed(
        &harness,
        "INSERT INTO hosting_database (id, account_id, user_id, server_id, name, origin, state, on_host, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, 'adopted', 'active', true, now(), now())",
        vec![
            Id::generate().to_string(),
            a1.to_string(),
            alice.clone(),
            remote.server.clone(),
            kept.clone(),
        ],
    )
    .await;
    let adopted = Id::generate().to_string();
    seed(
        &harness,
        "INSERT INTO hosting_database_user (id, account_id, user_id, server_id, name, hosts, origin, state, on_host, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, '{}', 'adopted', 'active', true, now(), now())",
        vec![
            adopted.clone(),
            a1.to_string(),
            alice,
            remote.server.clone(),
            keeper.clone(),
        ],
    )
    .await;
    database(&harness, Who::A1, Some(&remote), &made_here).await;
    let deleting = harness
        .call(Who::A1, USER_DELETE, json!({ "ids": [adopted] }))
        .await;
    assert_eq!(
        refused(&deleting),
        (
            ErrorCode::Conflict,
            "hosting.database.error.user_adopted".to_owned(),
            None
        )
    );

    let removed = harness
        .call(Who::Reseller, "keel.account.delete", json!({ "id": a1 }))
        .await;
    assert!(data(&removed)["task"]["id"].is_string(), "{removed:?}");
    eventually("the account leaves no row behind", async || {
        count(&harness, "SELECT count(*)::text FROM hosting_database").await == "0"
            && count(&harness, "SELECT count(*)::text FROM hosting_database_user").await == "0"
    })
    .await;
    eventually("what the panel made is dropped", async || {
        !databases(&harness, &remote).await.contains(&made_here)
    })
    .await;
    assert_eq!(databases(&harness, &remote).await, [kept]);
    assert_eq!(can_log_in(&harness, &keeper).await, "true");
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn retry_moves_on_host_only_on_an_answer_of_the_server() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let remote = ready(&harness).await;
    let port = address("KEEL_TEST_DATABASE_URL")
        .expect("the test PostgreSQL")
        .port;
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a port nobody listens on")
        .port();
    let moved = |to: u16| {
        format!(
            "UPDATE hosting_database_server SET port = {to} WHERE id = '{}'",
            remote.server
        )
    };
    execute(&harness, &moved(closed)).await;
    let unreached = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": remote.name("late"), "server": remote.server }),
    )
    .await;
    answered(
        &harness,
        "hosting_database",
        &unreached,
        "error dbclient.error.connect false",
    )
    .await;
    execute(&harness, &moved(port)).await;
    data(
        &harness
            .call(Who::A1, REPAIR, json!({ "id": unreached }))
            .await,
    );
    answered(&harness, "hosting_database", &unreached, "active - true").await;

    let unsure = remote.name("unsure");
    let alice = rows(&harness, "SELECT id FROM hosting_user").await.concat();
    let row = Id::generate().to_string();
    seed(
        &harness,
        "INSERT INTO hosting_database (id, account_id, user_id, server_id, name, owner_role, state, error, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, 'error', 'dbclient.error.timeout', now(), now())",
        vec![
            row.clone(),
            a1.to_string(),
            alice,
            remote.server.clone(),
            unsure.clone(),
            format!("{unsure}_owner"),
        ],
    )
    .await;
    execute(&harness, &format!("CREATE DATABASE \"{unsure}\"")).await;
    data(&harness.call(Who::A1, REPAIR, json!({ "id": row })).await);
    answered(
        &harness,
        "hosting_database",
        &row,
        "error hosting.database.error.exists null",
    )
    .await;
    let deleted = harness.call(Who::A1, DELETE, json!({ "ids": [row] })).await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    assert!(
        rows(
            &harness,
            &format!("SELECT id FROM hosting_database WHERE id = '{row}'")
        )
        .await
        .is_empty()
    );
    assert!(databases(&harness, &remote).await.contains(&unsure));
    clean(&harness, &remote).await;
    harness.finish().await;
}

fn closed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a port nobody listens on")
        .port()
}

async fn move_server(harness: &Harness, remote: &Remote, port: u16) {
    execute(
        harness,
        &format!(
            "UPDATE hosting_database_server SET port = {port} WHERE id = '{}'",
            remote.server
        ),
    )
    .await;
}

#[tokio::test]
async fn a_retry_that_cannot_connect_leaves_an_unanswered_login_unknown_and_out_of_a_suspension() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let app = remote.name("app");
    let id = login(&harness, Who::A1, &remote, &app).await;
    execute(
        &harness,
        &format!("UPDATE hosting_database_user SET state = 'error', error = 'dbclient.error.lost', on_host = NULL WHERE id = '{id}'"),
    )
    .await;
    let port = address("KEEL_TEST_DATABASE_URL")
        .expect("the test PostgreSQL")
        .port;
    move_server(&harness, &remote, closed_port()).await;
    data(
        &harness
            .call(
                Who::A1,
                USER_REPAIR,
                json!({ "id": id, "password": PASSWORD }),
            )
            .await,
    );
    answered(
        &harness,
        "hosting_database_user",
        &id,
        "error dbclient.error.connect null",
    )
    .await;
    move_server(&harness, &remote, port).await;
    let known = login(&harness, Who::A1, &remote, &remote.name("known")).await;
    turn(&harness, "suspend").await;
    eventually("the confirmed login is locked", async || {
        rows(
            &harness,
            &format!("SELECT state || ' ' || behind::text FROM hosting_database_user WHERE id = '{known}'"),
        )
        .await
            == ["suspended false"]
    })
    .await;
    assert_eq!(can_log_in(&harness, &app).await, "true");
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn retry_takes_back_what_the_server_still_holds_and_nothing_that_is_gone_or_of_another_owner()
{
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let (shop, app, other) = (
        remote.name("shop"),
        remote.name("app"),
        remote.name("other"),
    );
    let base = database(&harness, Who::A1, Some(&remote), &shop).await;
    let user = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": app, "server": remote.server, "password": PASSWORD, "databases": [base] }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &user, "active").await;
    let fail = async |table: &str, id: &str| {
        execute(
            &harness,
            &format!("UPDATE {table} SET state = 'error', error = 'dbclient.error.lost', on_host = true WHERE id = '{id}'"),
        )
        .await;
    };
    let retry = async |expected: &str| {
        fail("hosting_database", &base).await;
        data(&harness.call(Who::A1, REPAIR, json!({ "id": base })).await);
        answered(&harness, "hosting_database", &base, expected).await;
    };
    retry("active - true").await;

    fail("hosting_database_user", &user).await;
    execute(&harness, &format!("REVOKE \"{shop}_owner\" FROM \"{app}\"")).await;
    data(
        &harness
            .call(Who::A1, USER_REPAIR, json!({ "id": user }))
            .await,
    );
    eventually("the rights are sent again", async || {
        count(
            &harness,
            &format!("SELECT pg_has_role('{app}', '{shop}_owner', 'MEMBER')::text"),
        )
        .await
            == "true"
    })
    .await;
    assert_eq!(
        answer(&harness, "hosting_database_user", &user).await,
        "active - true"
    );

    settled(&harness, &remote).await;
    execute(&harness, &format!("CREATE ROLE \"{other}\"")).await;
    execute(
        &harness,
        &format!("ALTER DATABASE \"{shop}\" OWNER TO \"{other}\""),
    )
    .await;
    retry("error hosting.database.error.exists true").await;
    execute(&harness, &format!("DROP DATABASE \"{shop}\"")).await;
    retry("error hosting.database.error.exists true").await;
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_error_of_the_panel_database_does_not_end_the_repeats_of_a_server_for_good() {
    let site = Site::new();
    let harness = composed(&site)
        .section("hosting_database", json!({ "lock_pauses": [1] }))
        .boot()
        .await;
    let remote = ready(&harness).await;
    login(&harness, Who::A1, &remote, &remote.name("app")).await;
    move_server(&harness, &remote, closed_port()).await;
    for sql in [
        "CREATE SEQUENCE refused_marks",
        "CREATE FUNCTION refuse_mark() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM nextval('refused_marks'); RAISE EXCEPTION 'refused'; END $$",
        "CREATE TRIGGER refuse_mark BEFORE UPDATE ON hosting_database_server FOR EACH ROW EXECUTE FUNCTION refuse_mark()",
    ] {
        execute(&harness, sql).await;
    }
    turn(&harness, "suspend").await;
    eventually("the server cannot be marked down", async || {
        count(&harness, "SELECT is_called::text FROM refused_marks").await == "true"
    })
    .await;
    execute(
        &harness,
        "DROP TRIGGER refuse_mark ON hosting_database_server",
    )
    .await;
    turn(&harness, "resume").await;
    let server = format!(
        "SELECT coalesce(error, '-') FROM hosting_database_server WHERE id = '{}'",
        remote.server
    );
    eventually(
        "the next repeats run and mark the server down",
        async || count(&harness, &server).await == "hosting.database.error.lock_unreached",
    )
    .await;
    clean(&harness, &remote).await;
    harness.finish().await;
}
