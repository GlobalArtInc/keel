use keel::prelude::*;
use keel::types::TaskState;
use keel_testkit::{Who, tokio};

use crate::support::{
    SECRET, SOURCE, Source, Tar, add, add_cancelled, boot, data, drop_dir, execute, put, refusal,
    rows, table,
};

const OBJECTS: &str = "SELECT kind, source_key, parent_key, payload, digest, choice, target_name, \
    problems, action, target_id, applied_digest, state FROM import_object ORDER BY source_key";
const SNAPSHOTS: &str = "SELECT file, state, error FROM import_snapshot ORDER BY created_at, id";

fn by_key<'a>(objects: &'a [Value], key: &str) -> &'a Value {
    objects
        .iter()
        .find(|object| object["source_key"] == json!(key))
        .unwrap_or_else(|| panic!("no object {key} in {objects:?}"))
}

#[tokio::test]
async fn an_archive_becomes_a_source_a_ready_snapshot_and_one_row_per_object() {
    let harness = boot().await;
    let archive = Source::hosting().archive();
    put(&harness, "old-panel.tar", &archive).await;
    let (state, detail) = add(
        &harness,
        json!({ "name": "old-panel.tar", "parts": ["dns"], "logins": "no_password" }),
    )
    .await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let sources = rows(
        &harness,
        "SELECT source_key, flavour, label FROM import_source",
    )
    .await;
    assert_eq!(
        sources,
        [json!({ "source_key": SOURCE, "flavour": "hosting", "label": "old-panel" })]
    );
    let snapshots = rows(
        &harness,
        "SELECT file, size, parts, options, state, error, read_at FROM import_snapshot",
    )
    .await;
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0]["file"], json!("old-panel.tar"));
    assert_eq!(snapshots[0]["size"], json!(archive.len()));
    assert_eq!(snapshots[0]["parts"], json!(["dns"]));
    assert_eq!(
        snapshots[0]["options"],
        json!({ "parts": ["dns"], "logins": "no_password" })
    );
    assert_eq!(snapshots[0]["state"], json!("ready"));
    assert_eq!(snapshots[0]["error"], Value::Null);
    let objects = rows(&harness, OBJECTS).await;
    let keys: Vec<&str> = objects
        .iter()
        .map(|object| object["source_key"].as_str().expect("a key"))
        .collect();
    assert_eq!(
        keys,
        [
            "replica:replica.example",
            "user:admin",
            "user:alice",
            "user:bob",
            "zone:example.net",
            "zone:example.org"
        ]
    );
    let alice = by_key(&objects, "user:alice");
    assert_eq!(alice["kind"], json!("user"));
    assert_eq!(
        alice["payload"],
        json!({ "name": "alice", "fullName": "Alice Example", "level": 16, "active": true, "email": "alice@example.org" })
    );
    assert_eq!(
        by_key(&objects, "user:bob")["payload"]["active"],
        json!(false)
    );
    let zone = by_key(&objects, "zone:example.org");
    assert_eq!(zone["kind"], json!("zone"));
    assert_eq!(zone["parent_key"], json!("user:alice"));
    assert_eq!(zone["action"], json!("not_carried"));
    assert_eq!(zone["choice"], json!("import"));
    assert_eq!(zone["state"], json!("planned"));
    assert_eq!(zone["digest"].as_str().map(str::len), Some(64));
    let records = zone["payload"]["records"].as_array().expect("records");
    assert!(records.iter().any(|record| record["name"] == json!("www")
        && record["kind"] == json!("A")
        && record["value"] == json!("192.0.2.10")));
    assert!(
        zone["problems"]
            .as_array()
            .expect("problems")
            .iter()
            .any(|problem| {
                problem["key"] == json!("import.zone.record_type_unsupported")
                    && problem["severity"] == json!("warning")
            })
    );
    let replica = by_key(&objects, "replica:replica.example");
    assert_eq!(replica["kind"], json!("replica"));
    assert_eq!(
        replica["payload"]["masters"],
        json!(["198.51.100.7", "198.51.100.17"])
    );
    let listed = harness
        .call(
            Who::Admin,
            "import.source.list",
            json!({ "page": 1, "pageSize": 20 }),
        )
        .await;
    let row = &data(&listed)["data"][0];
    assert_eq!(row["label"], json!("old-panel"));
    assert_eq!(row["objects"], json!(6));
    assert_eq!(row["readAt"], json!("2026-12-23T10:00:00Z"));
    assert_eq!(row["lastRun"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn a_bind_zone_file_goes_through_the_master_file_parser() {
    let harness = boot().await;
    let mut tar = Tar::default();
    tar.file(
        "panel/users.json",
        &table(&["id", "name", "level"], json!([[2, "alice", 16]])),
    );
    tar.file(
        "panel/domain.json",
        &table(
            &["id", "name", "users"],
            json!([[1, "example.org", 2], [2, "replica.example", 2]]),
        ),
    );
    tar.file(
        "dns/bind/index.json",
        &json!([
            { "zone": "example.org", "file": "dns/bind/1.zone", "masters": [], "type": "master" },
            { "zone": "replica.example", "masters": ["198.51.100.7"], "type": "secondary" }
        ])
        .to_string()
        .into_bytes(),
    );
    tar.file(
        "dns/bind/1.zone",
        b"$TTL 3600\n$ORIGIN example.org.\n@ IN NS ns1.example.org.\nwww 600 IN A 192.0.2.10\n",
    );
    put(&harness, "bind.tar", &tar.finish(&["dns"])).await;
    let (state, detail) = add(&harness, json!({ "name": "bind.tar" })).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let objects = rows(&harness, OBJECTS).await;
    let zone = by_key(&objects, "zone:example.org");
    assert_eq!(
        zone["payload"]["records"],
        json!([{ "name": "www", "kind": "A", "value": "192.0.2.10", "ttl": 600, "priority": null, "weight": null, "port": null }])
    );
    assert_eq!(
        by_key(&objects, "replica:replica.example")["payload"]["masters"],
        json!(["198.51.100.7"])
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_second_archive_updates_rows_keeps_the_choices_and_marks_the_gone() {
    let harness = boot().await;
    put(&harness, "first.tar", &Source::hosting().archive()).await;
    let (state, _) = add(&harness, json!({ "name": "first.tar" })).await;
    assert_eq!(state, TaskState::Done);
    execute(
        &harness,
        "UPDATE import_object SET choice = 'rename', target_name = 'example-new.org', \
         target_id = 'target', applied_digest = 'applied', state = 'applied', action = 'update' \
         WHERE source_key = 'zone:example.org'",
    )
    .await;
    let before = rows(&harness, OBJECTS).await;
    let mut source = Source::hosting();
    source.users.retain(|user| user[1] != json!("bob"));
    source
        .domains
        .retain(|domain| domain[1] != json!("example.net"));
    for record in &mut source.records {
        if record[1] == json!("www.example.org") {
            record[3] = json!("192.0.2.11");
        }
    }
    for domain in &mut source.domains {
        if domain[1] == json!("replica.example") {
            domain[3] = json!(1);
        }
    }
    put(&harness, "second.tar", &source.archive()).await;
    let (state, detail) = add(&harness, json!({ "name": "second.tar" })).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["gone"], json!(2));
    let after = rows(&harness, OBJECTS).await;
    assert_eq!(after.len(), before.len());
    let zone = by_key(&after, "zone:example.org");
    assert_ne!(
        zone["digest"],
        by_key(&before, "zone:example.org")["digest"]
    );
    assert_eq!(zone["choice"], json!("rename"));
    assert_eq!(zone["target_name"], json!("example-new.org"));
    assert_eq!(zone["target_id"], json!("target"));
    assert_eq!(zone["applied_digest"], json!("applied"));
    assert_eq!(zone["state"], json!("applied"));
    assert_eq!(zone["action"], json!("not_carried"));
    assert_eq!(by_key(&after, "zone:example.net")["action"], json!("gone"));
    assert_eq!(by_key(&after, "user:bob")["action"], json!("gone"));
    assert_eq!(
        by_key(&after, "replica:replica.example")["parent_key"],
        json!("user:admin")
    );
    assert_eq!(
        by_key(&after, "user:alice")["digest"],
        by_key(&before, "user:alice")["digest"]
    );
    let sources = rows(&harness, "SELECT id FROM import_source").await;
    assert_eq!(sources.len(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_cancelled_add_leaves_the_previous_state_in_force() {
    let harness = boot().await;
    put(&harness, "first.tar", &Source::hosting().archive()).await;
    let (state, _) = add(&harness, json!({ "name": "first.tar" })).await;
    assert_eq!(state, TaskState::Done);
    let before = rows(&harness, OBJECTS).await;
    let mut source = Source::hosting();
    source
        .domains
        .retain(|domain| domain[1] != json!("example.net"));
    put(&harness, "second.tar", &source.archive()).await;
    let state = add_cancelled(&harness, json!({ "name": "second.tar" })).await;
    assert_eq!(state, TaskState::Cancelled);
    assert_eq!(rows(&harness, OBJECTS).await, before);
    assert_eq!(
        rows(&harness, SNAPSHOTS).await,
        [
            json!({ "file": "first.tar", "state": "ready", "error": null }),
            json!({ "file": "second.tar", "state": "failed", "error": "import.error.cancelled" })
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn no_secret_of_the_archive_reaches_a_table_or_the_task() {
    let harness = boot().await;
    let archive = Source::hosting().archive();
    assert!(String::from_utf8_lossy(&archive).contains(SECRET));
    put(&harness, "old.tar", &archive).await;
    let (state, detail) = add(&harness, json!({ "name": "old.tar" })).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert!(!detail.to_string().contains(SECRET), "{detail}");
    let stored = rows(
        &harness,
        "SELECT to_jsonb(s) AS r FROM import_source s UNION ALL SELECT to_jsonb(n) FROM import_snapshot n \
         UNION ALL SELECT to_jsonb(o) FROM import_object o UNION ALL SELECT to_jsonb(j) FROM task_job j",
    )
    .await;
    assert!(stored.len() > 3);
    for row in &stored {
        assert!(!row.to_string().contains(SECRET), "{row}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_refused_archive_names_its_member_but_no_value_and_leaves_nothing_behind() {
    let harness = boot().await;
    let mut tar = Tar::default();
    tar.file(
        "dns/bind/index.json",
        &json!([{ "zone": "SECRET-zone.example", "file": "dns/bind/9.zone", "type": "master" }])
            .to_string()
            .into_bytes(),
    );
    put(&harness, "broken.tar", &tar.finish(&["dns"])).await;
    let reply = harness
        .call(
            Who::Admin,
            "import.source.check",
            json!({ "name": "broken.tar" }),
        )
        .await;
    let (key, params, whole) = refusal(&reply);
    assert_eq!(key, "import.error.archive_json");
    assert_eq!(params["member"], json!("dns/bind/index.json"));
    assert_eq!(params["code"], json!("json"));
    assert!(!whole.contains(SECRET), "{whole}");
    let (state, detail) = add(&harness, json!({ "name": "broken.tar" })).await;
    assert_eq!(state, TaskState::Failed);
    assert!(!detail.to_string().contains(SECRET), "{detail}");
    let stored = rows(
        &harness,
        "SELECT id FROM import_source UNION ALL SELECT id FROM import_snapshot",
    )
    .await;
    assert!(stored.is_empty(), "{stored:?}");
    let names: Vec<String> = std::fs::read_dir(drop_dir(&harness))
        .expect("the directory")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, ["broken.tar"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_check_writes_nothing_and_refuses_a_part_the_archive_does_not_hold() {
    let harness = boot().await;
    put(&harness, "old.tar", &Source::hosting().archive()).await;
    let reply = harness
        .call(
            Who::Admin,
            "import.source.check",
            json!({ "name": "old.tar" }),
        )
        .await;
    let checked = data(&reply);
    assert_eq!(checked["source"], json!(SOURCE));
    assert_eq!(checked["parts"], json!(["dns"]));
    assert_eq!(checked["counts"]["zones"], json!(2));
    assert_eq!(checked["counts"]["replicas"], json!(1));
    let reply = harness
        .call(
            Who::Admin,
            "import.source.check",
            json!({ "name": "old.tar", "parts": ["dns", "users"] }),
        )
        .await;
    let (key, params, _) = refusal(&reply);
    assert_eq!(key, "import.error.part");
    assert_eq!(params["part"], json!("users"));
    let stored = rows(
        &harness,
        "SELECT id FROM import_source UNION ALL SELECT id FROM import_snapshot \
         UNION ALL SELECT id FROM import_object",
    )
    .await;
    assert!(stored.is_empty(), "{stored:?}");
    harness.finish().await;
}

#[tokio::test]
async fn a_table_the_archive_does_not_hold_overwrites_nothing_and_marks_nothing_gone() {
    let harness = boot().await;
    put(&harness, "first.tar", &Source::hosting().archive()).await;
    assert_eq!(
        add(&harness, json!({ "name": "first.tar" })).await.0,
        TaskState::Done
    );
    let before = rows(&harness, OBJECTS).await;
    let mut source = Source::hosting();
    source.without = vec!["panel/users.json", "dns/pdns/records.json"];
    put(&harness, "second.tar", &source.archive()).await;
    let (state, detail) = add(&harness, json!({ "name": "second.tar" })).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["gone"], json!(0));
    let after = rows(&harness, OBJECTS).await;
    assert_eq!(by_key(&after, "user:bob")["action"], json!("not_carried"));
    let zone = by_key(&after, "zone:example.org");
    let earlier = by_key(&before, "zone:example.org");
    assert_eq!(zone["parent_key"], json!("user:alice"));
    assert_eq!(zone["payload"], earlier["payload"]);
    assert_eq!(zone["digest"], earlier["digest"]);
    assert!(
        zone["problems"]
            .as_array()
            .expect("problems")
            .iter()
            .any(
                |problem| problem["key"] == json!("import.zone.records_unread")
                    && problem["severity"] == json!("blocker")
            )
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_snapshot_left_checking_is_closed_by_the_next_add() {
    let harness = boot().await;
    put(&harness, "first.tar", &Source::hosting().archive()).await;
    assert_eq!(
        add(&harness, json!({ "name": "first.tar" })).await.0,
        TaskState::Done
    );
    execute(
        &harness,
        "INSERT INTO import_snapshot (id, source_id, file, sha256, size, parts, options, state, created_at) \
         SELECT '01J0000000000000000000000Z', source_id, 'stuck.tar', sha256, size, parts, options, \
         'checking', now() FROM import_snapshot",
    )
    .await;
    assert_eq!(
        add(&harness, json!({ "name": "first.tar" })).await.0,
        TaskState::Done
    );
    let stuck = rows(
        &harness,
        "SELECT state, error FROM import_snapshot WHERE file = 'stuck.tar'",
    )
    .await;
    assert_eq!(
        stuck,
        [json!({ "state": "failed", "error": "import.error.interrupted" })]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_failed_first_add_leaves_no_source_behind() {
    let harness = boot().await;
    put(&harness, "first.tar", &Source::hosting().archive()).await;
    let state = add_cancelled(&harness, json!({ "name": "first.tar" })).await;
    assert_eq!(state, TaskState::Cancelled);
    let left = rows(
        &harness,
        "SELECT id FROM import_source UNION ALL SELECT id FROM import_snapshot \
         UNION ALL SELECT id FROM import_object",
    )
    .await;
    assert!(left.is_empty(), "{left:?}");
    harness.finish().await;
}

fn problem<'a>(object: &'a Value, key: &str) -> Option<&'a Value> {
    object["problems"]
        .as_array()
        .expect("problems")
        .iter()
        .find(|found| found["key"] == json!(key))
}

#[tokio::test]
async fn damaged_rows_are_left_out_counted_and_shown_without_refusing_the_archive() {
    let harness = boot().await;
    let mut source = Source::hosting();
    source
        .users
        .push(json!([4, null, "on", 16, "Nobody", "SECRET-passwd-x"]));
    source.records.extend([
        json!([1, "a.example.org", null, null, null, null, 0]),
        json!([1, "b.example.org", "TXT", { "x": 1 }, 3600, null, 0]),
        json!([null, "c.example.org", "A", "192.0.2.1", 3600, null, 0]),
        json!([[2], "d.example.org", "A", "192.0.2.1", 3600, null, 0]),
    ]);
    put(&harness, "old.tar", &source.archive()).await;
    let (state, detail) = add(&harness, json!({ "name": "old.tar" })).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let tail = detail["logTail"].as_array().expect("the log tail");
    for line in [
        "users: 1 row(s) without a readable value in name were left out",
        "records: 2 row(s) without a readable value in domain_id were left out",
        "records: 1 row(s) without a readable value in content were left out",
    ] {
        assert!(
            tail.iter()
                .any(|logged| logged.as_str().is_some_and(|text| text.ends_with(line))),
            "{line} in {tail:?}"
        );
    }
    let id = rows(&harness, "SELECT id FROM import_source").await[0]["id"].clone();
    let got = harness
        .call(Who::Admin, "import.source.get", json!({ "id": id }))
        .await;
    assert_eq!(
        data(&got)["current"]["counts"]["dropped"],
        json!([
            {
                "table": "records", "column": "domain_id", "count": 2, "key": "import.dropped.rows",
                "params": { "table": "records", "column": "domain_id", "count": "2" }
            },
            {
                "table": "records", "column": "content", "count": 1, "key": "import.dropped.rows",
                "params": { "table": "records", "column": "content", "count": "1" }
            },
            {
                "table": "users", "column": "name", "count": 1, "key": "import.dropped.rows",
                "params": { "table": "users", "column": "name", "count": "1" }
            }
        ])
    );
    let lines = data(&got)["dropped"].as_array().expect("dropped lines");
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["table"], json!("records"));
    assert_eq!(lines[0]["column"], json!("domain_id"));
    assert_eq!(lines[0]["count"], json!(2));
    assert!(
        lines[0]["text"]
            .as_str()
            .is_some_and(|text| text.starts_with("records: 2 rows without a readable domain_id")),
        "{lines:?}"
    );
    let objects = rows(&harness, OBJECTS).await;
    let damaged = problem(
        by_key(&objects, "zone:example.org"),
        "import.zone.records_unreadable",
    )
    .expect("the warning");
    assert_eq!(damaged["severity"], json!("warning"));
    assert_eq!(damaged["params"]["count"], json!("1"));
    assert!(
        problem(
            by_key(&objects, "zone:example.net"),
            "import.zone.records_unreadable"
        )
        .is_none()
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_with_more_than_sixteen_masters_keeps_the_first_sixteen_with_a_warning() {
    let harness = boot().await;
    let masters: Vec<String> = (1..=20).map(|n| format!("198.51.100.{n}")).collect();
    let mut tar = Tar::default();
    tar.file(
        "panel/domain.json",
        &table(&["id", "name"], json!([[1, "replica.example"]])),
    );
    tar.file(
        "dns/bind/index.json",
        &json!([{ "zone": "replica.example", "masters": masters, "type": "slave" }])
            .to_string()
            .into_bytes(),
    );
    put(&harness, "bind.tar", &tar.finish(&["dns"])).await;
    let (state, detail) = add(&harness, json!({ "name": "bind.tar" })).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let objects = rows(&harness, OBJECTS).await;
    let replica = by_key(&objects, "replica:replica.example");
    assert_eq!(replica["payload"]["masters"], json!(masters[..16]));
    let warning = problem(replica, "import.zone.masters_truncated").expect("the warning");
    assert_eq!(warning["severity"], json!("warning"));
    assert_eq!(warning["params"], json!({ "listed": "20", "kept": "16" }));
    harness.finish().await;
}
