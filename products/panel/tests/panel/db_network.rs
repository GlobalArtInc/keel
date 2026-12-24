use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::remote::{
    PASSWORD, Remote, can_log_in, clean, count, databases, execute, inside, on_postgres,
};
use crate::support::{Site, create, data, eventually, panel, rows, state_becomes};

const CREATE: &str = "hosting.database.create";
const DELETE: &str = "hosting.database.delete";
const USER_CREATE: &str = "hosting.database.user.create";
const USER_GET: &str = "hosting.database.user.get";
const USER_EDIT: &str = "hosting.database.user.edit";
const USER_APPLY: &str = "hosting.database.user.apply";
const USER_DELETE: &str = "hosting.database.user.delete";

pub(crate) async fn made(harness: &Harness, who: Who, function: &str, params: Value) -> String {
    let reply = harness.call(who, function, params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

pub(crate) async fn state_of(harness: &Harness, table: &str, id: &str, state: &str) {
    let sql = format!("SELECT state FROM {table} WHERE id = '{id}'");
    eventually(&format!("{table} {id} in state {state}"), async || {
        rows(harness, &sql).await == [state]
    })
    .await;
}

pub(crate) fn refused(reply: &Reply) -> (ErrorCode, String, Option<String>) {
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("a refusal was expected, got {:?}", reply.data()));
    match error.fields.first() {
        Some(field) => (
            error.code,
            field.key.clone().unwrap_or_default(),
            Some(field.path.clone()),
        ),
        None => (error.code, error.key.clone(), None),
    }
}

pub(crate) async fn login_named(harness: &Harness, name: &str) -> String {
    let sql = format!("SELECT id FROM hosting_database_user WHERE name = '{name}'");
    eventually(&format!("the row of {name}"), async || {
        !rows(harness, &sql).await.is_empty()
    })
    .await;
    rows(harness, &sql).await.concat()
}

pub(crate) async fn grant_states(harness: &Harness, login: &str) -> Vec<String> {
    rows(
        harness,
        &format!(
            "SELECT state || ' ' || can_read || can_write || can_change FROM hosting_database_grant WHERE database_user_id = '{login}' ORDER BY database_id"
        ),
    )
    .await
}

async fn schema_rights(database: &str, login: &str) -> String {
    inside(
        database,
        &format!(
            "SELECT has_schema_privilege('{login}', 'public', 'USAGE')::text || ' ' || has_schema_privilege('{login}', 'public', 'CREATE')::text"
        ),
    )
    .await
}

async fn ready(harness: &Harness) -> Remote {
    let alice = create(harness, Who::A1, "alice").await;
    state_becomes(harness, &alice, "active").await;
    on_postgres(harness).await
}

#[tokio::test]
async fn a_database_and_its_new_user_on_a_network_server_come_in_one_call_with_completed_rights() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let (shop, app) = (remote.name("shop"), remote.name("app"));
    let base = made(
        &harness,
        Who::A1,
        CREATE,
        json!({
            "name": shop, "server": remote.server, "access": "new", "login": app,
            "password": PASSWORD, "read": false, "write": true, "change": false,
        }),
    )
    .await;
    state_of(&harness, "hosting_database", &base, "active").await;
    let login = login_named(&harness, &app).await;
    state_of(&harness, "hosting_database_user", &login, "active").await;
    assert_eq!(
        grant_states(&harness, &login).await,
        ["active truetruefalse"]
    );
    let view = harness
        .call(Who::A1, USER_GET, json!({ "id": login }))
        .await;
    assert_eq!(
        data(&view)["rights"],
        json!([{ "database": base, "read": true, "write": true, "change": false }])
    );
    assert!(data(&view).get("password").is_none());
    assert_eq!(schema_rights(&shop, &app).await, "true false");
    let tables = inside(
        &shop,
        "SELECT string_agg(a::text, ',') FROM pg_default_acl, unnest(defaclacl) a WHERE defaclobjtype = 'r'",
    )
    .await;
    assert!(tables.contains(&format!("{app}=arwd")), "{tables}");

    data(
        &harness
            .call(
                Who::A1,
                USER_EDIT,
                json!({ "id": login, "rights": [{ "database": base, "change": true }] }),
            )
            .await,
    );
    eventually("the change right reaches the server", async || {
        grant_states(&harness, &login).await == ["active truetruetrue"]
    })
    .await;
    assert_eq!(schema_rights(&shop, &app).await, "true true");

    data(
        &harness
            .call(Who::A1, USER_EDIT, json!({ "id": login, "rights": [] }))
            .await,
    );
    eventually("the rights are taken back", async || {
        grant_states(&harness, &login).await.is_empty()
    })
    .await;
    let connect = format!("SELECT has_database_privilege('{app}', '{shop}', 'CONNECT')::text");
    assert_eq!(count(&harness, &connect).await, "false");
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn apply_again_sends_every_right_the_rows_hold_once_more() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let (shop, app) = (remote.name("shop"), remote.name("app"));
    let base = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": shop, "server": remote.server }),
    )
    .await;
    state_of(&harness, "hosting_database", &base, "active").await;
    let login = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": app, "server": remote.server, "password": PASSWORD, "rights": [{ "database": base, "read": true }] }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;
    let connect = format!("SELECT has_database_privilege('{app}', '{shop}', 'CONNECT')::text");
    assert_eq!(count(&harness, &connect).await, "true");
    execute(
        &harness,
        &format!("REVOKE ALL ON DATABASE \"{shop}\" FROM \"{app}\""),
    )
    .await;
    assert_eq!(count(&harness, &connect).await, "false");

    data(
        &harness
            .call(Who::A1, USER_APPLY, json!({ "id": login }))
            .await,
    );
    eventually("the right is on the server again", async || {
        count(&harness, &connect).await == "true"
    })
    .await;
    assert_eq!(
        grant_states(&harness, &login).await,
        ["active truefalsefalse"]
    );
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_right_the_server_refused_keeps_what_was_asked_and_says_error() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let (shop, app) = (remote.name("shop"), remote.name("app"));
    let base = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": shop, "server": remote.server }),
    )
    .await;
    state_of(&harness, "hosting_database", &base, "active").await;
    let login = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": app, "server": remote.server, "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;
    execute(&harness, &format!("DROP DATABASE \"{shop}\" WITH (FORCE)")).await;

    data(
        &harness
            .call(
                Who::A1,
                USER_EDIT,
                json!({ "id": login, "rights": [{ "database": base, "read": true }] }),
            )
            .await,
    );
    eventually("the refused right says error", async || {
        grant_states(&harness, &login).await == ["error truefalsefalse"]
    })
    .await;
    let view = harness
        .call(Who::A1, USER_GET, json!({ "id": login }))
        .await;
    assert_eq!(
        data(&view)["rights"],
        json!([{ "database": base, "read": true, "write": false, "change": false }])
    );
    assert_eq!(data(&view)["grants"][0]["state"], "error");
    assert!(
        data(&view)["grants"][0]["error"]
            .as_str()
            .is_some_and(|key| key.starts_with("dbclient.error.")),
        "{view:?}"
    );
    assert!(data(&view)["grants"][0].get("detail").is_none());
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn names_of_the_server_of_the_panel_and_of_owner_roles_are_refused_on_a_network_server() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let own = rows(&harness, "SELECT current_database()").await.concat();
    let mut names = vec![
        (
            CREATE,
            "postgres".to_owned(),
            "hosting.database.error.reserved",
        ),
        (
            CREATE,
            "pg_shop".to_owned(),
            "hosting.database.error.reserved",
        ),
        (
            USER_CREATE,
            "keel".to_owned(),
            "hosting.database.error.reserved",
        ),
    ];
    if own.len() <= 57
        && own
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        names.push((CREATE, own, "hosting.database.error.reserved"));
    }
    let shop = remote.name("shop");
    let base = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": shop, "server": remote.server }),
    )
    .await;
    state_of(&harness, "hosting_database", &base, "active").await;
    names.push((
        USER_CREATE,
        format!("{shop}_owner"),
        "hosting.database.error.owner_role",
    ));
    let two = remote.name("two");
    made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": format!("{two}_owner"), "server": remote.server, "password": PASSWORD }),
    )
    .await;
    names.push((CREATE, two, "hosting.database.error.owner_role"));
    for (function, name, key) in names {
        let reply = harness
            .call(
                Who::A1,
                function,
                json!({ "name": name, "server": remote.server, "password": PASSWORD }),
            )
            .await;
        let (_, found, field) = refused(&reply);
        assert_eq!(
            (found.as_str(), field.as_deref()),
            (key, Some("name")),
            "{name}"
        );
    }
    let hosted = harness
        .call(
            Who::A1,
            USER_CREATE,
            json!({ "name": remote.name("app"), "server": remote.server, "password": PASSWORD, "hosts": ["%"] }),
        )
        .await;
    assert_eq!(
        refused(&hosted),
        (
            ErrorCode::Validation,
            "hosting.database.error.hostless".to_owned(),
            Some("hosts".to_owned())
        )
    );
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_database_another_login_owns_refuses_the_change_right_and_a_deletion() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let remote = ready(&harness).await;
    let alice = rows(&harness, "SELECT id FROM hosting_user").await.concat();
    let (legacy, owner) = (remote.name("legacy"), remote.name("lg"));
    let base = Id::generate().to_string();
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO hosting_database (id, account_id, user_id, server_id, name, owner_role, origin, state, on_host, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, 'adopted', 'active', true, now(), now())",
            [
                base.as_str().into(),
                a1.to_string().into(),
                alice.as_str().into(),
                remote.server.as_str().into(),
                legacy.as_str().into(),
                owner.as_str().into(),
            ],
        ))
        .await
        .expect("a database taken over from its server");

    let changing = harness
        .call(
            Who::A1,
            USER_CREATE,
            json!({
                "name": remote.name("app"), "server": remote.server, "password": PASSWORD,
                "rights": [{ "database": base, "read": true, "write": true, "change": true }],
            }),
        )
        .await;
    assert_eq!(
        refused(&changing),
        (
            ErrorCode::Validation,
            "hosting.database.error.change_owned".to_owned(),
            Some("rights".to_owned())
        )
    );
    let deleting = harness
        .call(Who::A1, DELETE, json!({ "ids": [base] }))
        .await;
    assert_eq!(
        refused(&deleting),
        (
            ErrorCode::Conflict,
            "hosting.database.error.adopted".to_owned(),
            None
        )
    );
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT state FROM hosting_database WHERE id = '{base}'")
        )
        .await,
        ["active"]
    );
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_login_that_still_owns_something_on_its_network_server_is_not_deleted() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let (app, kept) = (remote.name("app"), remote.name("kept"));
    let login = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": app, "server": remote.server, "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;
    execute(
        &harness,
        &format!("CREATE DATABASE \"{kept}\" OWNER \"{app}\""),
    )
    .await;

    let refused_delete = harness
        .call(Who::A1, USER_DELETE, json!({ "ids": [login] }))
        .await;
    let error = refused_delete
        .error()
        .expect("a login owning a database stays");
    assert_eq!(
        (error.code, error.key.as_str()),
        (ErrorCode::Conflict, "hosting.database.error.owns")
    );
    let left = error.params["left"].as_str().unwrap_or_default();
    assert!(left.contains(&kept), "{left}");
    assert_eq!(can_log_in(&harness, &app).await, "true");

    execute(&harness, &format!("DROP DATABASE \"{kept}\"")).await;
    let deleted = harness
        .call(Who::A1, USER_DELETE, json!({ "ids": [login] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    eventually("the login is dropped on its server", async || {
        can_log_in(&harness, &app).await.is_empty()
    })
    .await;
    assert!(databases(&harness, &remote).await.is_empty());
    clean(&harness, &remote).await;
    harness.finish().await;
}
