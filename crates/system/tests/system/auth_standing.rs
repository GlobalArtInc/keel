use keel_sdk::chrono::Duration;
use keel_sdk::prelude::*;
use keel_sdk::serde_json;
use keel_system::auth::{
    ACCOUNT_INACTIVE, MODULE, REASON_PASSWORD, REASON_SUSPENDED, TOTP_STEP_SECONDS,
    decode_totp_secret, totp_code, totp_step,
};
use keel_testkit::{Answer, Harness, TestHttp, Who, tokio};

const PASSWORD: &str = "correct-horse";
const RENEWED: &str = "battery-staple-renewed";
const JSON: (&str, &str) = ("content-type", "application/json");

async fn boot() -> (Harness, TestHttp) {
    let harness = Harness::new().module(&MODULE).boot().await;
    for who in [Who::Admin, Who::Reseller, Who::A1, Who::A2] {
        set_password(&harness, who, PASSWORD).await;
    }
    let http = harness.http().await;
    (harness, http)
}

async fn set_password(harness: &Harness, who: Who, password: &str) {
    let id = harness.principal(who).id;
    let set = harness
        .call(
            Who::Owner,
            "auth.password.set",
            json!({ "principal": id, "password": password }),
        )
        .await;
    assert!(set.data().is_some(), "{who}: {:?}", set.error());
}

async fn guest(http: &TestHttp, func: &str, params: Value) -> Answer {
    http.request(
        "POST",
        &format!("/api/v1/call/{func}"),
        &[JSON],
        Some(&params.to_string()),
    )
    .await
}

async fn login(http: &TestHttp, login: &str, password: &str) -> Answer {
    guest(
        http,
        "auth.login",
        json!({ "login": login, "password": password }),
    )
    .await
}

async fn signed_in(http: &TestHttp, who: Who) -> String {
    let answer = login(http, who.login(), PASSWORD).await;
    assert_eq!(answer.status, 200, "{who}: {}", answer.body);
    answer
        .session_cookie()
        .unwrap_or_else(|| panic!("no session cookie for {who}"))
}

async fn call(http: &TestHttp, cookie: &str, func: &str, params: Value) -> Answer {
    http.request(
        "POST",
        &format!("/api/v1/call/{func}"),
        &[("cookie", cookie), JSON],
        Some(&params.to_string()),
    )
    .await
}

async fn boot_with(http: &TestHttp, cookie: &str) -> Answer {
    http.request("GET", "/api/v1/boot", &[("cookie", cookie)], None)
        .await
}

async fn as_whom(http: &TestHttp, cookie: &str) -> Option<String> {
    let answer = boot_with(http, cookie).await;
    match answer.status {
        200 => Some(
            answer.json()["principal"]["login"]
                .as_str()
                .expect("a login")
                .to_owned(),
        ),
        401 => None,
        status => panic!("boot answered {status}: {}", answer.body),
    }
}

async fn token_of(harness: &Harness, who: Who) -> String {
    let reply = harness
        .call(who, "auth.token.create", json!({ "name": "standing" }))
        .await;
    let data = reply
        .data()
        .unwrap_or_else(|| panic!("auth.token.create by {who}: {:?}", reply.error()));
    data["token"].as_str().expect("the plaintext").to_owned()
}

async fn with_token(http: &TestHttp, token: &str) -> u16 {
    let authorization = format!("Bearer {token}");
    http.request(
        "POST",
        "/api/v1/call/keel.account.list",
        &[("authorization", authorization.as_str()), JSON],
        Some("{}"),
    )
    .await
    .status
}

async fn switch(harness: &Harness, func: &str, account: Id) {
    let reply = harness
        .call(Who::Admin, func, json!({ "id": account }))
        .await;
    assert!(reply.data().is_some(), "{func}: {:?}", reply.error());
}

async fn mark(harness: &Harness, account: Id, state: &str) {
    let marked = harness
        .database()
        .rows(&format!(
            "UPDATE keel_account SET state = '{state}' WHERE id = '{account}' RETURNING state"
        ))
        .await;
    assert_eq!(marked, [state.to_owned()]);
}

async fn rows(harness: &Harness, sql: &str) -> Vec<String> {
    harness.database().rows(sql).await
}

fn refused(answer: &Answer, status: u16, key: &str) {
    assert_eq!(answer.status, status, "{}", answer.body);
    assert_eq!(answer.json()["error"]["key"], json!(key), "{}", answer.body);
}

async fn enrolled(harness: &Harness, who: Who) -> Vec<u8> {
    let enrolled = harness.call(who, "auth.totp.enroll", json!({})).await;
    let secret = enrolled.data().expect("enrolled")["secret"]
        .as_str()
        .expect("a secret")
        .to_owned();
    let secret = decode_totp_secret(&secret).expect("base32");
    let code = totp_code(&secret, totp_step(harness.clock().now())).expect("a code");
    let confirmed = harness
        .call(who, "auth.totp.confirm", json!({ "code": code }))
        .await;
    assert!(confirmed.data().is_some(), "{:?}", confirmed.error());
    secret
}

async fn challenge_of(http: &TestHttp, who: Who) -> String {
    let answer = login(http, who.login(), PASSWORD).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(answer.json()["data"]["state"], json!("totp"));
    answer.json()["data"]["challenge"]
        .as_str()
        .expect("a challenge")
        .to_owned()
}

async fn verify(harness: &Harness, http: &TestHttp, secret: &[u8], challenge: &str) -> Answer {
    harness
        .clock()
        .advance(Duration::seconds(TOTP_STEP_SECONDS));
    let code = totp_code(secret, totp_step(harness.clock().now())).expect("a code");
    guest(
        http,
        "auth.totp.verify",
        json!({ "challenge": challenge, "code": code }),
    )
    .await
}

#[tokio::test]
async fn an_admin_setting_a_password_closes_the_sessions_and_delegations_of_the_target_and_keeps_its_tokens()
 {
    let (harness, http) = boot().await;
    let a1 = harness.principal(Who::A1).id;
    let reseller = harness.principal(Who::Reseller).id;
    let own = signed_in(&http, Who::A1).await;
    let token = token_of(&harness, Who::A1).await;
    let delegating = signed_in(&http, Who::Reseller).await;
    let entered = call(&http, &delegating, "auth.su", json!({ "principal": a1 })).await;
    assert_eq!(entered.status, 200, "{}", entered.body);
    assert_eq!(as_whom(&http, &delegating).await.as_deref(), Some("a1"));

    let set = harness
        .call(
            Who::Admin,
            "auth.password.set",
            json!({ "principal": a1, "password": RENEWED }),
        )
        .await;
    assert!(set.data().is_some(), "{:?}", set.error());
    assert_eq!(as_whom(&http, &own).await, None);
    assert_eq!(with_token(&http, &token).await, 200);
    assert_eq!(
        as_whom(&http, &delegating).await.as_deref(),
        Some("reseller")
    );

    let set = harness
        .call(
            Who::Admin,
            "auth.password.set",
            json!({ "principal": reseller, "password": RENEWED }),
        )
        .await;
    assert!(set.data().is_some(), "{:?}", set.error());
    assert_eq!(as_whom(&http, &delegating).await, None);
    assert_eq!(
        rows(
            &harness,
            "SELECT DISTINCT reason FROM auth_session WHERE revoked_at IS NOT NULL"
        )
        .await,
        [REASON_PASSWORD]
    );
    assert_eq!(login(&http, "a1", RENEWED).await.status, 200);
    harness.finish().await;
}

#[tokio::test]
async fn a_principal_changing_its_own_password_keeps_the_current_session_and_closes_the_others() {
    let (harness, http) = boot().await;
    let current = signed_in(&http, Who::A1).await;
    let other = signed_in(&http, Who::A1).await;
    let changed = call(
        &http,
        &current,
        "auth.password.set",
        json!({ "current": PASSWORD, "password": RENEWED }),
    )
    .await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    assert_eq!(as_whom(&http, &current).await.as_deref(), Some("a1"));
    assert_eq!(as_whom(&http, &other).await, None);
    harness.finish().await;
}

#[tokio::test]
async fn a_second_factor_started_with_the_old_password_does_not_sign_in_after_the_change() {
    let (harness, http) = boot().await;
    let secret = enrolled(&harness, Who::A1).await;
    let challenge = challenge_of(&http, Who::A1).await;
    let set = harness
        .call(
            Who::Admin,
            "auth.password.set",
            json!({ "principal": harness.principal(Who::A1).id, "password": RENEWED }),
        )
        .await;
    assert!(set.data().is_some(), "{:?}", set.error());
    let late = verify(&harness, &http, &secret, &challenge).await;
    refused(&late, 401, "auth.error.challenge");
    assert_eq!(
        rows(&harness, "SELECT count(*)::text FROM auth_session").await,
        ["0"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_suspended_account_refuses_every_way_in_after_the_right_secret_and_a_wrong_password_answers_as_before()
 {
    let (harness, http) = boot().await;
    let accounts = harness.fixtures().accounts.clone();
    let a1 = harness.principal(Who::A1).id;
    let secret = enrolled(&harness, Who::A2).await;
    let challenge = challenge_of(&http, Who::A2).await;
    let issued = harness
        .call(
            Who::Admin,
            "auth.key.issue",
            json!({ "principal": a1, "ttl": 60, "redirect": "/" }),
        )
        .await;
    let key = issued.data().expect("a key")["key"]
        .as_str()
        .expect("the key")
        .to_owned();
    let expires = (harness.clock().now() + Duration::hours(1)).to_rfc3339();
    let reset = "kpr_standing";
    rows(
        &harness,
        &format!(
            "INSERT INTO auth_mail_token (token_hash, purpose, principal_id, expires_at, created_at) \
             VALUES (encode(sha256('{reset}'::bytea), 'hex'), 'reset', '{a1}', '{expires}', '{expires}') \
             RETURNING purpose"
        ),
    )
    .await;
    switch(&harness, "keel.account.suspend", accounts.a1).await;
    switch(&harness, "keel.account.suspend", accounts.a2).await;

    refused(&login(&http, "a1", PASSWORD).await, 403, ACCOUNT_INACTIVE);
    let wrong = login(&http, "a1", "not-the-password").await;
    let unknown = login(&http, "nobody-here", "not-the-password").await;
    refused(&wrong, 401, "auth.error.credentials");
    for member in ["code", "key", "params", "fields"] {
        assert_eq!(
            wrong.json()["error"][member],
            unknown.json()["error"][member]
        );
    }
    let redeemed = guest(&http, "auth.key.redeem", json!({ "key": key })).await;
    refused(&redeemed, 403, ACCOUNT_INACTIVE);
    let confirmed = guest(
        &http,
        "auth.password.reset.confirm",
        json!({ "token": reset, "password": RENEWED }),
    )
    .await;
    refused(&confirmed, 403, ACCOUNT_INACTIVE);
    let late = verify(&harness, &http, &secret, &challenge).await;
    refused(&late, 403, ACCOUNT_INACTIVE);
    assert_eq!(
        rows(&harness, "SELECT count(*)::text FROM auth_session").await,
        ["0"]
    );

    switch(&harness, "keel.account.resume", accounts.a1).await;
    let back = guest(&http, "auth.key.redeem", json!({ "key": key })).await;
    assert_eq!(back.status, 200, "{}", back.body);
    harness.finish().await;
}

#[tokio::test]
async fn a_suspension_stops_live_sessions_and_tokens_and_a_resume_restores_tokens_but_not_sessions()
{
    let (harness, http) = boot().await;
    let account = harness.fixtures().accounts.a1;
    let session = signed_in(&http, Who::A1).await;
    let token = token_of(&harness, Who::A1).await;
    switch(&harness, "keel.account.suspend", account).await;
    assert_eq!(as_whom(&http, &session).await, None);
    assert_eq!(with_token(&http, &token).await, 401);
    assert_eq!(
        rows(&harness, "SELECT reason FROM auth_session").await,
        [REASON_SUSPENDED]
    );
    switch(&harness, "keel.account.resume", account).await;
    assert_eq!(with_token(&http, &token).await, 200);
    assert_eq!(as_whom(&http, &session).await, None);
    let again = signed_in(&http, Who::A1).await;
    assert_eq!(as_whom(&http, &again).await.as_deref(), Some("a1"));
    harness.finish().await;
}

#[tokio::test]
async fn every_request_refuses_a_principal_under_a_suspended_or_deleting_ancestor() {
    let (harness, http) = boot().await;
    let accounts = harness.fixtures().accounts.clone();
    let session = signed_in(&http, Who::A1).await;
    let token = token_of(&harness, Who::A1).await;
    mark(&harness, accounts.reseller, "suspended").await;
    assert_eq!(as_whom(&http, &session).await, None);
    assert_eq!(with_token(&http, &token).await, 401);
    refused(&login(&http, "a1", PASSWORD).await, 403, ACCOUNT_INACTIVE);
    assert_eq!(
        rows(
            &harness,
            "SELECT count(*)::text FROM auth_session WHERE revoked_at IS NULL"
        )
        .await,
        ["1"]
    );
    mark(&harness, accounts.reseller, "active").await;
    let session = signed_in(&http, Who::A1).await;
    assert_eq!(with_token(&http, &token).await, 200);
    mark(&harness, accounts.a1, "deleting").await;
    assert_eq!(as_whom(&http, &session).await, None);
    assert_eq!(with_token(&http, &token).await, 401);
    harness.finish().await;
}

#[tokio::test]
async fn su_enters_a_suspended_account_unless_the_account_of_the_one_who_enters_is_suspended() {
    let (harness, http) = boot().await;
    let accounts = harness.fixtures().accounts.clone();
    let a1 = harness.principal(Who::A1).id;
    let admin = signed_in(&http, Who::Admin).await;
    let reseller = signed_in(&http, Who::Reseller).await;
    switch(&harness, "keel.account.suspend", accounts.a1).await;
    for cookie in [&admin, &reseller] {
        let entered = call(&http, cookie, "auth.su", json!({ "principal": a1 })).await;
        assert_eq!(entered.status, 200, "{}", entered.body);
        let listed = call(&http, cookie, "keel.account.list", json!({})).await;
        assert_eq!(listed.status, 200, "{}", listed.body);
        assert_eq!(
            listed.json()["meta"]["principal"]["login"],
            json!("a1"),
            "{}",
            listed.body
        );
    }
    switch(&harness, "keel.account.suspend", accounts.reseller).await;
    assert_eq!(as_whom(&http, &reseller).await, None);
    assert_eq!(as_whom(&http, &admin).await.as_deref(), Some("a1"));
    harness.finish().await;
}

#[tokio::test]
async fn the_local_socket_still_acts_for_a_suspended_account_and_resumes_it() {
    let (harness, http) = boot().await;
    let account = harness.fixtures().accounts.a1;
    switch(&harness, "keel.account.suspend", account).await;
    let socket = harness.socket().await;
    let read = socket
        .call_as("keel.account.get", json!({ "id": account }), "a1")
        .await;
    let read = serde_json::to_value(&read).expect("an envelope");
    assert_eq!(read["data"]["state"], json!("suspended"), "{read}");
    let resumed = socket
        .call("keel.account.resume", json!({ "id": account }))
        .await;
    let resumed = serde_json::to_value(&resumed).expect("an envelope");
    assert_eq!(resumed["data"]["state"], json!("active"), "{resumed}");
    socket.stop().await.expect("the socket stops");
    assert_eq!(login(&http, "a1", PASSWORD).await.status, 200);
    harness.finish().await;
}
