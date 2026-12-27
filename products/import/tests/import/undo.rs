use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DatabaseTransaction, TransactionTrait};
use keel::types::{Scope, TaskState};
use keel_testkit::{Harness, Who, tokio};

use crate::plan::{full, plan, planned, row};
use crate::run::{
    APPLYING, ORIGIN, added, count, ended, held, ran, source_of, started, task_of, users_archive,
    waiting,
};
use crate::support::{Source, add, boot_run, data, execute, put, refusal, rows, run_builder, wait};

const WAIT: Duration = Duration::from_secs(30);
const ZONE_HELD: &str = "minimum FROM dns_zone WHERE id = $1 FOR UPDATE";
const PRIMARY_HELD: &str = "FROM dns_primary WHERE id = $1 FOR UPDATE";
const LIMITS_REMOVED: &str = "DELETE FROM keel_limit";
const ACCOUNT_HELD: &str = "\"keel_account\".\"id\" = $1";

async fn picture(harness: &Harness) -> Vec<Value> {
    rows(
        harness,
        "SELECT 'account' AS kind, id AS name FROM keel_account \
         UNION ALL SELECT 'principal', id FROM keel_principal \
         UNION ALL SELECT 'zone', name FROM dns_zone \
         UNION ALL SELECT 'record', id FROM dns_record \
         UNION ALL SELECT 'replica', name FROM dns_replica \
         UNION ALL SELECT 'primary', id FROM dns_primary ORDER BY 1, 2",
    )
    .await
}

async fn undo_started(harness: &Harness) -> Id {
    let source = source_of(harness).await;
    let reply = harness
        .call(Who::Admin, "import.run.undo", json!({ "source": source }))
        .await;
    task_of(data(&reply))
}

async fn undone(harness: &Harness) -> (TaskState, Value) {
    let task = undo_started(harness).await;
    ended(harness, task).await
}

async fn imported(harness: &Harness, source: &Source) {
    planned(harness, source, json!(["dns", "users"])).await;
    let (state, detail) = ran(harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
}

async fn by_hand(harness: &Harness, func: &str, params: Value) -> Value {
    data(&harness.call(Who::Admin, func, params).await).clone()
}

async fn id_of(harness: &Harness, sql: &str) -> String {
    rows(harness, sql).await[0]["id"]
        .as_str()
        .expect("an id")
        .to_owned()
}

async fn account_of(harness: &Harness, name: &str) -> String {
    id_of(
        harness,
        &format!(
            "SELECT id FROM keel_account WHERE origin = '{ORIGIN}' AND external_id = '{name}'"
        ),
    )
    .await
}

async fn accounts(harness: &Harness) -> Vec<Value> {
    rows(
        harness,
        &format!(
            "SELECT external_id FROM keel_account WHERE origin = '{ORIGIN}' ORDER BY external_id"
        ),
    )
    .await
    .into_iter()
    .map(|found| found["external_id"].clone())
    .collect()
}

async fn reasons(harness: &Harness, name: &str) -> Vec<Value> {
    rows(
        harness,
        &format!(
            "SELECT p->>'key' AS key, p->'params'->>'reason' AS reason FROM import_object o, \
             jsonb_array_elements(o.run_problems) p WHERE o.name = '{name}' \
             AND p->>'key' LIKE 'import.undo.%'"
        ),
    )
    .await
}

async fn texts(harness: &Harness, name: &str) -> Vec<String> {
    let id = id_of(
        harness,
        &format!("SELECT id FROM import_object WHERE name = '{name}'"),
    )
    .await;
    by_hand(harness, "import.object.get", json!({ "id": id })).await["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .filter_map(|change| change["text"].as_str().map(str::to_owned))
        .collect()
}

fn log_of(harness: &Harness, task: Id) -> String {
    std::fs::read_to_string(keel_system::tasks::log_path(harness.data_dir(), task))
        .expect("the log is kept")
}

fn secondary(source: &mut Source, id: i64, name: &str, masters: &str) {
    source.domains.push(json!([id, name, name, 2, "slave"]));
    source
        .pdns_domains
        .push(json!([id, name, "SLAVE", masters]));
}

async fn zone_locked(harness: &Harness, name: &str) -> DatabaseTransaction {
    let hand = harness.db().begin().await.expect("a transaction");
    hand.execute_unprepared(&format!(
        "SELECT 1 FROM dns_zone WHERE name = '{name}' FOR UPDATE"
    ))
    .await
    .expect("the zone is held");
    hand
}

#[tokio::test]
async fn an_undo_leaves_the_installation_as_it_was_and_the_source_can_be_imported_again() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let before = picture(&harness).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let replica = id_of(&harness, "SELECT id FROM dns_replica").await;
    by_hand(&harness, "dns.replica.delete", json!({ "ids": [replica] })).await;

    let task = undo_started(&harness).await;
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    for (counted, value) in [("planned", 5), ("applied", 5), ("failed", 0), ("left", 0)] {
        assert_eq!(
            detail["result"][counted],
            json!(value),
            "{counted}: {detail}"
        );
    }
    assert_eq!(picture(&harness).await, before);
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM import_secret").await,
        0
    );
    assert_eq!(
        rows(
            &harness,
            "SELECT DISTINCT state, target_id, applied, created_by_run FROM import_object \
             WHERE kind <> 'user' OR name <> 'admin'"
        )
        .await,
        [json!({ "state": "undone", "target_id": null, "applied": null, "created_by_run": null })]
    );
    let found = plan(&harness).await;
    for name in [
        "alice",
        "bob",
        "example.org",
        "example.net",
        "replica.example",
    ] {
        assert_eq!(row(&found, name)["action"], json!("create"), "{name}");
    }
    let log = log_of(&harness, task);
    assert!(log.contains("deleted zone example.org"), "{log}");
    assert!(log.contains("deleted user alice"), "{log}");
    let source = source_of(&harness).await;
    let listed = by_hand(
        &harness,
        "import.run.list",
        json!({ "scope": { "source_id": source } }),
    )
    .await;
    let kinds: Vec<&Value> = listed["data"]
        .as_array()
        .expect("runs")
        .iter()
        .map(|run| &run["kind"])
        .collect();
    assert_eq!(kinds, [&json!("undo"), &json!("import")]);

    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["applied"], json!(5), "{detail}");
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM import_secret").await,
        2
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_changed_here_stays_with_its_owner_and_the_reason() {
    let harness = boot_run().await;
    added(
        &harness,
        &users_archive(
            json!([
                [2, "u1", "on", 16, "One", "x", null],
                [3, "u2", "on", 16, "Two", "x", null],
                [4, "u3", "on", 16, "Three", "x", null],
                [5, "u4", "on", 16, "Four", "x", null]
            ]),
            json!([]),
            json!([
                [1, "one.example", "one.example", 2, "master"],
                [2, "two.example", "two.example", 3, "master"],
                [3, "three.example", "three.example", 4, "master"],
                [4, "four.example", "four.example", 5, "master"]
            ]),
            json!([
                [1, "one.example", "A", "192.0.2.1", 300, null, 0],
                [2, "two.example", "A", "192.0.2.2", 300, null, 0],
                [3, "three.example", "A", "192.0.2.3", 300, null, 0],
                [4, "four.example", "A", "192.0.2.4", 300, null, 0]
            ]),
        ),
        json!({ "name": "users.tar", "parts": ["dns", "users"] }),
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let one = id_of(
        &harness,
        "SELECT id FROM dns_zone WHERE name = 'one.example'",
    )
    .await;
    by_hand(
        &harness,
        "dns.record.create",
        json!({ "zone": one, "type": "A", "name": "hand", "value": "192.0.2.99", "ttl": 300 }),
    )
    .await;
    let two = id_of(
        &harness,
        "SELECT id FROM dns_zone WHERE name = 'two.example'",
    )
    .await;
    by_hand(
        &harness,
        "dns.zone.edit",
        json!({ "id": two, "refresh": 7200, "retry": 3600, "expire": 604800, "minimum": 3600 }),
    )
    .await;
    let root = Id::ROOT_ACCOUNT;
    execute(
        &harness,
        &format!(
            "UPDATE dns_zone SET account_id = '{root}' WHERE name = 'three.example'; \
             UPDATE dns_record SET account_id = '{root}' WHERE zone_id IN \
             (SELECT id FROM dns_zone WHERE name = 'three.example')"
        ),
    )
    .await;

    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    for (counted, value) in [("planned", 8), ("applied", 3), ("failed", 0), ("left", 5)] {
        assert_eq!(
            detail["result"][counted],
            json!(value),
            "{counted}: {detail}"
        );
    }
    assert_eq!(
        rows(
            &harness,
            "SELECT z.name, coalesce(a.external_id, 'root') AS owner FROM dns_zone z \
             JOIN keel_account a ON a.id = z.account_id ORDER BY z.name"
        )
        .await,
        [
            json!({ "name": "one.example", "owner": "u1" }),
            json!({ "name": "three.example", "owner": "root" }),
            json!({ "name": "two.example", "owner": "u2" }),
        ]
    );
    assert_eq!(accounts(&harness).await, [json!("u1"), json!("u2")]);
    for zone in ["one.example", "two.example", "three.example"] {
        assert_eq!(
            reasons(&harness, zone).await,
            [json!({ "key": "import.undo.zone_changed", "reason": null })],
            "{zone}"
        );
    }
    assert_eq!(
        reasons(&harness, "u1").await,
        [json!({ "key": "import.undo.account_in_use", "reason": "import.undo.what.zone" })]
    );
    assert!(
        texts(&harness, "one.example").await.contains(
            &"The zone was changed after the import, so it stays. If it is not needed, delete it in Zones"
                .to_owned()
        )
    );
    assert!(texts(&harness, "u2").await.contains(
        &"The account holds something the import did not create (a zone), so it stays".to_owned()
    ));
    harness.finish().await;
}

#[tokio::test]
async fn an_account_with_something_made_here_stays_and_three_levels_deep_go() {
    let harness = boot_run().await;
    added(
        &harness,
        &users_archive(
            json!([
                [2, "top", "on", 16, "T", "x", null],
                [3, "mid", "on", 20, "M", "x", 2],
                [4, "low", "on", 16, "L", "x", 3],
                [5, "zoned", "on", 16, "Z", "x", null],
                [6, "parent", "on", 20, "P", "x", null],
                [7, "twice", "on", 16, "W", "x", null]
            ]),
            json!([]),
            json!([
                [1, "top.example", "top.example", 2, "master"],
                [2, "mid.example", "mid.example", 3, "master"],
                [3, "low.example", "low.example", 4, "master"]
            ]),
            json!([
                [1, "top.example", "A", "192.0.2.1", 300, null, 0],
                [2, "mid.example", "A", "192.0.2.2", 300, null, 0],
                [3, "low.example", "A", "192.0.2.3", 300, null, 0]
            ]),
        ),
        json!({ "name": "users.tar", "parts": ["dns", "users"] }),
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let zoned = account_of(&harness, "zoned").await;
    by_hand(
        &harness,
        "dns.zone.create",
        json!({ "name": "hand.example", "account": zoned }),
    )
    .await;
    let parent = account_of(&harness, "parent").await;
    by_hand(
        &harness,
        "keel.account.create",
        json!({ "kind": "user", "parent": parent }),
    )
    .await;
    let twice = account_of(&harness, "twice").await;
    by_hand(
        &harness,
        "keel.principal.create",
        json!({ "login": "twice-second", "level": "user", "account": twice }),
    )
    .await;

    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["failed"], json!(0), "{detail}");
    assert_eq!(
        accounts(&harness).await,
        [json!("parent"), json!("twice"), json!("zoned")]
    );
    for (name, what) in [
        ("zoned", "import.undo.what.zone"),
        ("parent", "import.undo.what.account"),
        ("twice", "import.undo.what.login"),
    ] {
        assert_eq!(
            reasons(&harness, name).await,
            [json!({ "key": "import.undo.account_in_use", "reason": what })],
            "{name}"
        );
        assert_eq!(
            count(
                &harness,
                &format!(
                    "SELECT count(*) AS count FROM keel_principal p JOIN keel_account a \
                     ON a.id = p.account_id WHERE a.external_id = '{name}' AND p.login = '{name}'"
                ),
            )
            .await,
            1,
            "{name}"
        );
    }
    assert_eq!(
        count(
            &harness,
            "SELECT count(*) AS count FROM dns_zone WHERE name LIKE '%.example' \
             AND name <> 'hand.example'"
        )
        .await,
        0
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_adopted_account_stays_and_its_row_is_only_forgotten() {
    let harness = boot_run().await;
    imported(&harness, &full()).await;
    let source = source_of(&harness).await;
    by_hand(&harness, "import.source.delete", json!({ "ids": [source] })).await;
    put(&harness, "again.tar", &full().archive()).await;
    let (state, detail) = add(
        &harness,
        json!({ "name": "again.tar", "parts": ["dns", "users"] }),
    )
    .await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let before = picture(&harness).await;

    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    for (counted, value) in [("planned", 2), ("applied", 0), ("failed", 0), ("left", 2)] {
        assert_eq!(
            detail["result"][counted],
            json!(value),
            "{counted}: {detail}"
        );
    }
    assert_eq!(picture(&harness).await, before);
    assert_eq!(
        reasons(&harness, "alice").await,
        [json!({ "key": "import.undo.account_kept", "reason": null })]
    );
    assert!(
        texts(&harness, "alice")
            .await
            .contains(&"The account was here before the import, so it stays".to_owned())
    );
    let found = plan(&harness).await;
    assert_eq!(row(&found, "alice")["action"], json!("update"));
    harness.finish().await;
}

#[tokio::test]
async fn objects_of_two_runs_of_one_source_go_in_one_undo() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let before = picture(&harness).await;
    let net = id_of(
        &harness,
        "SELECT id FROM import_object WHERE name = 'example.net'",
    )
    .await;
    let choose = |choice: &'static str| json!({ "ids": [net], "choice": choice });
    by_hand(&harness, "import.object.choose", choose("skip")).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    by_hand(&harness, "import.object.choose", choose("import")).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        count(
            &harness,
            "SELECT count(DISTINCT created_by_run) AS count FROM import_object"
        )
        .await,
        2
    );
    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["applied"], json!(5), "{detail}");
    assert_eq!(picture(&harness).await, before);
    harness.finish().await;
}

#[tokio::test]
async fn a_shared_primary_goes_after_its_last_replica_and_one_with_a_foreign_replica_stays() {
    let harness = boot_run().await;
    let mut source = full();
    secondary(&mut source, 5, "two.example", "198.51.100.7,198.51.100.17");
    secondary(&mut source, 6, "three.example", "203.0.113.7");
    imported(&harness, &source).await;
    let kept = id_of(
        &harness,
        "SELECT primary_id AS id FROM dns_replica WHERE name = 'three.example'",
    )
    .await;
    let hand = harness.db().begin().await.expect("a transaction");
    hand.execute_unprepared(&format!(
        "SELECT 1 FROM dns_primary WHERE id = '{kept}' FOR UPDATE"
    ))
    .await
    .expect("the primary is held");
    hand.execute_unprepared(&format!(
        "INSERT INTO dns_replica (id, primary_id, name, state, created_at, updated_at) \
         VALUES ('{}', '{kept}', 'hand.example', 'pending', now(), now())",
        Id::generate()
    ))
    .await
    .expect("a replica made by hand");
    let task = undo_started(&harness).await;
    waiting(&harness, PRIMARY_HELD).await;
    hand.commit().await.expect("the replica is committed");
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["applied"], json!(7), "{detail}");
    assert_eq!(
        rows(
            &harness,
            "SELECT p.id, r.name FROM dns_primary p JOIN dns_replica r ON r.primary_id = p.id"
        )
        .await,
        [json!({ "id": kept, "name": "hand.example" })]
    );
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM dns_primary").await,
        1
    );
    let log = log_of(&harness, task);
    assert!(
        log.contains(&format!("kept primary server {kept}")),
        "{log}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_record_edited_by_hand_while_the_undo_waits_for_the_zone_keeps_it() {
    let harness = boot_run().await;
    imported(&harness, &full()).await;
    let hand = zone_locked(&harness, "example.org").await;
    hand.execute_unprepared("UPDATE dns_record SET ttl = 999 WHERE name = 'www'")
        .await
        .expect("edited by hand");
    let task = undo_started(&harness).await;
    waiting(&harness, ZONE_HELD).await;
    hand.commit().await.expect("the edit is committed");
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        rows(
            &harness,
            "SELECT z.name, r.ttl FROM dns_zone z JOIN dns_record r ON r.zone_id = z.id \
             WHERE r.name = 'www'"
        )
        .await,
        [json!({ "name": "example.org", "ttl": 999 })]
    );
    assert_eq!(
        reasons(&harness, "example.org").await,
        [json!({ "key": "import.undo.zone_changed", "reason": null })]
    );
    assert_eq!(accounts(&harness).await, [json!("alice")]);
    harness.finish().await;
}

#[tokio::test]
async fn unread_passwords_of_what_went_are_deleted_and_of_what_stayed_kept() {
    let harness = boot_run().await;
    imported(&harness, &full()).await;
    let bob = account_of(&harness, "bob").await;
    by_hand(
        &harness,
        "dns.zone.create",
        json!({ "name": "bob.example", "account": bob }),
    )
    .await;
    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        rows(
            &harness,
            "SELECT o.name FROM import_secret s JOIN import_object o ON o.id = s.object_id"
        )
        .await,
        [json!({ "name": "bob" })]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_cancelled_undo_stops_at_the_next_object_and_a_new_one_ends_it() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let before = picture(&harness).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let gate = held(&harness, "example.org").await;
    let task = undo_started(&harness).await;
    waiting(&harness, APPLYING).await;
    by_hand(&harness, "task.cancel", json!({ "id": task })).await;
    gate.commit().await.expect("the row is released");
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Cancelled, "{detail}");
    assert_eq!(
        rows(
            &harness,
            "SELECT state, counts->'applied' AS applied FROM import_run WHERE kind = 'undo'"
        )
        .await,
        [json!({ "state": "cancelled", "applied": 2 })]
    );
    assert_eq!(accounts(&harness).await, [json!("alice"), json!("bob")]);
    let found = plan(&harness).await;
    assert_eq!(row(&found, "example.org")["action"], json!("create"));

    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["planned"], json!(3), "{detail}");
    assert_eq!(picture(&harness).await, before);
    harness.finish().await;
}

#[tokio::test]
async fn a_crash_during_the_deletion_of_an_account_ends_after_the_restart() {
    let dir = tempfile::tempdir().expect("a data directory");
    let first = run_builder().data_dir(dir.path()).boot().await;
    planned(&first, &full(), json!(["dns", "users"])).await;
    let before = picture(&first).await;
    let (state, detail) = ran(&first).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let gate = first.db().begin().await.expect("a transaction");
    gate.execute_unprepared("LOCK TABLE keel_limit IN SHARE MODE")
        .await
        .expect("the limits are held");
    let task = undo_started(&first).await;
    waiting(&first, LIMITS_REMOVED).await;
    let drain = first
        .registry()
        .services()
        .get::<keel_system::tasks::api::Drain>()
        .expect("the tasks module provides the drain");
    let stopping = tokio::spawn(first.stop());
    tokio::time::timeout(WAIT, async {
        while !drain.is_quiesced().expect("the runner is up") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the runner drains");
    gate.commit().await.expect("the limits are released");
    let database = stopping.await.expect("the harness stops");
    let open = database
        .rows("SELECT state FROM import_run WHERE kind = 'undo'")
        .await;
    assert_eq!(open, ["running"]);

    let resumed = run_builder()
        .data_dir(dir.path())
        .database(database)
        .boot()
        .await;
    let state = tokio::time::timeout(WAIT, async {
        loop {
            let state = wait(&resumed, task).await;
            if state != TaskState::Interrupted {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the undo is resumed");
    let (_, detail) = ended(&resumed, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    assert_eq!(detail["result"]["applied"], json!(5), "{detail}");
    assert_eq!(picture(&resumed).await, before);
    resumed.finish().await;
}

#[tokio::test]
async fn a_run_and_an_undo_of_one_source_refuse_each_other() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let first = started(&harness).await;
    let (state, detail) = ended(&harness, first).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let source = source_of(&harness).await;
    let elsewhere = Id::generate();
    execute(
        &harness,
        &format!(
            "INSERT INTO task_job (id, class, function, params_json, params_masked_json, \
             principal_id, principal_json, account_id, state, resumable, created_at, started_at) \
             SELECT '{elsewhere}', class, function, params_json, params_masked_json, principal_id, \
             principal_json, account_id, 'running', resumable, now(), now() \
             FROM task_job WHERE id = '{first}'"
        ),
    )
    .await;
    for (going, refused) in [("import", "import.run.undo"), ("undo", "import.run")] {
        execute(
            &harness,
            &format!(
                "UPDATE import_run SET state = 'running', finished_at = NULL, kind = '{going}', \
                 task_id = '{elsewhere}'"
            ),
        )
        .await;
        let task = task_of(&by_hand(&harness, refused, json!({ "source": source })).await);
        let (state, detail) = ended(&harness, task).await;
        assert_eq!(state, TaskState::Failed, "{refused}: {detail}");
        assert_eq!(
            detail["error"]["key"],
            json!("import.error.running"),
            "{refused}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_read_only_token_cannot_undo() {
    let harness = boot_run().await;
    imported(&harness, &full()).await;
    let source = source_of(&harness).await;
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    let reply = harness
        .call_as_principal(&reader, "import.run.undo", json!({ "source": source }))
        .await;
    let (state, detail) = ended(&harness, task_of(data(&reply))).await;
    assert_eq!(state, TaskState::Failed, "{detail}");
    assert_eq!(detail["error"]["key"], json!("keel.error.token_read_only"));
    assert_eq!(
        count(
            &harness,
            "SELECT count(*) AS count FROM import_run WHERE kind = 'undo'"
        )
        .await,
        0
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_undo_with_nothing_imported_is_refused() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Failed, "{detail}");
    assert_eq!(
        detail["error"]["key"],
        json!("import.error.nothing_to_undo")
    );
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM import_run").await,
        0
    );
    let started = started(&harness).await;
    assert_eq!(wait(&harness, started).await, TaskState::Done);
    harness.finish().await;
}

#[tokio::test]
async fn an_account_with_a_service_of_the_billing_or_rows_of_a_module_switched_off_stays() {
    let harness = boot_run().await;
    imported(&harness, &full()).await;
    let alice = account_of(&harness, "alice").await;
    let bob = account_of(&harness, "bob").await;
    execute(
        &harness,
        &format!(
            "INSERT INTO dns_service (service_id, account_id, held, closed, updated_at) \
             VALUES ('{}', '{alice}', false, false, now()); \
             CREATE TABLE probe_thing (account_id TEXT NOT NULL REFERENCES keel_account(id)); \
             INSERT INTO probe_thing VALUES ('{bob}')",
            Id::generate()
        ),
    )
    .await;
    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["failed"], json!(0), "{detail}");
    assert_eq!(accounts(&harness).await, [json!("alice"), json!("bob")]);
    for (name, what) in [
        ("alice", "import.undo.what.service"),
        ("bob", "import.undo.what.other"),
    ] {
        assert_eq!(
            reasons(&harness, name).await,
            [json!({ "key": "import.undo.account_in_use", "reason": what })],
            "{name}"
        );
    }
    assert!(
        texts(&harness, "bob").await.contains(
            &"The account holds something the import did not create (other data), so it stays"
                .to_owned()
        )
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_made_by_hand_while_the_undo_waits_for_the_account_keeps_it() {
    let harness = boot_run().await;
    imported(&harness, &full()).await;
    let bob = account_of(&harness, "bob").await;
    let hand = harness.db().begin().await.expect("a transaction");
    hand.execute_unprepared(&format!(
        "INSERT INTO dns_zone (id, account_id, name, serial, refresh, retry, expire, minimum, \
         state, created_at, updated_at) VALUES ('{}', '{bob}', 'hand.example', 1, 3600, 600, \
         604800, 300, 'pending', now(), now())",
        Id::generate()
    ))
    .await
    .expect("a zone made by hand");
    let task = undo_started(&harness).await;
    waiting(&harness, ACCOUNT_HELD).await;
    hand.commit().await.expect("the zone is committed");
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(accounts(&harness).await, [json!("bob")]);
    assert_eq!(
        reasons(&harness, "bob").await,
        [json!({ "key": "import.undo.account_in_use", "reason": "import.undo.what.zone" })]
    );
    assert_eq!(
        count(
            &harness,
            "SELECT count(*) AS count FROM dns_zone WHERE name = 'hand.example'"
        )
        .await,
        1
    );
    harness.finish().await;
}

async fn edited_primary(
    harness: &Harness,
    replica: &str,
    label: Option<&str>,
    key: bool,
) -> String {
    let found = rows(
        harness,
        &format!(
            "SELECT p.id, p.label, p.addresses FROM dns_primary p JOIN dns_replica r \
             ON r.primary_id = p.id WHERE r.name = '{replica}'"
        ),
    )
    .await;
    let primary = found[0]["id"].as_str().expect("a primary").to_owned();
    let mut params = json!({
        "id": primary,
        "label": label.map_or(found[0]["label"].clone(), |label| json!(label)),
        "addresses": found[0]["addresses"],
    });
    if key {
        params["key"] = json!({
            "name": "hand-key",
            "algorithm": "hmac-sha256",
            "secret": "c2VjcmV0c2VjcmV0c2VjcmV0c2VjcmV0MTIzNDU2",
        });
    }
    by_hand(harness, "dns.primary.edit", params).await;
    primary
}

#[tokio::test]
async fn a_primary_given_a_key_or_another_label_by_hand_stays() {
    let harness = boot_run().await;
    let mut source = full();
    secondary(&mut source, 5, "two.example", "203.0.113.7");
    imported(&harness, &source).await;
    let keyed = edited_primary(&harness, "replica.example", None, true).await;
    let relabelled = edited_primary(&harness, "two.example", Some("mine"), false).await;
    let task = undo_started(&harness).await;
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM dns_replica").await,
        0
    );
    let mut kept: Vec<String> = rows(&harness, "SELECT id FROM dns_primary")
        .await
        .into_iter()
        .map(|found| found["id"].as_str().expect("an id").to_owned())
        .collect();
    kept.sort_unstable();
    let mut expected = vec![keyed, relabelled];
    expected.sort_unstable();
    assert_eq!(kept, expected);
    let log = log_of(&harness, task);
    for primary in &expected {
        assert!(
            log.contains(&format!("kept primary server {primary}")),
            "{log}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_for_an_account_under_deletion_is_refused() {
    let harness = boot_run().await;
    imported(&harness, &full()).await;
    let bob = account_of(&harness, "bob").await;
    execute(
        &harness,
        &format!("UPDATE keel_account SET state = 'deleting' WHERE id = '{bob}'"),
    )
    .await;
    let reply = harness
        .call(
            Who::Admin,
            "dns.zone.create",
            json!({ "name": "late.example", "account": bob }),
        )
        .await;
    let (key, _, whole) = refusal(&reply);
    assert_eq!(key, "keel.account.error.deleting", "{whole}");
    assert_eq!(reply.error().expect("a refusal").fields[0].path, "account");
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_waiting_for_the_hold_of_its_account_is_refused_once_the_account_is_marked() {
    let harness = boot_run().await;
    imported(&harness, &full()).await;
    let alice = account_of(&harness, "alice").await;
    execute(
        &harness,
        "CREATE TABLE a_probe_gate (account_id TEXT REFERENCES keel_account(id))",
    )
    .await;
    let gate = harness.db().begin().await.expect("a transaction");
    gate.execute_unprepared("LOCK TABLE a_probe_gate IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("the probe is held");
    let task = undo_started(&harness).await;
    waiting(&harness, "a_probe_gate").await;
    let (reply, ()) = tokio::join!(
        harness.call(
            Who::Admin,
            "dns.zone.create",
            json!({ "name": "late.example", "account": alice }),
        ),
        async {
            waiting(&harness, "FOR KEY SHARE").await;
            gate.commit().await.expect("the probe is released");
        }
    );
    let (key, _, whole) = refusal(&reply);
    assert_eq!(key, "keel.account.error.deleting", "{whole}");
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["failed"], json!(0), "{detail}");
    assert_eq!(accounts(&harness).await, Vec::<Value>::new());
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM dns_zone").await,
        0
    );
    harness.finish().await;
}

async fn holds_of(harness: &Harness, account: &str) -> Vec<String> {
    let caller = harness
        .registry()
        .services()
        .get::<dyn keel::sdk::system::Caller>()
        .expect("the kernel provides the caller");
    let held = caller
        .call(
            harness.principal(Who::Admin).clone(),
            "keel.account.hold",
            json!({ "id": account }),
            keel::sdk::system::CallerOptions {
                request_id: None,
                task: None,
            },
        )
        .await
        .expect("the account is held");
    held["holds"]
        .as_array()
        .expect("holds")
        .iter()
        .map(|table| table.as_str().expect("a name").to_owned())
        .collect()
}

#[tokio::test]
async fn the_hold_counts_a_composite_key_a_key_without_the_id_and_names_other_schemas() {
    let harness = boot_run().await;
    imported(&harness, &full()).await;
    let alice = account_of(&harness, "alice").await;
    let bob = account_of(&harness, "bob").await;
    execute(
        &harness,
        &format!(
            "ALTER TABLE keel_account ADD CONSTRAINT probe_account_kind UNIQUE (id, kind); \
             CREATE TABLE probe_pair (account_id TEXT, kind TEXT, \
               FOREIGN KEY (kind, account_id) REFERENCES keel_account(kind, id) ON DELETE CASCADE); \
             INSERT INTO probe_pair SELECT id, kind FROM keel_account WHERE id = '{alice}'; \
             CREATE SCHEMA probe; \
             CREATE TABLE probe.auth_session (account_id TEXT REFERENCES keel_account(id) \
               ON DELETE CASCADE); \
             INSERT INTO probe.auth_session VALUES ('{bob}'); \
             CREATE TABLE probe_named (origin TEXT, external_id TEXT, \
               FOREIGN KEY (origin, external_id) REFERENCES keel_account(origin, external_id))"
        ),
    )
    .await;
    let alice_holds = holds_of(&harness, &alice).await;
    assert!(
        alice_holds.contains(&"probe_pair".to_owned()),
        "{alice_holds:?}"
    );
    assert!(
        !alice_holds.iter().any(|table| table.starts_with("probe.")),
        "{alice_holds:?}"
    );
    assert!(
        !alice_holds.contains(&"probe_named".to_owned()),
        "{alice_holds:?}"
    );
    let bob_holds = holds_of(&harness, &bob).await;
    assert!(
        bob_holds.contains(&"probe.auth_session".to_owned()),
        "{bob_holds:?}"
    );
    assert!(
        !bob_holds.contains(&"probe_pair".to_owned()),
        "{bob_holds:?}"
    );
    execute(&harness, "INSERT INTO probe_named VALUES (NULL, NULL)").await;
    assert!(
        holds_of(&harness, &bob)
            .await
            .contains(&"probe_named".to_owned())
    );

    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(accounts(&harness).await, [json!("alice"), json!("bob")]);
    for name in ["alice", "bob"] {
        assert_eq!(
            reasons(&harness, name).await,
            [json!({ "key": "import.undo.account_in_use", "reason": "import.undo.what.other" })],
            "{name}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_setting_or_a_grant_made_here_keeps_the_account() {
    let harness = boot_run().await;
    imported(&harness, &full()).await;
    let alice = account_of(&harness, "alice").await;
    let bob = account_of(&harness, "bob").await;
    for account in [&alice, &bob] {
        let found = holds_of(&harness, account).await;
        assert!(
            !found.iter().any(|table| [
                "auth_grant",
                "auth_token",
                "settings_value",
                "webhook_subscription"
            ]
            .contains(&table.as_str())),
            "{found:?}"
        );
    }
    let login = id_of(
        &harness,
        &format!("SELECT id FROM keel_principal WHERE account_id = '{bob}'"),
    )
    .await;
    execute(
        &harness,
        &format!(
            "INSERT INTO settings_value (scope_id, key, value, updated_at, updated_by) \
             VALUES ('{alice}', 'dns.nameserver', '\"ns9.example\"', now(), 'admin'); \
             INSERT INTO auth_grant (id, principal_id, account_id, key, granted, created_at, \
             created_by) VALUES ('{}', '{login}', '{bob}', 'dns.zone.read', true, now(), 'admin')",
            Id::generate()
        ),
    )
    .await;
    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(accounts(&harness).await, [json!("alice"), json!("bob")]);
    for (name, what) in [
        ("alice", "import.undo.what.setting"),
        ("bob", "import.undo.what.grant"),
    ] {
        assert_eq!(
            reasons(&harness, name).await,
            [json!({ "key": "import.undo.account_in_use", "reason": what })],
            "{name}"
        );
    }
    assert!(
        texts(&harness, "alice").await.contains(
            &"The account holds something the import did not create (a setting), so it stays"
                .to_owned()
        )
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_account_renamed_by_hand_is_forgotten_with_its_reason_and_its_password() {
    let harness = boot_run().await;
    imported(&harness, &full()).await;
    let alice = account_of(&harness, "alice").await;
    execute(
        &harness,
        &format!("UPDATE keel_account SET external_id = 'renamed' WHERE id = '{alice}'"),
    )
    .await;
    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        reasons(&harness, "alice").await,
        [json!({ "key": "import.undo.account_renamed", "reason": null })]
    );
    assert!(texts(&harness, "alice").await.contains(
        &"The external id of the account was changed after the import, so it stays".to_owned()
    ));
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM import_secret").await,
        0
    );
    assert_eq!(
        count(
            &harness,
            &format!("SELECT count(*) AS count FROM keel_account WHERE id = '{alice}'")
        )
        .await,
        1
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_account_here_before_keeps_the_login_the_import_added_and_says_so() {
    let harness = boot_run().await;
    by_hand(
        &harness,
        "keel.account.upsert",
        json!({ "origin": ORIGIN, "externalId": "alice", "kind": "user", "parent": Id::ROOT_ACCOUNT }),
    )
    .await;
    imported(&harness, &full()).await;
    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        reasons(&harness, "alice").await,
        [json!({ "key": "import.undo.account_login_kept", "reason": null })]
    );
    let alice = texts(&harness, "alice").await;
    assert!(
        alice.contains(
            &"The account was here before the import, so it stays, and so does the login alice \
              the import added to it"
                .to_owned()
        ),
        "{alice:?}"
    );
    assert_eq!(
        count(
            &harness,
            "SELECT count(*) AS count FROM keel_principal WHERE login = 'alice'"
        )
        .await,
        1
    );
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM import_secret").await,
        0
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_with_more_records_of_one_name_than_a_page_is_updated_and_undone() {
    let harness = boot_run().await;
    let many = |count: usize| -> Value {
        (0..count)
            .map(|index| {
                json!([
                    1,
                    "many.many.example",
                    "A",
                    format!("10.0.{}.{}", index / 200, index % 200 + 1),
                    300,
                    null,
                    0
                ])
            })
            .collect()
    };
    let archive = |records: Value| {
        users_archive(
            json!([[2, "u1", "on", 16, "One", "x", null]]),
            json!([]),
            json!([[1, "many.example", "many.example", 2, "master"]]),
            records,
        )
    };
    let params = json!({ "name": "users.tar", "parts": ["dns", "users"] });
    added(&harness, &archive(many(250)), params.clone()).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM dns_record").await,
        250
    );
    added(&harness, &archive(many(240)), params).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM dns_record").await,
        240
    );
    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["left"], json!(0), "{detail}");
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM dns_zone").await,
        0
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_step_of_an_undo_names_its_object_in_the_audit() {
    let harness = boot_run().await;
    imported(&harness, &full()).await;
    let (state, detail) = undone(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    harness
        .registry()
        .services()
        .get::<keel_system::audit::api::Flush>()
        .expect("the audit module provides Flush")
        .flush()
        .await
        .expect("the audit rows are written");
    let audited = rows(
        &harness,
        "SELECT params_redacted->>'kind' AS kind, params_redacted->>'name' AS name \
         FROM audit_call WHERE function = 'import.undo.apply' AND status = 'committed'",
    )
    .await;
    assert!(
        audited.contains(&json!({ "kind": "zone", "name": "example.org" })),
        "{audited:?}"
    );
    assert!(
        audited.contains(&json!({ "kind": "user", "name": "bob" })),
        "{audited:?}"
    );
    harness.finish().await;
}
