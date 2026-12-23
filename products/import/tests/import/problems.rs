use keel::prelude::*;
use keel::types::TaskState;
use keel_testkit::Harness;
use keel_testkit::tokio;

use crate::plan::{has, plan, row};
use crate::support::{NAMESERVER, Tar, add, boot, boot_dns, put, rows, table};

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
    let mut state = 1_u64;
    let long: String = (0..4000)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            char::from(b'a' + u8::try_from(state >> 59).unwrap_or(0) % 26)
        })
        .collect();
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

fn has_problem(object: &Value, key: &str) -> bool {
    object["problems"]
        .as_array()
        .expect("problems")
        .iter()
        .any(|problem| problem["key"] == json!(key))
}

#[tokio::test]
async fn a_damaged_cell_that_means_something_is_read_the_safe_way_and_named() {
    let harness = boot_dns(NAMESERVER).await;
    let mut tar = Tar::default();
    tar.file(
        "panel/users.json",
        &table(
            &["id", "name", "active", "level", "parent", "owner"],
            json!([
                [1, "boss", "on", 16, null, null],
                [2, "alice", true, "x", [1], null],
                [3, "bob", "on", 16, null, {"id": 1}],
                [4, "carol", "", null, null, 1]
            ]),
        ),
    );
    tar.file(
        "panel/domain.json",
        &table(
            &DOMAINS,
            json!([
                [1, "example.org", "x", "master"],
                [2, "example.net", 1, "master"],
                [3, "example.com", null, "master"]
            ]),
        ),
    );
    tar.file(
        "dns/pdns/domains.json",
        &table(
            &["id", "name", "type", "master"],
            json!([
                [1, "example.org", "MASTER", null],
                [2, "example.net", "MASTER", null],
                [3, "example.com", "MASTER", null]
            ]),
        ),
    );
    tar.file(
        "dns/pdns/records.json",
        &table(&["domain_id", "name", "type", "content"], json!([])),
    );
    put(&harness, "old.tar", &tar.finish(&["dns", "users"])).await;
    let (state, detail) = add(
        &harness,
        json!({ "name": "old.tar", "parts": ["dns", "users"] }),
    )
    .await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let objects = rows(
        &harness,
        "SELECT source_key, parent_key, payload, problems FROM import_object ORDER BY source_key",
    )
    .await;
    let alice = object(&objects, "user:alice");
    assert_eq!(alice["payload"]["active"], json!(false));
    assert_eq!(alice["payload"]["level"], Value::Null);
    assert_eq!(alice["parent_key"], Value::Null);
    assert_eq!(
        problem(alice, "import.user.cells_active_unreadable"),
        json!({ "severity": "warning", "key": "import.user.cells_active_unreadable", "params": { "columns": "active, level, parent" } })
    );
    assert!(!has_problem(alice, "import.user.cells_unreadable"));
    let bob = object(&objects, "user:bob");
    assert_eq!(bob["parent_key"], Value::Null);
    assert_eq!(
        problem(bob, "import.user.cells_unreadable")["params"],
        json!({ "columns": "owner" })
    );
    let carol = object(&objects, "user:carol");
    assert_eq!(carol["parent_key"], json!("user:boss"));
    assert_eq!(carol["payload"]["active"], Value::Null);
    assert!(!has_problem(carol, "import.user.cells_unreadable"));
    let org = object(&objects, "zone:example.org");
    assert_eq!(org["parent_key"], Value::Null);
    assert_eq!(
        problem(org, "import.zone.owner_unreadable")["severity"],
        json!("warning")
    );
    assert!(!has_problem(
        object(&objects, "zone:example.com"),
        "import.zone.owner_unreadable"
    ));
    let planned = plan(&harness).await;
    assert!(!has(
        row(&planned, "example.org"),
        "import.plan.zone.root_owner"
    ));
    assert!(has(
        row(&planned, "example.com"),
        "import.plan.zone.root_owner"
    ));
    assert!(!has(
        row(&planned, "example.net"),
        "import.plan.zone.root_owner"
    ));
    harness.finish().await;
}

#[tokio::test]
async fn masters_that_are_no_text_are_left_out_and_counted_on_their_zone() {
    let harness = boot().await;
    let mut tar = Tar::default();
    tar.file(
        "panel/users.json",
        &table(&USERS, json!([[1, "alice", 16, null]])),
    );
    tar.file(
        "panel/domain.json",
        &table(
            &DOMAINS,
            json!([
                [1, "replica.example", 1, "slave"],
                [2, "lost.example", 1, "slave"]
            ]),
        ),
    );
    tar.file(
        "dns/bind/index.json",
        json!([
            { "zone": "replica.example", "masters": ["198.51.100.7", 5], "type": "slave" },
            { "zone": "lost.example", "masters": [null, ["198.51.100.8"]], "type": "slave" }
        ])
        .to_string()
        .as_bytes(),
    );
    put(&harness, "old.tar", &tar.finish(&["dns"])).await;
    let (state, detail) = add(&harness, json!({ "name": "old.tar" })).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let objects = rows(
        &harness,
        "SELECT source_key, parent_key, payload, problems FROM import_object ORDER BY source_key",
    )
    .await;
    let replica = object(&objects, "replica:replica.example");
    assert_eq!(replica["payload"]["masters"], json!(["198.51.100.7"]));
    assert_eq!(
        problem(replica, "import.zone.masters_unreadable"),
        json!({ "severity": "warning", "key": "import.zone.masters_unreadable", "params": { "count": "1" } })
    );
    assert!(!has_problem(replica, "import.zone.masters_truncated"));
    let lost = object(&objects, "replica:lost.example");
    assert_eq!(
        problem(lost, "import.zone.masters_missing")["severity"],
        json!("blocker")
    );
    assert!(!has_problem(lost, "import.zone.masters_unreadable"));
    harness.finish().await;
}
