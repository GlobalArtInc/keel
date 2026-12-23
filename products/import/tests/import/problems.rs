use keel::prelude::*;
use keel::types::TaskState;
use keel_testkit::Harness;
use keel_testkit::tokio;

use crate::support::{Tar, add, boot, put, rows, table};

const USERS: [&str; 4] = ["id", "name", "level", "parent"];
const DOMAINS: [&str; 4] = ["id", "name", "users", "dtype"];

async fn stored(users: Value, domains: Value, pdns: Value) -> (Harness, Vec<Value>) {
    let harness = boot().await;
    let mut tar = Tar::default();
    tar.file("panel/users.json", &table(&USERS, users));
    tar.file("panel/domain.json", &table(&DOMAINS, domains));
    tar.file(
        "dns/pdns/domains.json",
        &table(&["id", "name", "type", "master"], pdns),
    );
    tar.file(
        "dns/pdns/records.json",
        &table(&["domain_id", "name", "type", "content"], json!([])),
    );
    put(&harness, "old.tar", &tar.finish(&["dns"])).await;
    let (state, detail) = add(&harness, json!({ "name": "old.tar" })).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let objects = rows(
        &harness,
        "SELECT source_key, parent_key, payload, problems FROM import_object ORDER BY source_key",
    )
    .await;
    (harness, objects)
}

fn object<'a>(objects: &'a [Value], key: &str) -> &'a Value {
    objects
        .iter()
        .find(|object| object["source_key"] == json!(key))
        .unwrap_or_else(|| panic!("no object {key} in {objects:?}"))
}

fn problem(object: &Value, key: &str) -> Value {
    object["problems"]
        .as_array()
        .expect("problems")
        .iter()
        .find(|problem| problem["key"] == json!(key))
        .cloned()
        .unwrap_or_else(|| panic!("no problem {key} in {object}"))
}

#[tokio::test]
async fn the_first_of_two_entries_with_one_key_wins_and_says_how_many_more_there_were() {
    let (harness, objects) = stored(
        json!([
            [1, "alice", 16, null],
            [2, "alice", 30, null],
            [3, "alice", 30, null]
        ]),
        json!([
            [1, "example.org", 1, "master"],
            [2, "EXAMPLE.org", 1, "master"]
        ]),
        json!([[1, "example.org", "MASTER", null]]),
    )
    .await;
    assert_eq!(objects.len(), 2, "{objects:?}");
    let alice = object(&objects, "user:alice");
    assert_eq!(alice["payload"]["level"], json!(16));
    assert_eq!(
        problem(alice, "import.user.duplicate"),
        json!({ "severity": "warning", "key": "import.user.duplicate", "params": { "count": "2" } })
    );
    let zone = object(&objects, "zone:example.org");
    assert_eq!(
        problem(zone, "import.zone.duplicate")["params"],
        json!({ "count": "1" })
    );
    harness.finish().await;
}

#[tokio::test]
async fn owners_that_form_a_cycle_are_dropped_with_a_warning() {
    let (harness, objects) = stored(
        json!([
            [1, "root", 30, null],
            [2, "a", 16, 3],
            [3, "b", 16, 2],
            [4, "c", 16, 2]
        ]),
        json!([]),
        json!([]),
    )
    .await;
    for key in ["user:a", "user:b"] {
        let user = object(&objects, key);
        assert_eq!(user["parent_key"], Value::Null, "{key}");
        assert_eq!(
            problem(user, "import.user.parent_cycle")["severity"],
            json!("warning")
        );
    }
    assert_eq!(object(&objects, "user:c")["parent_key"], json!("user:a"));
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_listed_as_primary_and_as_secondary_blocks_the_secondary() {
    let (harness, objects) = stored(
        json!([[1, "alice", 16, null]]),
        json!([
            [1, "example.org", 1, "primary"],
            [2, "example.org", 1, "secondary"]
        ]),
        json!([[1, "example.org", "MASTER", "198.51.100.7"]]),
    )
    .await;
    let replica = object(&objects, "replica:example.org");
    assert_eq!(
        problem(replica, "import.zone.both_roles"),
        json!({ "severity": "blocker", "key": "import.zone.both_roles", "params": {} })
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_secondary_without_primaries_is_blocked() {
    let (harness, objects) = stored(
        json!([[1, "alice", 16, null]]),
        json!([[1, "replica.example", 1, "slave"]]),
        json!([[1, "replica.example", "SLAVE", ""]]),
    )
    .await;
    let replica = object(&objects, "replica:replica.example");
    assert_eq!(
        problem(replica, "import.zone.masters_missing")["severity"],
        json!("blocker")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_key_over_the_limit_is_shortened_and_blocked_instead_of_failing_the_add() {
    let long = "u".repeat(600);
    let (harness, objects) = stored(
        json!([[1, long, 16, null]]),
        json!([[1, "example.org", 1, "master"]]),
        json!([[1, "example.org", "MASTER", null]]),
    )
    .await;
    let user = objects
        .iter()
        .find(|object| {
            object["source_key"]
                .as_str()
                .is_some_and(|key| key.starts_with("user:"))
        })
        .expect("the user");
    let key = user["source_key"].as_str().expect("a key");
    assert!(key.len() <= 512 && key.contains('~'), "{}", key.len());
    assert_eq!(
        problem(user, "import.user.name_too_long")["severity"],
        json!("blocker")
    );
    assert_eq!(
        object(&objects, "zone:example.org")["parent_key"],
        json!(key)
    );
    harness.finish().await;
}
