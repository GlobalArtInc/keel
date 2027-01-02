use std::future::Future;
use std::time::Duration;

use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel_sdk::types::Via;
use keel_testkit::{
    Answer, EVENTS_PATH, ErrorCode, Harness, HttpOptions, Reply, TestHttp, Who, tokio,
};

use super::account_delete::{MARKED, VICTIM_SECOND, seed};

const DELETE: &str = "keel.principal.delete";
const DELETE_OWN: &str = "keel.principal.error.delete_own";
const LAST_ADMIN: &str = "keel.principal.error.last_admin";
const ROWS_REMAIN: &str = "keel.principal.error.rows_remain";
const UPDATE: &str = "keel.principal.update";
const NOT_FOUND: &str = "keel.error.not_found";
const PRINCIPALS: i64 = i64::from_be_bytes(*b"keelprin");
const PASSWORD: &str = "correct-horse";
const JSON: (&str, &str) = ("content-type", "application/json");
const REFUSED: [&str; 2] = ["peer_product.principal_id", "plugin_state.principal_id"];
const KEPT_AS_HISTORY: [&str; 7] = [
    "audit_call.actor_principal_id",
    "audit_call.principal_id",
    "auth_grant.created_by",
    "settings_brand.updated_by",
    "settings_value.updated_by",
    "task_job.principal_id",
    "update_run.principal_id",
];
const HOLDS_A_NAME: [&str; 4] = [
    "notify_channel.created_by",
    "plugin_state.changed_by",
    "update_run.requested_by",
    "webhook_subscription.created_by",
];

async fn boot() -> Harness {
    Harness::new()
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::settings::MODULE)
        .module(&keel_system::audit::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::webhooks::MODULE)
        .module(&keel_system::update::MODULE)
        .module(&keel_system::peers::MODULE)
        .module(&keel_system::plugins::MODULE)
        .boot()
        .await
}

async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

async fn login(harness: &Harness, account: Id, name: &str, level: Level) -> Principal {
    let id = Id::generate();
    execute(
        harness,
        &format!(
            "INSERT INTO keel_principal (id, account_id, login, level, created_at, updated_at) \
             VALUES ('{id}', '{account}', '{name}', '{}', now(), now())",
            level.as_str()
        ),
    )
    .await;
    Principal {
        id,
        login: name.to_owned(),
        level,
        account_id: account,
        ..harness.principal(Who::A1).clone()
    }
}

async fn delete(harness: &Harness, by: &Principal, ids: &[Id]) -> Reply {
    harness
        .call_as_principal(by, DELETE, json!({ "ids": ids }))
        .await
}

fn deleted(reply: &Reply, count: u64) {
    assert_eq!(
        reply.data(),
        Some(&json!({ "deleted": count })),
        "{:?}",
        reply.error()
    );
}

fn refused(reply: &Reply, code: ErrorCode, key: &str, params: &Value) {
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("{key} was expected, got {:?}", reply.data()));
    assert_eq!((error.code, error.key.as_str()), (code, key), "{error:?}");
    assert_eq!(&json!(error.params), params, "{error:?}");
}

async fn logins(harness: &Harness) -> Vec<String> {
    harness
        .database()
        .rows("SELECT login FROM keel_principal ORDER BY login")
        .await
}

async fn columns_naming(harness: &Harness, principal: Id) -> Vec<String> {
    let columns = harness
        .database()
        .rows(
            "SELECT conrelid::regclass::text || '.' || a.attname FROM pg_constraint c \
             JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1] \
             WHERE c.contype = 'f' AND c.confrelid = 'keel_principal'::regclass \
             UNION SELECT c.table_name || '.' || c.column_name FROM information_schema.columns c \
             WHERE c.table_schema = current_schema() \
             AND (c.column_name LIKE '%principal\\_id' OR c.column_name LIKE '%\\_by' \
             OR c.column_name LIKE '%signed\\_in\\_id') ORDER BY 1",
        )
        .await;
    let mut naming = Vec::new();
    for column in columns {
        let exempt = [&REFUSED[..], &KEPT_AS_HISTORY, &HOLDS_A_NAME].concat();
        if exempt.contains(&column.as_str()) {
            continue;
        }
        let (table, name) = column.split_once('.').expect("a table and a column");
        let rows = harness
            .database()
            .rows(&format!(
                "SELECT count(*)::text FROM {table} WHERE {name} = '{principal}'"
            ))
            .await;
        naming.push(format!("{column} {}", rows[0] != "0"));
    }
    naming
}

#[tokio::test]
async fn deleting_a_login_empties_every_column_that_names_it_and_leaves_its_account_and_the_others()
{
    let harness = boot().await;
    let victim = harness.principal(Who::A1).clone();
    let bystander = harness.principal(Who::A2).clone();
    seed(&harness, &victim, &bystander).await;
    let (v, va) = (victim.id, victim.account_id);
    let second = format!("(SELECT id FROM keel_principal WHERE login = '{VICTIM_SECOND}')");
    execute(
        &harness,
        &format!(
            "INSERT INTO auth_token (id, token_hash, principal_id, account_id, link_principal_id, \
             name, level, scope, ip_allow, created_at) VALUES \
             ('x-token-linked-v', 'x-token-hash-linked-v', {second}, '{va}', '{v}', 't', 'user', '\"full\"', '[]', now());
             INSERT INTO auth_login_key (key_hash, principal_id, issued_by, redirect, expires_at, \
             created_at) VALUES ('x-key-issued-v', {second}, '{v}', '/', now(), now());
             INSERT INTO auth_session (id_hash, principal_id, account_id, actor_principal_id, kind, \
             created_at, idle_until, absolute_until) VALUES \
             ('x-session-actor-v', {second}, '{va}', '{v}', 'su', now(), now(), now());
             INSERT INTO auth_token (id, token_hash, principal_id, account_id, parent_token_id, name, \
             level, scope, ip_allow, created_at) VALUES \
             ('b-token-issued', 'b-token-issued', '{b}', '{ba}', 'x-token-v1', 't', 'user', '\"full\"', '[]', now());
             INSERT INTO auth_session (id_hash, principal_id, account_id, parent_token_id, kind, \
             created_at, idle_until, absolute_until) VALUES \
             ('b-session-opened', '{b}', '{ba}', 'x-token-v1', 'session', now(), now(), now());
             INSERT INTO peer_pair_code (id, code_hash, scopes_json, expires_at, created_by, \
             created_at) VALUES ('code', 'code', '{{}}', now(), '{v}', now());
             INSERT INTO keel_idempotency (principal_id, key, func, request_hash, status, \
             response_json, created_at, expires_at) VALUES \
             ('{v}', 'once', 'f', 'h', 'done', '{{}}', now(), now() + interval '1 day'), \
             ('{b}', 'once', 'f', 'h', 'done', '{{}}', now(), now() + interval '1 day')",
            b = bystander.id,
            ba = bystander.account_id,
        ),
    )
    .await;
    let named = columns_naming(&harness, v).await;
    assert!(
        named.iter().all(|column| column.ends_with(" true")),
        "a column that names a login is seeded, so a new one shows here: {named:?}"
    );
    let before = harness.database().rows(MARKED).await;

    let reply = delete(&harness, harness.principal(Who::Reseller), &[v, v]).await;
    deleted(&reply, 1);

    let named = columns_naming(&harness, v).await;
    assert!(
        named.iter().all(|column| column.ends_with(" false")),
        "{named:?}"
    );
    let after = harness.database().rows(MARKED).await;
    let gone: Vec<&str> = before
        .iter()
        .filter(|row| !after.contains(row))
        .map(String::as_str)
        .collect();
    assert_eq!(
        gone,
        [
            "x-address-v1",
            "x-challenge-v1",
            "x-delivery-v",
            "x-direct-v",
            "x-grant-v1",
            "x-identity-v1",
            "x-key-issued-v",
            "x-key-linked",
            "x-key-v1",
            "x-mail-v1",
            "x-message-v",
            "x-passkey-v1",
            "x-password-v1",
            "x-pref-v1",
            "x-recovery-v1",
            "x-session-actor-v",
            "x-session-child",
            "x-session-linked",
            "x-session-root",
            "x-session-su-child",
            "x-subscription-v",
            "x-token-linked-v",
            "x-token-v1",
            "x-totp-v1",
        ]
    );
    let left = harness
        .database()
        .rows(&format!(
            "SELECT login FROM keel_principal WHERE account_id = '{va}' \
             UNION ALL SELECT state FROM keel_account WHERE id = '{va}' \
             UNION ALL SELECT coalesce(su_id_hash, 'no su') FROM auth_session WHERE id_hash = 'b-admin-session' \
             UNION ALL SELECT new_level FROM auth_method WHERE new_account_id = '{va}' \
             UNION ALL SELECT id FROM auth_token WHERE revoked_at IS NOT NULL \
             UNION ALL SELECT id_hash FROM auth_session WHERE revoked_at IS NOT NULL \
             UNION ALL SELECT principal_id FROM keel_idempotency WHERE key = 'once' \
             UNION ALL SELECT type || ' ' || data_json::text FROM keel_outbox WHERE subject_json->>'id' = '{v}' AND type <> 'keel.principal.created'"
        ))
        .await;
    assert_eq!(
        left,
        [
            VICTIM_SECOND.to_owned(),
            "active".to_owned(),
            "no su".to_owned(),
            "user".to_owned(),
            "b-token-issued".to_owned(),
            "b-session-opened".to_owned(),
            bystander.id.to_string(),
            format!("keel.principal.deleted {{\"id\": \"{v}\"}}"),
        ]
    );
    harness.finish().await;
}

async fn signed_in(harness: &Harness, http: &TestHttp, who: Who) -> String {
    let id = harness.principal(who).id;
    let set = harness
        .call(
            Who::Owner,
            "auth.password.set",
            json!({ "principal": id, "password": PASSWORD }),
        )
        .await;
    assert!(set.data().is_some(), "{who}: {:?}", set.error());
    let answer = sign_in(http, who).await;
    assert_eq!(answer.status, 200, "{who}: {}", answer.body);
    answer.session_cookie().expect("a session cookie")
}

async fn sign_in(http: &TestHttp, who: Who) -> Answer {
    http.request(
        "POST",
        "/api/v1/call/auth.login",
        &[JSON],
        Some(&json!({ "login": who.login(), "password": PASSWORD }).to_string()),
    )
    .await
}

async fn listing(http: &TestHttp, credential: (&str, &str)) -> u16 {
    http.request(
        "POST",
        "/api/v1/call/keel.account.list",
        &[credential, JSON],
        Some("{}"),
    )
    .await
    .status
}

#[tokio::test]
async fn the_session_the_token_and_the_event_stream_of_a_deleted_login_end_with_it() {
    let harness = boot().await;
    let http = harness
        .http_with(HttpOptions {
            sse_keep_alive: Duration::from_millis(200),
            ..HttpOptions::default()
        })
        .await;
    let cookie = signed_in(&harness, &http, Who::A1).await;
    let minted = harness
        .call(Who::A1, "auth.token.create", json!({ "name": "deleted" }))
        .await;
    let token = minted
        .data()
        .and_then(|data| data["token"].as_str())
        .map(|token| format!("Bearer {token}"))
        .unwrap_or_else(|| panic!("a token was expected: {:?}", minted.error()));
    let mut stream = http
        .stream(EVENTS_PATH, &[("cookie", cookie.as_str())])
        .await;
    assert_eq!(stream.status(), 200);
    stream.next().await;
    assert_eq!(listing(&http, ("cookie", &cookie)).await, 200);
    assert_eq!(listing(&http, ("authorization", &token)).await, 200);

    let victim = harness.principal(Who::A1).id;
    deleted(
        &delete(&harness, harness.principal(Who::Reseller), &[victim]).await,
        1,
    );

    assert_eq!(listing(&http, ("cookie", &cookie)).await, 401);
    assert_eq!(listing(&http, ("authorization", &token)).await, 401);
    assert_eq!(sign_in(&http, Who::A1).await.status, 401);
    assert!(
        stream.closes_within(Duration::from_secs(5)).await,
        "the stream of a deleted login closes"
    );
    drop(stream);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn a_login_does_not_delete_itself_the_one_that_entered_it_a_higher_one_or_a_foreign_one() {
    let harness = boot().await;
    let admin = harness.principal(Who::Admin).clone();
    let a1 = harness.principal(Who::A1).clone();
    let root = Id::ROOT_ACCOUNT;
    let owner = login(&harness, root, "owner-row", Level::Owner).await;
    let entered = Principal {
        actor: Some(Box::new(Principal {
            via: Via::Su,
            ..admin.clone()
        })),
        ..login(&harness, root, "admin-two", Level::Admin).await
    };
    let sibling = login(&harness, a1.account_id, "a1-two", Level::User).await;
    let before = logins(&harness).await;

    for (by, ids, own) in [
        (&a1, vec![sibling.id, a1.id], "a1"),
        (&entered, vec![entered.id], "admin-two"),
        (&entered, vec![admin.id], "admin"),
    ] {
        refused(
            &delete(&harness, by, &ids).await,
            ErrorCode::Conflict,
            DELETE_OWN,
            &json!({ "login": own }),
        );
    }
    refused(
        &delete(&harness, &admin, &[sibling.id, owner.id]).await,
        ErrorCode::Forbidden,
        "keel.principal.error.level_above_caller",
        &json!({ "level": "owner" }),
    );
    let foreign = harness.principal(Who::A2).id;
    refused(
        &delete(&harness, &a1, &[sibling.id, foreign]).await,
        ErrorCode::NotFound,
        NOT_FOUND,
        &json!({}),
    );
    assert_eq!(logins(&harness).await, before);
    harness.finish().await;
}

#[tokio::test]
async fn the_last_active_administrator_stays_also_when_two_delete_each_other() {
    let harness = boot().await;
    let admin = harness.principal(Who::Admin).clone();
    let owner = harness.principal(Who::Owner);
    let second = login(&harness, Id::ROOT_ACCOUNT, "admin-two", Level::Admin).await;
    execute(
        &harness,
        "UPDATE keel_principal SET state = 'suspended' WHERE login = 'admin-two'",
    )
    .await;
    refused(
        &delete(&harness, owner, &[admin.id]).await,
        ErrorCode::Conflict,
        LAST_ADMIN,
        &json!({ "login": "admin" }),
    );
    execute(
        &harness,
        "UPDATE keel_principal SET state = 'active' WHERE login = 'admin-two'",
    )
    .await;
    let both = delete(&harness, owner, &[admin.id, second.id]).await;
    assert_eq!(
        both.error().map(|error| error.key.as_str()),
        Some(LAST_ADMIN)
    );

    let (first, other) = queued(
        &harness,
        delete(&harness, &admin, &[second.id]),
        delete(&harness, &second, &[admin.id]),
    )
    .await;
    let (done, late, last) = if first.data().is_some() {
        (first, other, "admin")
    } else {
        (other, first, "admin-two")
    };
    deleted(&done, 1);
    refused(
        &late,
        ErrorCode::Conflict,
        LAST_ADMIN,
        &json!({ "login": last }),
    );
    harness.finish().await;
}

async fn queued(
    harness: &Harness,
    first: impl Future<Output = Reply>,
    second: impl Future<Output = Reply>,
) -> (Reply, Reply) {
    let held = begin(harness).await;
    held.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({PRINCIPALS})"))
        .await
        .expect("the lock is taken");
    let (first, second, ()) = tokio::join!(first, second, async {
        until_waiting(harness, 2).await;
        commit(held).await;
    });
    (first, second)
}

#[tokio::test]
async fn the_last_active_administrator_is_neither_demoted_nor_moved_also_while_another_is_deleted()
{
    let harness = boot().await;
    let owner = harness.principal(Who::Owner);
    let admin = harness.principal(Who::Admin).id;
    let demotion = |id: Id| json!({ "id": id, "level": "user" });
    let mut moved = demotion(admin);
    moved["account"] = json!(harness.fixtures().accounts.a1);
    for params in [demotion(admin), moved.clone()] {
        refused(
            &harness.call(Who::Owner, UPDATE, params).await,
            ErrorCode::Conflict,
            LAST_ADMIN,
            &json!({ "login": "admin" }),
        );
    }
    let renamed = harness
        .call(Who::Owner, UPDATE, json!({ "id": admin, "login": "chief" }))
        .await;
    assert!(renamed.data().is_some(), "{:?}", renamed.error());

    let second = login(&harness, Id::ROOT_ACCOUNT, "admin-two", Level::Admin).await;
    let done = harness.call(Who::Owner, UPDATE, moved).await;
    assert!(done.data().is_some(), "{:?}", done.error());

    let third = login(&harness, Id::ROOT_ACCOUNT, "admin-three", Level::Admin).await;
    let (deletion, change) = queued(
        &harness,
        delete(&harness, owner, &[second.id]),
        harness.call(Who::Owner, UPDATE, demotion(third.id)),
    )
    .await;
    let (late, last) = if deletion.data().is_some() {
        (change, "admin-three")
    } else {
        assert!(change.data().is_some(), "{:?}", change.error());
        (deletion, "admin-two")
    };
    refused(
        &late,
        ErrorCode::Conflict,
        LAST_ADMIN,
        &json!({ "login": last }),
    );
    let left = harness
        .database()
        .rows("SELECT login FROM keel_principal WHERE level = 'admin'")
        .await;
    assert_eq!(left, [last]);
    harness.finish().await;
}

#[tokio::test]
async fn the_login_of_a_plugin_is_no_administrator_whatever_its_level() {
    let harness = boot().await;
    let owner = harness.principal(Who::Owner);
    let admin = harness.principal(Who::Admin).id;
    let plugin = login(&harness, Id::ROOT_ACCOUNT, "plugin-hello", Level::Admin).await;
    execute(
        &harness,
        "UPDATE keel_principal SET role = 'plugin' WHERE login = 'plugin-hello'",
    )
    .await;
    for reply in [
        delete(&harness, owner, &[admin]).await,
        harness
            .call(Who::Owner, UPDATE, json!({ "id": admin, "level": "user" }))
            .await,
        harness
            .call(Who::Owner, UPDATE, json!({ "id": admin, "role": "plugin" }))
            .await,
    ] {
        refused(
            &reply,
            ErrorCode::Conflict,
            LAST_ADMIN,
            &json!({ "login": "admin" }),
        );
    }
    execute(
        &harness,
        "UPDATE keel_principal SET state = 'suspended' WHERE login = 'admin'",
    )
    .await;
    let lowered = json!({ "id": plugin.id, "level": "user" });
    let lowered = harness.call(Who::Owner, UPDATE, lowered).await;
    assert!(lowered.data().is_some(), "{:?}", lowered.error());
    harness.finish().await;
}

#[tokio::test]
async fn the_login_of_a_link_or_of_a_plugin_is_refused_and_takes_the_whole_batch_back() {
    let harness = boot().await;
    let admin = harness.principal(Who::Admin);
    let ordinary = harness.principal(Who::A1).id;
    let root = Id::ROOT_ACCOUNT;
    let link = login(&harness, root, "peer-x", Level::Service).await;
    let plugin = login(&harness, root, "plugin-hello", Level::User).await;
    execute(
        &harness,
        &format!(
            "INSERT INTO settings_pref (principal_id, key, value, updated_at) \
             VALUES ('{ordinary}', 'kept', '1', now());
             INSERT INTO peer_product (id, instance_id, products_json, keel_version, protocol, url, \
             public_key, inbound_token_hash, inbound_scopes_json, outbound_token_enc, status, \
             created_at, principal_id) VALUES ('{id}', 'instance-x', '[]', '0.7.0', 1, \
             'https://ns.example', 'key', 'hash', '{{}}', 'sealed', 'active', now(), '{}');
             INSERT INTO plugin_state (id, enabled, level, principal_id, changed_at, changed_by) \
             VALUES ('hello', false, 'user', '{}', now(), 'admin')",
            link.id,
            plugin.id,
            id = Id::generate(),
        ),
    )
    .await;
    let before = logins(&harness).await;
    refused(
        &delete(&harness, admin, &[ordinary, link.id]).await,
        ErrorCode::Conflict,
        "peer.error.principal_linked",
        &json!({ "login": "peer-x", "peer": "https://ns.example" }),
    );
    refused(
        &delete(&harness, admin, &[ordinary, plugin.id]).await,
        ErrorCode::Conflict,
        "plugin.error.principal_plugin",
        &json!({ "login": "plugin-hello", "plugin": "hello" }),
    );
    assert_eq!(logins(&harness).await, before);
    let kept = harness
        .database()
        .rows("SELECT key FROM settings_pref UNION ALL SELECT type FROM keel_outbox WHERE type = 'keel.principal.deleted'")
        .await;
    assert_eq!(kept, ["kept"], "the rows of the ordinary login came back");

    execute(&harness, "DELETE FROM peer_product").await;
    deleted(&delete(&harness, admin, &[ordinary, link.id]).await, 2);
    harness.finish().await;
}

async fn begin(harness: &Harness) -> Db {
    Db::from_transaction(harness.db().begin().await.expect("a transaction"))
}

async fn commit(held: Db) {
    held.into_transaction()
        .expect("the test alone holds the transaction")
        .expect("a transaction")
        .commit()
        .await
        .expect("the change commits");
}

async fn until_waiting(harness: &Harness, calls: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let waiting = harness
            .database()
            .rows(
                "SELECT pid::text FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .await;
        if waiting.len() >= calls {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{calls} call(s) did not wait on a lock"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn an_edit_or_a_deletion_that_read_a_login_before_it_changed_or_went_writes_nothing() {
    let harness = boot().await;
    for (func, name) in [(UPDATE, "admin-two"), (DELETE, "admin-three")] {
        let id = login(&harness, Id::ROOT_ACCOUNT, name, Level::Admin)
            .await
            .id;
        let params = match func {
            UPDATE => json!({ "id": id, "login": "renamed", "lang": "ru" }),
            _ => json!({ "ids": [id] }),
        };
        let changed = (
            ErrorCode::Conflict,
            "keel.principal.error.changed",
            json!({ "login": name }),
        );
        let gone = (ErrorCode::NotFound, NOT_FOUND, json!({}));
        for (meanwhile, (code, key, named), left) in [
            (
                "UPDATE keel_principal SET role = 'member'",
                &changed,
                Some("admin member en"),
            ),
            (
                "UPDATE keel_principal SET level = 'user'",
                &changed,
                Some("user member en"),
            ),
            ("DELETE FROM keel_principal", &gone, None),
        ] {
            let held = begin(&harness).await;
            held.execute_unprepared(&format!("{meanwhile} WHERE id = '{id}'"))
                .await
                .unwrap_or_else(|error| panic!("{meanwhile}: {error}"));
            let (reply, ()) = tokio::join!(harness.call(Who::Owner, func, params.clone()), async {
                until_waiting(&harness, 1).await;
                commit(held).await;
            });
            refused(&reply, *code, key, named);
            let kept = harness
                .database()
                .rows(&format!(
                    "SELECT concat_ws(' ', level, role, lang) FROM keel_principal WHERE id = '{id}' \
                     UNION ALL SELECT type FROM keel_outbox WHERE subject_json->>'id' = '{id}'"
                ))
                .await;
            assert_eq!(kept, Vec::from_iter(left), "{func} after {meanwhile}");
        }
    }
    harness.finish().await;
}

fn session(id: &str, parent: &str, principal: &Principal) -> String {
    format!(
        "INSERT INTO auth_session (id_hash, principal_id, account_id, parent_id_hash, kind, \
         created_at, idle_until, absolute_until) VALUES ('{id}', '{}', '{}', {parent}, \
         'session', now(), now(), now())",
        principal.id, principal.account_id
    )
}

fn password(principal: &Principal) -> String {
    format!(
        "INSERT INTO auth_password (principal_id, hash, updated_at) VALUES ('{}', 'h', now())",
        principal.id
    )
}

fn signing_in(principal: &Principal) -> String {
    format!(
        "SELECT 1 FROM auth_password WHERE principal_id = '{}' FOR SHARE",
        principal.id
    )
}

async fn deleted_while(harness: &Harness, ids: &[Id], first: &str, then: &str) -> Reply {
    let held = begin(harness).await;
    held.execute_unprepared(first)
        .await
        .unwrap_or_else(|error| panic!("{first}: {error}"));
    let (reply, ()) = tokio::join!(
        delete(harness, harness.principal(Who::Reseller), ids),
        async {
            until_waiting(harness, 1).await;
            held.execute_unprepared(then)
                .await
                .unwrap_or_else(|error| panic!("{then}: {error}"));
            commit(held).await;
        }
    );
    reply
}

fn by_id(harness: &Harness) -> [Principal; 2] {
    let mut two = [Who::A1, Who::A2].map(|who| harness.principal(who).clone());
    two.sort_by_key(|principal| principal.id);
    two
}

#[tokio::test]
async fn a_session_opened_while_its_login_is_deleted_goes_too_and_a_token_minted_meanwhile_refuses()
{
    let harness = boot().await;
    let [first, second] = by_id(&harness);
    let both = [second.id, first.id];
    let bystander = harness.principal(Who::Unrelated);
    for sql in [password(&second), session("entered", "NULL", &second)] {
        execute(&harness, &sql).await;
    }
    let minted = format!(
        "INSERT INTO auth_token (id, token_hash, principal_id, account_id, name, level, scope, \
         ip_allow, created_at) VALUES ('minted', 'minted', '{}', '{}', 't', 'user', '\"full\"', '[]', now())",
        second.id, second.account_id
    );
    for (meanwhile, login) in [
        (minted, second.login.clone()),
        (
            session("under", "'entered'", bystander),
            format!("{}, {}", first.login, second.login),
        ),
    ] {
        let reply = deleted_while(&harness, &both, &meanwhile, "SELECT 1").await;
        let error = reply.error().expect("a refusal");
        assert_eq!(
            (error.code, error.key.as_str(), &error.params["login"]),
            (ErrorCode::Conflict, ROWS_REMAIN, &json!(login)),
            "{error:?}"
        );
        assert!(error.params["detail"].is_string(), "{error:?}");
    }

    let opened = session("signed-in", "NULL", &second);
    deleted(
        &deleted_while(&harness, &both, &signing_in(&second), &opened).await,
        2,
    );
    let left = harness
        .database()
        .rows("SELECT id_hash FROM auth_session UNION ALL SELECT id FROM auth_token")
        .await;
    assert!(left.is_empty(), "{left:?}");
    harness.finish().await;
}

#[tokio::test]
async fn a_sign_in_that_ends_the_session_of_another_login_of_the_batch_is_no_deadlock() {
    let harness = boot().await;
    let [first, second] = by_id(&harness);
    for sql in [
        password(&first),
        password(&second),
        session("in-the-browser", "NULL", &first),
    ] {
        execute(&harness, &sql).await;
    }
    let replaced = format!(
        "UPDATE auth_session SET revoked_at = now() WHERE id_hash = 'in-the-browser'; {}",
        session("signed-in", "NULL", &second)
    );
    let ids = [first.id, second.id];
    deleted(
        &deleted_while(&harness, &ids, &signing_in(&second), &replaced).await,
        2,
    );
    harness.finish().await;
}
