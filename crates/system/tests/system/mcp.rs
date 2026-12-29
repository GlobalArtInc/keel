use keel_sdk::chrono::Duration;
use keel_sdk::prelude::*;
use keel_sdk::system::ASSISTANT_ENABLED;
use keel_system::auth::{ASSISTANT_CREATE, ASSISTANT_DEFAULT_DAYS, MODULE};
use keel_testkit::{Harness, Reply, TestHttp, Who, tokio};

const HOME: &str = "10.1.2.3";
const VERSION: &str = "2025-11-25";

fn data(reply: Reply) -> Value {
    reply
        .data()
        .cloned()
        .unwrap_or_else(|| panic!("{:?}", reply.error()))
}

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

async fn issue(harness: &Harness, params: Value) -> (String, String) {
    let issued = data(harness.call(Who::Admin, ASSISTANT_CREATE, params).await);
    let text = |member: &str| issued[member].as_str().expect("a text").to_owned();
    (text("id"), text("token"))
}

async fn send(http: &TestHttp, token: &str, from: &str, method: &str, params: Value) -> Answered {
    let bearer = format!("Bearer {token}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
        ("mcp-protocol-version", VERSION),
        ("x-forwarded-for", from),
    ];
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let answer = http
        .request("POST", "/mcp", &headers, Some(&body.to_string()))
        .await;
    Answered {
        status: answer.status,
        body: answer.json(),
    }
}

struct Answered {
    status: u16,
    body: Value,
}

async fn status(http: &TestHttp, token: &str, from: &str) -> u16 {
    send(http, token, from, "tools/list", json!({}))
        .await
        .status
}

#[tokio::test]
async fn a_token_enters_until_it_is_revoked_expires_or_comes_from_another_address() {
    let harness = boot().await;
    let http = harness.http_behind(&["127.0.0.0/8"]).await;
    let (id, token) = issue(
        &harness,
        json!({ "name": "desk", "ipAllow": ["10.0.0.0/8"] }),
    )
    .await;
    assert_eq!(status(&http, &token, HOME).await, 200);
    assert_eq!(status(&http, &token, "192.0.2.1").await, 401);

    switch(&harness, false).await;
    assert_eq!(status(&http, &token, HOME).await, 404);
    switch(&harness, true).await;
    assert_eq!(status(&http, &token, HOME).await, 200);

    let revoked = json!({ "id": id });
    data(harness.call(Who::Admin, "auth.token.revoke", revoked).await);
    assert_eq!(status(&http, &token, HOME).await, 401);

    let (_, token) = issue(&harness, json!({ "name": "desk" })).await;
    assert_eq!(status(&http, &token, HOME).await, 200);
    harness
        .clock()
        .advance(Duration::days(ASSISTANT_DEFAULT_DAYS));
    assert_eq!(status(&http, &token, HOME).await, 401);
    harness.finish().await;
}

#[tokio::test]
async fn the_functions_about_access_and_settings_look_like_ones_that_do_not_exist() {
    let harness = boot().await;
    let http = harness.http_behind(&["127.0.0.0/8"]).await;
    let (_, token) = issue(&harness, json!({ "name": "desk" })).await;
    let mut answers = Vec::new();
    for function in ["desk.nothing.get", "auth.token.list", "settings.get"] {
        let params = json!({ "name": "keel_read", "arguments": { "function": function } });
        let answered = send(&http, &token, HOME, "tools/call", params).await;
        assert_eq!(answered.status, 200, "{}", answered.body);
        answers.push(answered.body);
    }
    assert_eq!(
        answers[0]["result"]["structuredContent"]["key"],
        json!("keel.error.assistant.unavailable")
    );
    assert!(answers.iter().all(|answer| *answer == answers[0]));
    harness.finish().await;
}
