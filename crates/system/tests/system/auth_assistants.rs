use std::sync::Arc;

use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::ConnectionTrait;
use keel_sdk::system::{ASSISTANT_ENABLED, Authenticated, Authenticator, Client, Credential};
use keel_sdk::types::{PeerScope, Scope};
use keel_system::auth::{
    ASSISTANT_CREATE, ASSISTANT_DEFAULT_DAYS, ASSISTANT_DEFAULT_DAYS_WITH_RIGHTS, ASSISTANT_LIST,
    ASSISTANT_MANAGE, ASSISTANT_MAX_DAYS, ASSISTANT_TOKEN_PREFIX, MODULE,
};
use keel_testkit::{ErrorCode, Harness, Reply, Who, tokio};

async fn switch(harness: &Harness, on: bool) {
    let params = json!({ "key": ASSISTANT_ENABLED, "value": on });
    data(harness.call(Who::Admin, "settings.set", params).await);
}

async fn boot() -> Harness {
    let harness = Harness::new()
        .module(&MODULE)
        .module(&keel_system::settings::MODULE)
        .boot()
        .await;
    switch(&harness, true).await;
    harness
}

fn data(reply: Reply) -> Value {
    reply
        .data()
        .cloned()
        .unwrap_or_else(|| panic!("{:?}", reply.error()))
}

fn refused(reply: &Reply, code: ErrorCode, key: &str) {
    let error = reply.error().expect("a refusal");
    assert_eq!((error.code, error.key.as_str()), (code, key));
}

async fn issue(harness: &Harness, params: Value) -> (String, String) {
    let issued = data(harness.call(Who::Admin, ASSISTANT_CREATE, params).await);
    let text = |member: &str| issued[member].as_str().expect("a text").to_owned();
    (text("id"), text("token"))
}

async fn issue_for(harness: &Harness, who: Who) -> (String, String) {
    let id = harness.principal(who).id;
    issue(harness, json!({ "name": "desk", "principalId": id })).await
}

async fn authenticate(
    harness: &Harness,
    credential: Credential,
    ip: &str,
) -> Result<Option<Authenticated>> {
    let client = Client {
        ip: Some(ip.parse().expect("an address")),
        ..Client::default()
    };
    let db = Db::from_connection(harness.db().clone());
    let authenticators = harness.registry().contributions();
    for authenticator in authenticators.of::<Arc<dyn Authenticator>>() {
        if let Some(found) = authenticator
            .authenticate(&credential, &client, &db)
            .await?
        {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

async fn enter(harness: &Harness, token: &str) -> Result<Option<Authenticated>> {
    authenticate(
        harness,
        Credential::Assistant(Secret::new(token)),
        "127.0.0.1",
    )
    .await
}

async fn stands(harness: &Harness, token: &str) -> bool {
    match enter(harness, token).await {
        Ok(found) => found.is_some(),
        Err(error) if error.code() == ErrorCode::Unauthenticated => false,
        Err(error) => panic!("{error:?}"),
    }
}

async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

#[tokio::test]
async fn an_assistant_token_acts_as_its_person_with_the_rights_of_its_row_and_none_by_default() {
    let harness = boot().await;
    let a1 = harness.principal(Who::A1).id;
    let (id, token) = issue(
        &harness,
        json!({ "name": "desk", "principalId": a1, "ipAllow": ["127.0.0.0/8"] }),
    )
    .await;
    assert!(token.starts_with(ASSISTANT_TOKEN_PREFIX), "{token}");
    let found = enter(&harness, &token)
        .await
        .expect("an answer")
        .expect("a person");
    assert_eq!(
        (found.principal.id, found.principal.level),
        (a1, Level::User)
    );
    let Scope::Assistant(scope) = found.principal.scope else {
        panic!("{:?}", found.principal.scope);
    };
    assert_eq!(found.principal.assistant, Some(scope));
    assert_eq!(scope.token.to_string(), id);
    assert!(!scope.change && !scope.remove);
    for (change, remove) in [(true, false), (false, true), (true, true)] {
        let (id, token) = issue(
            &harness,
            json!({ "name": "desk", "principalId": a1, "change": change, "remove": remove }),
        )
        .await;
        let rows = harness
            .database()
            .rows(&format!(
                "SELECT concat_ws(' ', scope, assistant -> 'change', assistant -> 'remove') \
                 FROM auth_token WHERE id = '{id}'"
            ))
            .await;
        assert_eq!(rows, [format!("\"read_only\" {change} {remove}")]);
        let found = enter(&harness, &token)
            .await
            .expect("an answer")
            .expect("a person");
        let mark = found.principal.assistant.expect("a mark");
        assert_eq!((mark.change, mark.remove), (change, remove));
        assert_eq!(found.principal.scope, Scope::Assistant(mark));
    }
    let kept = enter(&harness, &token)
        .await
        .expect("an answer")
        .expect("a person");
    assert_eq!(kept.principal.assistant, Some(scope));

    let secret = || Secret::new(token.as_str());
    let outside = authenticate(&harness, Credential::Assistant(secret()), "10.0.0.1").await;
    assert_eq!(
        outside.expect_err("a refusal").code(),
        ErrorCode::Unauthenticated
    );
    for unclaimed in [Credential::Bearer(secret()), Credential::Session(secret())] {
        let answer = authenticate(&harness, unclaimed, "127.0.0.1").await;
        assert!(answer.expect("an answer").is_none());
    }
    execute(&harness, "UPDATE auth_token SET assistant = NULL").await;
    assert!(!stands(&harness, &token).await);
    harness.finish().await;
}

#[tokio::test]
async fn a_token_lives_ninety_days_by_default_thirty_with_a_right_and_a_year_at_most() {
    let harness = boot().await;
    let now = harness.clock().now();
    let (_, token) = issue(&harness, json!({ "name": "0" })).await;
    for params in [
        json!({ "name": "1", "change": true }),
        json!({ "name": "2", "remove": true }),
        json!({ "name": "3", "change": true, "remove": true }),
    ] {
        issue(&harness, params).await;
    }
    let listed = data(harness.call(Who::Admin, ASSISTANT_LIST, json!({})).await);
    let rows = listed["data"].as_array().expect("rows");
    let told: Vec<(bool, bool, i64)> = rows
        .iter()
        .map(|row| {
            let expires: DateTime<Utc> = row["expiresAt"]
                .as_str()
                .expect("a moment")
                .parse()
                .expect("a moment");
            (
                row["change"].as_bool().expect("a flag"),
                row["remove"].as_bool().expect("a flag"),
                (expires - now).num_days(),
            )
        })
        .collect();
    assert_eq!(
        told,
        [
            (false, false, ASSISTANT_DEFAULT_DAYS),
            (true, false, ASSISTANT_DEFAULT_DAYS_WITH_RIGHTS),
            (false, true, ASSISTANT_DEFAULT_DAYS_WITH_RIGHTS),
            (true, true, ASSISTANT_DEFAULT_DAYS_WITH_RIGHTS),
        ]
    );
    assert_eq!(
        (ASSISTANT_DEFAULT_DAYS, ASSISTANT_DEFAULT_DAYS_WITH_RIGHTS),
        (90, 30)
    );

    let last = now + Duration::days(ASSISTANT_MAX_DAYS);
    issue(
        &harness,
        json!({ "name": "year", "change": true, "expiresAt": last }),
    )
    .await;
    for (at, key) in [
        (last + Duration::seconds(1), "auth.error.assistant_expires"),
        (now, "auth.error.token_expires_past"),
    ] {
        let params = json!({ "name": "desk", "expiresAt": at });
        let reply = harness.call(Who::Admin, ASSISTANT_CREATE, params).await;
        let error = reply.error().expect("a refusal");
        assert_eq!(error.fields[0].key.as_deref(), Some(key));
    }

    harness
        .clock()
        .advance(Duration::days(ASSISTANT_DEFAULT_DAYS));
    assert!(!stands(&harness, &token).await);
    harness.finish().await;
}

#[tokio::test]
async fn a_token_is_refused_to_the_owner_a_narrowed_caller_and_for_anyone_not_below_or_out_of_reach()
 {
    let harness = boot().await;
    let own = json!({ "name": "desk" });
    let admin = harness.principal(Who::Admin);
    let of = |who: Who| json!({ "name": "desk", "principalId": harness.principal(who).id });
    let mut narrowed = admin.clone();
    narrowed.scope = Scope::Functions(vec!["auth.*".to_owned()]);
    let wide = json!({ "name": "desk", "change": true, "remove": true });
    let mut peer = admin.clone();
    peer.scope = Scope::Peer(PeerScope {
        functions: vec!["auth.*".to_owned()],
        level: Level::Admin,
        on_behalf: false,
    });
    let mut granted = harness.principal(Who::Reseller).clone();
    granted.grants.insert(ASSISTANT_MANAGE.to_owned(), true);
    let mut at_the_root = granted.clone();
    at_the_root.account_id = admin.account_id;

    for (caller, params, code, key) in [
        (
            harness.principal(Who::Owner),
            own.clone(),
            ErrorCode::Forbidden,
            "auth.error.token_owner",
        ),
        (
            &narrowed,
            own.clone(),
            ErrorCode::Forbidden,
            "auth.error.assistant_scope",
        ),
        (
            &narrowed,
            wide.clone(),
            ErrorCode::Forbidden,
            "auth.error.assistant_scope",
        ),
        (
            &peer,
            wide,
            ErrorCode::Forbidden,
            "auth.error.assistant_scope",
        ),
        (
            harness.principal(Who::Reseller),
            own,
            ErrorCode::Forbidden,
            "keel.error.permission",
        ),
        (
            &granted,
            of(Who::Unrelated),
            ErrorCode::NotFound,
            "keel.error.not_found",
        ),
        (
            &at_the_root,
            of(Who::Admin),
            ErrorCode::Forbidden,
            "auth.error.not_below",
        ),
    ] {
        let reply = harness
            .call_as_principal(caller, ASSISTANT_CREATE, params)
            .await;
        refused(&reply, code, key);
    }
    let rows = harness.database().rows("SELECT id FROM auth_token").await;
    assert!(rows.is_empty(), "{rows:?}");
    harness.finish().await;
}

#[tokio::test]
async fn no_token_is_issued_while_assistants_are_off() {
    let harness = boot().await;
    switch(&harness, false).await;
    let reply = harness
        .call(Who::Admin, ASSISTANT_CREATE, json!({ "name": "desk" }))
        .await;
    refused(&reply, ErrorCode::Forbidden, "auth.error.assistant_off");
    harness.finish().await;
}

#[tokio::test]
async fn an_assistant_token_opens_no_route_of_the_api() {
    let harness = boot().await;
    let (_, token) = issue_for(&harness, Who::A1).await;
    let http = harness.http().await;
    let bearer = format!("Bearer {token}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
    ];
    for (method, path, body) in [
        ("POST", "/api/v1/call/keel.account.list", Some("{}")),
        ("GET", "/api/v1/events", None),
        ("GET", "/api/v1/pipe", None),
        ("GET", "/api/v1/functions", None),
    ] {
        let answer = http.request(method, path, &headers, body).await;
        assert_eq!(answer.status, 401, "{path}: {}", answer.body);
    }
    harness.finish().await;
}

#[tokio::test]
async fn each_kind_of_token_has_its_own_list_and_a_person_sees_only_their_own() {
    let harness = boot().await;
    let (assistant, _) = issue_for(&harness, Who::A1).await;
    let params = json!({ "name": "program" });
    let program = data(harness.call(Who::A1, "auth.token.create", params).await);

    for (who, func, expected) in [
        (Who::Admin, "auth.token.list", vec![program["id"].clone()]),
        (Who::Admin, ASSISTANT_LIST, vec![json!(assistant)]),
        (Who::A1, ASSISTANT_LIST, vec![json!(assistant)]),
        (Who::A2, ASSISTANT_LIST, vec![]),
    ] {
        let page = data(harness.call(who, func, json!({})).await);
        let rows = page["data"].as_array().expect("rows");
        let ids: Vec<Value> = rows.iter().map(|row| row["id"].clone()).collect();
        assert_eq!(ids, expected, "{func} by {who}");
        assert_eq!(page["total"], json!(expected.len()), "{func} by {who}");
        if func == "auth.token.list" {
            assert!(rows[0].get("assistant").is_none(), "{}", rows[0]);
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_token_ends_when_revoked_with_its_person_or_with_the_way_they_signed_in() {
    let harness = boot().await;
    let a1 = harness.principal(Who::A1).id;

    let (id, token) = issue_for(&harness, Who::A1).await;
    let pick = json!({ "id": id });
    let foreign = harness
        .call(Who::A2, "auth.token.revoke", pick.clone())
        .await;
    refused(&foreign, ErrorCode::NotFound, "keel.error.not_found");
    assert!(stands(&harness, &token).await);
    data(harness.call(Who::A1, "auth.token.revoke", pick).await);
    assert!(!stands(&harness, &token).await);

    let password = json!({ "principal": a1, "password": "correct-horse" });
    data(
        harness
            .call(Who::Admin, "auth.password.set", password.clone())
            .await,
    );
    let (_, token) = issue_for(&harness, Who::A1).await;
    execute(
        &harness,
        &format!("UPDATE auth_token SET method = 'passkey', signed_in_id = '{a1}'"),
    )
    .await;
    assert!(stands(&harness, &token).await);
    data(
        harness
            .call(Who::Admin, "auth.password.set", password)
            .await,
    );
    assert!(!stands(&harness, &token).await);

    let (_, token) = issue_for(&harness, Who::A1).await;
    assert!(stands(&harness, &token).await);
    let gone = json!({ "ids": [a1] });
    data(
        harness
            .call(Who::Admin, "keel.principal.delete", gone)
            .await,
    );
    assert!(!stands(&harness, &token).await);
    harness.finish().await;
}
