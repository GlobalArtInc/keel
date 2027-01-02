use std::sync::Arc;

use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::ConnectionTrait;
use keel_sdk::system::{ASSISTANT_ENABLED, Authenticated, Authenticator, Client, Credential};
use keel_sdk::types::{PeerScope, Scope};
use keel_system::auth::{
    ASSISTANT_CREATE, ASSISTANT_DEFAULT_DAYS, ASSISTANT_DEFAULT_DAYS_WITH_RIGHTS, ASSISTANT_LIST,
    ASSISTANT_MANAGE, ASSISTANT_MAX_DAYS, ASSISTANT_OPTIONS, ASSISTANT_STATE,
    ASSISTANT_TOKEN_PREFIX, MODULE,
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

fn granted(harness: &Harness, who: Who) -> Principal {
    let mut caller = harness.principal(who).clone();
    caller.grants.insert(ASSISTANT_MANAGE.to_owned(), true);
    caller
}

fn unread(mut caller: Principal) -> Principal {
    caller
        .grants
        .insert("keel.principal.read".to_owned(), false);
    caller
}

async fn offered(harness: &Harness, caller: &Principal, params: Value) -> (Vec<String>, bool) {
    let reply = harness
        .call_as_principal(caller, ASSISTANT_OPTIONS, params)
        .await;
    let answer = data(reply);
    let choices = answer["data"].as_array().expect("choices");
    let logins = choices
        .iter()
        .map(|choice| {
            let login = choice["label"].as_str().expect("a login");
            let who = Who::ALL
                .into_iter()
                .find(|who| who.login() == login)
                .expect("a fixture");
            let id = harness.principal(who).id;
            assert_eq!(*choice, json!({ "value": id, "label": login }));
            login.to_owned()
        })
        .collect();
    (logins, answer["more"].as_bool().expect("a flag"))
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
    let rights: Vec<Value> = rows.iter().map(|row| row["rights"].clone()).collect();
    assert_eq!(
        rights,
        [
            json!(["read"]),
            json!(["read", "change"]),
            json!(["read", "remove"]),
            json!(["read", "change", "remove"]),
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
async fn a_token_issued_by_an_api_token_stays_inside_it_and_ends_with_it() {
    let harness = boot().await;
    let http = harness.http().await;
    let until = harness.clock().now() + Duration::days(7);
    let params = json!({ "name": "api", "ipAllow": ["127.0.0.0/8"], "expiresAt": until });
    let minted = data(harness.call(Who::Admin, "auth.token.create", params).await);
    let authorization = format!("Bearer {}", minted["token"].as_str().expect("a token"));
    let ask = async |params: Value| {
        http.request(
            "POST",
            &format!("/api/v1/call/{ASSISTANT_CREATE}"),
            &[
                ("authorization", authorization.as_str()),
                ("content-type", "application/json"),
            ],
            Some(&params.to_string()),
        )
        .await
    };
    let a1 = harness.principal(Who::A1).id;
    let issued = ask(json!({ "name": "desk", "principalId": a1 })).await;
    assert_eq!(issued.status, 200, "{}", issued.body);
    let token = issued.json()["data"]["token"]
        .as_str()
        .expect("a token")
        .to_owned();
    let bounded = harness
        .database()
        .rows(
            "SELECT (c.expires_at = p.expires_at AND c.ip_allow = p.ip_allow)::text \
             FROM auth_token c JOIN auth_token p ON p.id = c.parent_token_id",
        )
        .await;
    assert_eq!(bounded, ["true"]);
    for (params, key) in [
        (
            json!({ "name": "desk", "expiresAt": until + Duration::seconds(1) }),
            "auth.error.token_expires_wider",
        ),
        (
            json!({ "name": "desk", "ipAllow": ["0.0.0.0/0"] }),
            "auth.error.token_ip_wider",
        ),
    ] {
        let refused = ask(params).await;
        assert_eq!(refused.status, 422, "{}", refused.body);
        assert_eq!(refused.json()["error"]["fields"][0]["key"], json!(key));
    }
    assert!(stands(&harness, &token).await);
    let params = json!({ "id": minted["id"] });
    data(harness.call(Who::Admin, "auth.token.revoke", params).await);
    assert!(!stands(&harness, &token).await);
    http.stop().await.expect("the server stops");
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

#[tokio::test]
async fn the_people_offered_are_exactly_those_a_token_is_issued_for() {
    let harness = boot().await;
    let reseller = granted(&harness, Who::Reseller);
    for (caller, expected) in [
        (
            harness.principal(Who::Owner).clone(),
            vec!["service", "admin", "reseller", "a1", "a2", "unrelated"],
        ),
        (
            harness.principal(Who::Admin).clone(),
            vec!["admin", "service", "reseller", "a1", "a2", "unrelated"],
        ),
        (reseller.clone(), vec!["reseller", "a1", "a2"]),
        (unread(reseller), vec!["reseller"]),
    ] {
        let (logins, more) = offered(&harness, &caller, json!({})).await;
        assert_eq!(logins, expected, "{}", caller.login);
        assert!(!more);
        for who in Who::ALL {
            let params = json!({ "name": "desk", "principalId": harness.principal(who).id });
            let reply = harness
                .call_as_principal(&caller, ASSISTANT_CREATE, params)
                .await;
            assert_eq!(
                reply.data().is_some(),
                expected.contains(&who.login()),
                "{} for {who}: {:?}",
                caller.login,
                reply.error()
            );
        }
    }
    let user = granted(&harness, Who::A1);
    let (logins, _) = offered(&harness, &user, json!({})).await;
    assert_eq!(logins, ["a1"]);
    harness.finish().await;
}

#[tokio::test]
async fn the_people_offered_are_paged_searched_and_looked_up_within_the_same_reach() {
    let harness = boot().await;
    let admin = harness.principal(Who::Admin);
    let reseller = granted(&harness, Who::Reseller);
    let id = |who: Who| harness.principal(who).id;
    for (caller, params, expected, more) in [
        (admin, json!({ "limit": 1 }), vec!["admin"], true),
        (
            admin,
            json!({ "limit": 2, "cursor": id(Who::Admin) }),
            vec!["service", "reseller"],
            true,
        ),
        (
            admin,
            json!({ "cursor": id(Who::Reseller) }),
            vec!["a1", "a2", "unrelated"],
            false,
        ),
        (
            admin,
            json!({ "search": "A" }),
            vec!["admin", "a1", "a2", "unrelated"],
            false,
        ),
        (admin, json!({ "search": "_" }), vec![], false),
        (
            admin,
            json!({ "values": [id(Who::Unrelated), id(Who::Owner), id(Who::Admin), "x"] }),
            vec!["admin", "unrelated"],
            false,
        ),
        (
            &reseller,
            json!({ "values": [id(Who::A2), id(Who::Unrelated), id(Who::Admin)] }),
            vec!["a2"],
            false,
        ),
        (&reseller, json!({ "search": "unrelated" }), vec![], false),
    ] {
        let told = params.to_string();
        let answer = offered(&harness, caller, params).await;
        let expected: Vec<String> = expected.into_iter().map(str::to_owned).collect();
        assert_eq!(answer, (expected, more), "{told}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn neither_the_people_nor_the_state_is_told_without_the_permission_or_to_an_assistant() {
    let harness = boot().await;
    let mut narrowed = harness.principal(Who::Admin).clone();
    narrowed.scope = Scope::ReadOnly;
    let rights = [AssistantRight::Change, AssistantRight::Remove];
    let assistant = harness.assistant(Who::Admin, &rights);
    let reseller = harness.principal(Who::Reseller);
    for (caller, func, key) in [
        (reseller, ASSISTANT_OPTIONS, "keel.error.permission"),
        (reseller, ASSISTANT_STATE, "keel.error.permission"),
        (&assistant, ASSISTANT_OPTIONS, "keel.error.token_scope"),
        (&assistant, ASSISTANT_STATE, "keel.error.token_scope"),
        (&narrowed, ASSISTANT_OPTIONS, "auth.error.assistant_scope"),
    ] {
        let reply = harness.call_as_principal(caller, func, json!({})).await;
        refused(&reply, ErrorCode::Forbidden, key);
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_holder_of_the_permission_below_the_administrator_is_told_whether_assistants_are_on() {
    let harness = boot().await;
    let holder = granted(&harness, Who::Reseller);
    for on in [true, false] {
        switch(&harness, on).await;
        let reply = harness
            .call_as_principal(&holder, ASSISTANT_STATE, json!({}))
            .await;
        assert_eq!(data(reply), json!({ "enabled": on }));
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_list_names_a_person_only_to_a_caller_who_may_read_them() {
    let harness = boot().await;
    issue_for(&harness, Who::A1).await;
    let reseller = harness.principal(Who::Reseller);
    let blind = unread(reseller.clone());
    let own = unread(harness.principal(Who::A1).clone());
    let named = async |caller: &Principal| {
        let reply = harness
            .call_as_principal(caller, ASSISTANT_LIST, json!({}))
            .await;
        let page = data(reply);
        let rows = page["data"].as_array().expect("rows");
        assert_eq!(rows.len(), 1, "{}", caller.login);
        assert_eq!(rows[0]["principalId"], json!(harness.principal(Who::A1).id));
        rows[0]["principalLogin"].clone()
    };
    assert_eq!(named(harness.principal(Who::Admin)).await, json!("a1"));
    assert_eq!(named(reseller).await, json!("a1"));
    assert_eq!(named(&own).await, json!("a1"));
    assert_eq!(named(&blind).await, Value::Null);

    let elsewhere = harness.principal(Who::Unrelated).account_id;
    let person = harness.principal(Who::A1).id;
    execute(
        &harness,
        &format!("UPDATE keel_principal SET account_id = '{elsewhere}' WHERE id = '{person}'"),
    )
    .await;
    assert_eq!(named(reseller).await, Value::Null);
    harness.finish().await;
}
