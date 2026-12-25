use keel::prelude::*;
use keel::sdk::serde_json;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::db_network::{made, refused, state_of};
use crate::remote::{PASSWORD, count, execute};
use crate::support::{Site, composed, create, data, eventually, panel, rows, state_becomes};

const RECOMPUTE: &str = "hosting.database.recompute";
const OPTIONS: &str = "hosting.database.options";
const CREATE: &str = "hosting.database.create";
const USER_CREATE: &str = "hosting.database.user.create";
const USER_EDIT: &str = "hosting.database.user.edit";
const USER_GET: &str = "hosting.database.user.get";
const USER_LIST: &str = "hosting.database.user.list";
const LOGINS: &str = "hosting_database_user";
const LIMIT: usize = 200;

async fn alice(harness: &Harness) -> String {
    let user = create(harness, Who::A1, "alice").await;
    state_becomes(harness, &user, "active").await;
    user
}

async fn many_databases(harness: &Harness, user: &str, how_many: usize) -> Vec<String> {
    let account = harness.fixtures().accounts.a1;
    let mut ids = Vec::with_capacity(how_many);
    let mut values = Vec::with_capacity(how_many);
    for index in 0..how_many {
        let id = Id::generate().to_string();
        values.push(format!(
            "('{id}', '{account}', '{user}', 'hp_alice_{index:03}', 'active', true, now(), now())"
        ));
        ids.push(id);
    }
    execute(
        harness,
        &format!(
            "INSERT INTO hosting_database (id, account_id, user_id, name, state, on_host, created_at, updated_at) VALUES {}",
            values.join(", ")
        ),
    )
    .await;
    ids
}

async fn login(harness: &Harness, name: &str) -> String {
    let id = made(
        harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": name, "password": PASSWORD }),
    )
    .await;
    state_of(harness, LOGINS, &id, "active").await;
    id
}

async fn grant_all(harness: &Harness, login: &str) {
    execute(
        harness,
        &format!("INSERT INTO hosting_database_grant (database_user_id, database_id, can_read, can_write, can_change, state) SELECT '{login}', id, true, false, false, 'active' FROM hosting_database"),
    )
    .await;
}

async fn matrix(harness: &Harness, who: Who, login: &str) -> Vec<Value> {
    let mut held: Vec<Value> = Vec::new();
    loop {
        let mut query = json!({ "scope": { "id": login }, "limit": 100 });
        if let Some(last) = held.last() {
            query["cursor"] = last["value"].clone();
        }
        let reply = harness.call(who, OPTIONS, query).await;
        let page = data(&reply);
        held.extend(page["data"].as_array().expect("choices").iter().cloned());
        if page["more"] != json!(true) {
            return held;
        }
    }
}

#[tokio::test]
async fn a_list_cut_at_its_limit_says_so_and_keeps_what_was_chosen_beyond_it() {
    let site = Site::new();
    let harness = panel(&site).await;
    let user = alice(&harness).await;
    let ids = many_databases(&harness, &user, LIMIT + 1).await;
    let last = ids.last().expect("a database");
    let ask = async |rights: Value| {
        let values = json!({ "owner": user, "rights": rights });
        let reply = harness
            .call(
                Who::A1,
                RECOMPUTE,
                json!({ "values": values, "changed": "owner" }),
            )
            .await;
        data(&reply).clone()
    };
    let offered = |answer: &Value| -> Vec<Value> {
        answer["options"]["rights"]
            .as_array()
            .expect("choices")
            .iter()
            .map(|choice| choice["value"].clone())
            .collect()
    };

    let cut = ask(json!([])).await;
    assert_eq!(cut["more"], json!({ "existing": false, "rights": true }));
    assert_eq!(offered(&cut).len(), LIMIT);
    assert!(!offered(&cut).contains(&json!(last)));

    let row = json!([{ "database": last, "read": true }]);
    let kept = ask(row.clone()).await;
    assert_eq!(kept["values"]["rights"], row);
    assert_eq!(offered(&kept).last(), Some(&json!(last)));

    execute(
        &harness,
        &format!("DELETE FROM hosting_database WHERE id = '{}'", ids[0]),
    )
    .await;
    let whole = ask(json!([])).await;
    assert_eq!(whole["more"], json!({ "existing": false, "rights": false }));
    assert_eq!(offered(&whole).len(), LIMIT);
    harness.finish().await;
}

#[tokio::test]
async fn a_login_with_more_rights_than_the_limit_keeps_every_one_when_it_is_saved() {
    let site = Site::new();
    let harness = panel(&site).await;
    let user = alice(&harness).await;
    let app = login(&harness, "hp_alice_app").await;
    many_databases(&harness, &user, LIMIT + 1).await;
    grant_all(&harness, &app).await;

    assert_eq!(matrix(&harness, Who::A1, &app).await.len(), LIMIT + 1);
    let read = harness.call(Who::A1, USER_GET, json!({ "id": app })).await;
    let shown = data(&read)["rights"].clone();
    assert_eq!(shown.as_array().expect("rights").len(), LIMIT + 1);
    let saved = harness
        .call(Who::A1, USER_EDIT, json!({ "id": app, "rights": shown }))
        .await;
    data(&saved);
    let held = format!(
        "SELECT count(*)::text FROM hosting_database_grant WHERE database_user_id = '{app}' AND can_read AND state = 'active'"
    );
    assert_eq!(count(&harness, &held).await, (LIMIT + 1).to_string());
    harness.finish().await;
}

#[tokio::test]
async fn a_right_on_a_database_that_is_not_ready_has_a_name_and_can_be_kept_but_not_widened() {
    let site = Site::new();
    let harness = panel(&site).await;
    let user = alice(&harness).await;
    let app = login(&harness, "hp_alice_app").await;
    let broken = many_databases(&harness, &user, 1).await.remove(0);
    grant_all(&harness, &app).await;
    execute(
        &harness,
        "UPDATE hosting_database SET state = 'error', error = 'host.error.timeout'",
    )
    .await;
    execute(
        &harness,
        &format!("INSERT INTO hosting_database (id, account_id, user_id, name, state, on_host, created_at, updated_at) VALUES ('{}', '{}', '{user}', 'hp_alice_unmade', 'error', false, now(), now())", Id::generate(), harness.fixtures().accounts.a1),
    )
    .await;

    assert_eq!(
        matrix(&harness, Who::A1, &app).await,
        [json!({ "value": broken, "label": "hp_alice_000", "locked": ["write", "change"] })]
    );
    assert!(matrix(&harness, Who::A2, &app).await.is_empty());
    let unscoped = harness.call(Who::A1, OPTIONS, json!({})).await;
    assert_eq!(data(&unscoped)["data"], json!([]));

    let save = async |params: Value| {
        let mut body = params;
        body["id"] = json!(app);
        harness.call(Who::A1, USER_EDIT, body).await
    };
    data(&save(json!({ "rights": [{ "database": broken, "read": true }] })).await);
    let widened = save(json!({ "rights": [{ "database": broken, "write": true }] })).await;
    assert_eq!(
        refused(&widened),
        (
            ErrorCode::Validation,
            "hosting.database.error.unready".to_owned(),
            Some("rights".to_owned())
        )
    );
    let moved = save(json!({
        "rights": [{ "database": broken, "read": true }],
        "hosts": ["localhost", "10.0.0.6"],
    }))
    .await;
    assert_eq!(
        refused(&moved),
        (
            ErrorCode::Validation,
            "hosting.database.error.hosts_alone".to_owned(),
            Some("hosts".to_owned())
        )
    );
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT can_read || ' ' || can_write FROM hosting_database_grant WHERE database_user_id = '{app}'")
        )
        .await,
        ["true false"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_right_the_server_did_not_confirm_as_taken_away_stays_in_the_list_and_says_so() {
    let site = Site::new();
    let harness = panel(&site).await;
    let user = alice(&harness).await;
    let app = login(&harness, "hp_alice_app").await;
    many_databases(&harness, &user, 2).await;
    grant_all(&harness, &app).await;
    let listed = async || {
        let reply = harness.call(Who::A1, USER_LIST, json!({})).await;
        let row = &data(&reply)["data"][0];
        json!([row["databases"], row["count"], row["state"], row["error"]])
    };
    let both = json!(["hp_alice_000", "hp_alice_001"]);
    assert_eq!(listed().await, json!([both, 2, "active", null]));

    execute(
        &harness,
        "UPDATE hosting_database_grant SET can_read = false, state = 'error', error = 'host.error.timeout' WHERE database_id = (SELECT id FROM hosting_database WHERE name = 'hp_alice_001')",
    )
    .await;
    assert_eq!(
        listed().await,
        json!([
            both,
            2,
            "active",
            "hosting.database.error.rights_left: hp_alice_001"
        ])
    );
    execute(
        &harness,
        "UPDATE hosting_database_user SET state = 'error', error = 'dbclient.error.timeout'",
    )
    .await;
    assert_eq!(
        listed().await,
        json!([both, 2, "error", "dbclient.error.timeout"])
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_password_in_a_recompute_reaches_neither_the_audit_nor_an_answer() {
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    let user = alice(&harness).await;
    for (server, changed) in [
        (json!("local"), json!("server")),
        (json!("a\u{0}b"), json!("server")),
        (json!("local"), json!(7)),
    ] {
        let reply = harness
            .call(
                Who::A1,
                RECOMPUTE,
                json!({
                    "values": { "server": server, "owner": user, "password": PASSWORD },
                    "changed": changed,
                }),
            )
            .await;
        let shown = serde_json::to_string(&reply.envelope).expect("an envelope");
        assert!(!shown.contains(PASSWORD), "{shown}");
    }
    made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": "hp_alice_shop", "access": "new", "login": "hp_alice_app", "password": PASSWORD }),
    )
    .await;
    let audited = format!("SELECT count(*)::text FROM audit_call WHERE function = '{CREATE}'");
    eventually("the creation is audited", async || {
        count(&harness, &audited).await == "1"
    })
    .await;
    let told = format!(
        "SELECT count(*)::text FROM audit_call WHERE function = '{RECOMPUTE}' OR audit_call::text LIKE '%{PASSWORD}%'"
    );
    assert_eq!(count(&harness, &told).await, "0");
    harness.finish().await;
}
