use std::time::Duration;

use keel_sdk::chrono::TimeDelta;
use keel_sdk::prelude::*;
use keel_sdk::system::ASSISTANT_ENABLED;
use keel_system::auth::{ASSISTANT_CREATE, MODULE};
use keel_system::backup::CREATE;
use keel_system::tasks::api::Drain;
use keel_testkit::tokio::process::Command;
use keel_testkit::tokio::time::timeout;
use keel_testkit::{Harness, Reply, Who, tokio};

const PYTHON: &str = "KEEL_MCP_PYTHON";
const CLIENT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/system/mcp/client.py");
const PATIENCE: Duration = Duration::from_secs(180);
const PASSED: [&str; 2] = ["passed auto 2026-07-28", "passed legacy 2025-11-25"];

fn data(reply: Reply) -> Value {
    reply
        .data()
        .cloned()
        .unwrap_or_else(|| panic!("{:?}", reply.error()))
}

async fn drained(harness: &Harness) {
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides it");
    timeout(PATIENCE, drain.drain())
        .await
        .expect("the tasks end in time")
        .expect("the queue is read");
}

#[tokio::test]
#[ignore = "needs a Python with the client of tests/system/mcp/requirements.txt"]
async fn the_official_client_reads_and_backs_up_in_both_eras_and_is_turned_away_otherwise() {
    let python = std::env::var_os(PYTHON)
        .unwrap_or_else(|| panic!("{PYTHON} does not name the interpreter of the client"));
    let harness = Harness::new()
        .module(&MODULE)
        .module(&keel_system::settings::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::backup::MODULE)
        .boot()
        .await;
    let on = json!({ "key": ASSISTANT_ENABLED, "value": true });
    data(harness.call(Who::Admin, "settings.set", on).await);
    data(harness.call(Who::Admin, CREATE, json!({})).await);
    drained(&harness).await;
    harness.clock().advance(TimeDelta::hours(2));
    let params = json!({ "name": "desk" });
    let issued = data(harness.call(Who::Admin, ASSISTANT_CREATE, params).await);
    let token = issued["token"].as_str().expect("a token");
    let params = json!({ "name": "hand", "change": true });
    let issued = data(harness.call(Who::Admin, ASSISTANT_CREATE, params).await);
    let change_token = issued["token"].as_str().expect("a token");
    let http = harness.http().await;
    let account = |who: Who| harness.principal(who).account_id.to_string();

    let mut client = Command::new(python);
    client
        .args(["-I", CLIENT])
        .env("KEEL_MCP_URL", http.url("/mcp"))
        .env("KEEL_MCP_TOKEN", token)
        .env("KEEL_MCP_CHANGE_TOKEN", change_token)
        .env("KEEL_MCP_ACCOUNT", account(Who::A1))
        .env("KEEL_MCP_PARENT", account(Who::Reseller))
        .kill_on_drop(true);
    let output = timeout(PATIENCE, client.output())
        .await
        .expect("the client finishes in time")
        .expect("the client starts");

    let said = String::from_utf8_lossy(&output.stdout);
    let complaints = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}\n{complaints}");
    for passed in PASSED {
        assert!(
            said.lines().any(|line| line == passed),
            "`{passed}` is missing:\n{said}\n{complaints}"
        );
    }
    drained(&harness).await;
    assert_eq!(
        harness
            .database()
            .rows("SELECT state FROM task_job WHERE function = 'backup.create'")
            .await,
        ["done", "done"]
    );
    harness.finish().await;
}
