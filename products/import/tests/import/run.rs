use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DatabaseTransaction, TransactionTrait};
use keel::types::{Scope, TaskState};
use keel_testkit::{Harness, Who, tokio};
use sha2::{Digest as _, Sha256};

use crate::plan::{full, plan, planned, row};
use crate::support::{Tar, add, boot_run, data, execute, put, rows, run_builder, table, wait};

const WAIT: Duration = Duration::from_secs(30);
const WAITERS: &str = "SELECT count(*) AS count FROM pg_stat_activity \
    WHERE datname = current_database() AND wait_event_type = 'Lock' AND query LIKE '%";
pub(crate) const APPLYING: &str = "import_object WHERE id = $1 FOR UPDATE";
const REPORTING: &str = "UPDATE \"task_job\"";
pub(crate) const ORIGIN: &str = "import:mgr5:0123456789abcdef";

pub(crate) async fn source_of(harness: &Harness) -> String {
    rows(harness, "SELECT id FROM import_source").await[0]["id"]
        .as_str()
        .expect("a source")
        .to_owned()
}

pub(crate) async fn started(harness: &Harness) -> Id {
    let source = source_of(harness).await;
    let reply = harness
        .call(Who::Admin, "import.run", json!({ "source": source }))
        .await;
    data(&reply)["task"]["id"]
        .as_str()
        .expect("a task")
        .parse()
        .expect("a ulid")
}

pub(crate) async fn ended(harness: &Harness, task: Id) -> (TaskState, Value) {
    let state = wait(harness, task).await;
    let detail = harness
        .call(Who::Admin, "task.get", json!({ "id": task }))
        .await;
    (state, data(&detail).clone())
}

pub(crate) async fn ran(harness: &Harness) -> (TaskState, Value) {
    let task = started(harness).await;
    ended(harness, task).await
}

pub(crate) async fn object(harness: &Harness, kind: &str, name: &str) -> Value {
    rows(
        harness,
        &format!(
            "SELECT id, state, action, target_id, applied, error, error_params, problems, run_id, \
             planned_name FROM import_object WHERE kind = '{kind}' AND name = '{name}'"
        ),
    )
    .await
    .into_iter()
    .next()
    .unwrap_or_else(|| panic!("no {kind} {name}"))
}

pub(crate) async fn count(harness: &Harness, sql: &str) -> i64 {
    rows(harness, sql).await[0]["count"]
        .as_i64()
        .expect("a count")
}

pub(crate) async fn held(harness: &Harness, name: &str) -> DatabaseTransaction {
    let gate = harness.db().begin().await.expect("a transaction");
    gate.execute_unprepared(&format!(
        "SELECT 1 FROM import_object WHERE name = '{name}' FOR UPDATE"
    ))
    .await
    .expect("the row is held");
    gate
}

pub(crate) async fn waiting(harness: &Harness, needle: &str) {
    let sql = format!("{WAITERS}{needle}%'");
    tokio::time::timeout(WAIT, async {
        while count(harness, &sql).await == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run waits for the held row");
}

async fn flushed(harness: &Harness) {
    harness
        .registry()
        .services()
        .get::<keel_system::audit::api::Flush>()
        .expect("the audit module provides Flush")
        .flush()
        .await
        .expect("the audit rows are written");
}

fn records_of(harness_rows: &[Value]) -> Vec<(String, String, String, i64, Option<i64>)> {
    let mut found: Vec<_> = harness_rows
        .iter()
        .map(|record| {
            (
                record["name"].as_str().expect("a name").to_owned(),
                record["type"].as_str().expect("a type").to_owned(),
                record["value"].as_str().expect("a value").to_owned(),
                record["ttl"].as_i64().expect("a ttl"),
                record["priority"].as_i64(),
            )
        })
        .collect();
    found.sort();
    found
}

pub(crate) async fn zone_records(
    harness: &Harness,
    zone: &str,
) -> Vec<(String, String, String, i64, Option<i64>)> {
    records_of(
        &rows(
            harness,
            &format!(
                "SELECT r.id, r.name, r.type, r.value, r.ttl, r.priority FROM dns_record r \
                 JOIN dns_zone z ON z.id = r.zone_id WHERE z.name = '{zone}'"
            ),
        )
        .await,
    )
}

pub(crate) fn record(
    name: &str,
    kind: &str,
    value: &str,
    ttl: i64,
    priority: Option<i64>,
) -> (String, String, String, i64, Option<i64>) {
    (
        name.to_owned(),
        kind.to_owned(),
        value.to_owned(),
        ttl,
        priority,
    )
}

#[tokio::test]
async fn a_run_creates_accounts_logins_zones_and_records_through_the_modules() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    assert_eq!(detail["result"]["applied"], json!(5), "{detail}");
    assert_eq!(detail["result"]["failed"], json!(0), "{detail}");

    let accounts = rows(
        &harness,
        &format!(
            "SELECT a.id, a.external_id, a.kind, a.parent_id, p.id AS principal, p.login, p.level \
             FROM keel_account a LEFT JOIN keel_principal p ON p.account_id = a.id \
             WHERE a.origin = '{ORIGIN}' ORDER BY a.external_id"
        ),
    )
    .await;
    assert_eq!(accounts.len(), 2, "{accounts:?}");
    for (account, name) in accounts.iter().zip(["alice", "bob"]) {
        assert_eq!(account["external_id"], json!(name));
        assert_eq!(account["kind"], json!("user"));
        assert_eq!(account["parent_id"], json!(Id::ROOT_ACCOUNT.to_string()));
        assert_eq!(account["login"], json!(name));
        let user = object(&harness, "user", name).await;
        assert_eq!(user["state"], json!("applied"), "{user}");
        assert_eq!(user["target_id"], account["id"]);
        assert_eq!(
            user["applied"],
            json!({ "v": 1, "account": account["id"], "accountCreated": true,
                    "principal": account["principal"], "principalCreated": true })
        );
    }

    let zones = rows(
        &harness,
        "SELECT z.id, z.name, z.account_id, a.external_id FROM dns_zone z \
         JOIN keel_account a ON a.id = z.account_id ORDER BY z.name",
    )
    .await;
    let owners: Vec<(&str, &str)> = zones
        .iter()
        .map(|zone| {
            (
                zone["name"].as_str().expect("a name"),
                zone["external_id"].as_str().expect("an owner"),
            )
        })
        .collect();
    assert_eq!(owners, [("example.net", "bob"), ("example.org", "alice")]);
    assert_eq!(
        zone_records(&harness, "example.org").await,
        [
            record("@", "MX", "mail.example.org", 3600, Some(10)),
            record("www", "A", "192.0.2.10", 300, None),
        ]
    );
    assert_eq!(
        zone_records(&harness, "example.net").await,
        [record("@", "A", "198.51.100.10", 3600, None)]
    );
    for zone in &zones {
        let name = zone["name"].as_str().expect("a name");
        let found = object(&harness, "zone", name).await;
        assert_eq!(found["target_id"], zone["id"]);
        assert_eq!(found["applied"]["zone"], zone["id"]);
        assert_eq!(
            records_of(found["applied"]["records"].as_array().expect("records")),
            zone_records(&harness, name).await
        );
        assert_eq!(
            found["applied"]["soa"],
            json!({ "refresh": 10800, "retry": 3600, "expire": 604800, "minimum": 3600 })
        );
    }
    let created = count(
        &harness,
        "SELECT count(*) AS count FROM keel_outbox WHERE type = 'dns.record.created'",
    )
    .await;
    assert_eq!(created, 3);
    let replica = object(&harness, "replica", "replica.example").await;
    assert_eq!(replica["state"], json!("applied"), "{replica}");
    harness.finish().await;
}

#[tokio::test]
async fn a_record_the_module_refuses_is_reported_and_the_zone_stays() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns"])).await;
    execute(
        &harness,
        "UPDATE import_object SET payload = jsonb_set(payload, '{records}', \
         '[{\"name\": \"bad\", \"kind\": \"A\", \"value\": \"192.0.2.300\", \"ttl\": 300, \
         \"priority\": null, \"weight\": null, \"port\": null}]'::jsonb || (payload->'records')) \
         WHERE kind = 'zone' AND name = 'example.org'",
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    let zone = object(&harness, "zone", "example.org").await;
    assert_eq!(zone["state"], json!("applied"), "{zone}");
    assert_eq!(
        zone_records(&harness, "example.org").await,
        [
            record("@", "MX", "mail.example.org", 3600, Some(10)),
            record("www", "A", "192.0.2.10", 300, None),
        ]
    );
    assert_eq!(zone["applied"]["records"].as_array().map(Vec::len), Some(2));

    let found = plan(&harness).await;
    let refused = row(&found, "bad.example.org A");
    assert_eq!(refused["action"], json!("not_carried"), "{refused}");
    assert_eq!(refused["severity"], json!("warning"), "{refused}");
    assert_eq!(refused["changes"][0]["key"], json!("import.record.refused"));
    assert_eq!(
        refused["changes"][0]["params"]["reason"],
        json!("keel.check.ipv4")
    );
    let shown = harness
        .call(
            Who::Admin,
            "import.object.get",
            json!({ "id": refused["id"] }),
        )
        .await;
    assert_eq!(
        data(&shown)["changes"][0]["text"],
        json!("Not created: Enter an IPv4 address")
    );
    assert_eq!(row(&found, "example.org")["action"], json!("applied"));

    let events = count(
        &harness,
        "SELECT count(*) AS count FROM keel_outbox WHERE type = 'dns.record.created'",
    )
    .await;
    let records = count(&harness, "SELECT count(*) AS count FROM dns_record").await;
    assert_eq!((events, records), (3, 3));
    harness.finish().await;
}

#[tokio::test]
async fn an_object_that_fails_leaves_nothing_behind() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let gate = held(&harness, "example.org").await;
    let task = started(&harness).await;
    waiting(&harness, APPLYING).await;
    let by_hand = crate::plan::zone_row(&harness, "example.org").await;
    gate.commit().await.expect("the row is released");
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("partial"), "{detail}");
    assert_eq!(detail["result"]["failed"], json!(1), "{detail}");
    assert_eq!(detail["result"]["applied"], json!(4), "{detail}");

    let zone = object(&harness, "zone", "example.org").await;
    assert_eq!(zone["state"], json!("failed"), "{zone}");
    assert_eq!(zone["error"], json!("dns.zone.error.exists"));
    assert_eq!(zone["target_id"], Value::Null);
    assert_eq!(zone["applied"], Value::Null);
    assert_eq!(
        count(
            &harness,
            &format!("SELECT count(*) AS count FROM dns_record WHERE zone_id = '{by_hand}'")
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &harness,
            "SELECT count(*) AS count FROM dns_zone WHERE name = 'example.org'"
        )
        .await,
        1
    );
    let id = zone["id"].as_str().expect("an id");
    assert_eq!(
        count(
            &harness,
            &format!(
                "SELECT count(*) AS count FROM keel_outbox WHERE type = 'import.object.applied' \
                 AND data_json->>'id' = '{id}'"
            )
        )
        .await,
        0
    );
    let found = plan(&harness).await;
    let shown = row(&found, "example.org");
    assert_eq!(shown["action"], json!("failed"), "{shown}");
    assert_eq!(shown["severity"], json!("blocker"));
    assert_eq!(shown["changes"][0]["key"], json!("dns.zone.error.exists"));
    assert_eq!(row(&found, "example.net")["action"], json!("applied"));
    harness.finish().await;
}

async fn min_length(harness: &Harness, length: u32) {
    data(
        &harness
            .call(
                Who::Admin,
                "settings.set",
                json!({ "key": "auth.password.min_length", "value": length }),
            )
            .await,
    );
}

#[tokio::test]
async fn a_failed_user_fails_its_zones() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    min_length(&harness, 64).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("partial"), "{detail}");
    for name in ["alice", "bob"] {
        let user = object(&harness, "user", name).await;
        assert_eq!(user["state"], json!("failed"), "{user}");
        assert_eq!(user["error"], json!("auth.error.password_short"));
        assert_eq!(user["error_params"]["min"], json!(64));
    }
    for (zone, owner) in [("example.org", "alice"), ("example.net", "bob")] {
        let found = object(&harness, "zone", zone).await;
        assert_eq!(found["state"], json!("failed"), "{found}");
        assert_eq!(found["error"], json!("import.error.parent_failed"));
        assert_eq!(found["error_params"]["parent"], json!(owner));
    }
    assert_eq!(
        object(&harness, "replica", "replica.example").await["state"],
        json!("applied")
    );
    for table in ["keel_account", "keel_principal"] {
        assert_eq!(
            count(
                &harness,
                &format!("SELECT count(*) AS count FROM {table} WHERE origin = '{ORIGIN}'")
            )
            .await,
            0,
            "{table}"
        );
    }
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM import_secret").await,
        0
    );
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM dns_zone").await,
        0
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_cancelled_run_stops_at_the_next_object() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let gate = held(&harness, "example.org").await;
    let task = started(&harness).await;
    waiting(&harness, APPLYING).await;
    data(
        &harness
            .call(Who::Admin, "task.cancel", json!({ "id": task }))
            .await,
    );
    gate.commit().await.expect("the row is released");
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Cancelled, "{detail}");
    let runs = rows(
        &harness,
        "SELECT state, counts, finished_at FROM import_run",
    )
    .await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["state"], json!("cancelled"), "{runs:?}");
    assert_eq!(runs[0]["counts"]["applied"], json!(4), "{runs:?}");
    assert!(runs[0]["finished_at"].is_string());
    for (kind, name) in [
        ("user", "alice"),
        ("user", "bob"),
        ("zone", "example.net"),
        ("zone", "example.org"),
    ] {
        assert_eq!(
            object(&harness, kind, name).await["state"],
            json!("applied"),
            "{name}"
        );
    }
    let replica = object(&harness, "replica", "replica.example").await;
    assert_eq!(replica["state"], json!("planned"), "{replica}");
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM dns_replica").await,
        0
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_resumed_run_skips_what_it_applied() {
    let dir = tempfile::tempdir().expect("a data directory");
    let first = run_builder().data_dir(dir.path()).boot().await;
    planned(&first, &full(), json!(["dns", "users"])).await;
    let gate = held(&first, "example.org").await;
    let task = started(&first).await;
    waiting(&first, APPLYING).await;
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
    gate.commit().await.expect("the row is released");
    let database = stopping.await.expect("the harness stops");
    let before = database
        .rows(&format!("SELECT state FROM task_job WHERE id = '{task}'"))
        .await;
    assert_eq!(before, ["interrupted"]);
    let open = database.rows("SELECT state FROM import_run").await;
    assert_eq!(open, ["running"]);

    let second = run_builder()
        .data_dir(dir.path())
        .database(database)
        .boot()
        .await;
    let state = tokio::time::timeout(WAIT, async {
        loop {
            let state = wait(&second, task).await;
            if state != TaskState::Interrupted {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the job is resumed");
    let (_, detail) = ended(&second, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    assert_eq!(detail["result"]["applied"], json!(5), "{detail}");
    let runs = rows(&second, "SELECT state FROM import_run").await;
    assert_eq!(runs, [json!({ "state": "done" })]);
    assert_eq!(
        count(
            &second,
            "SELECT count(*) AS count FROM keel_outbox WHERE type = 'import.object.applied'"
        )
        .await,
        5
    );
    let lines: Vec<String> =
        std::fs::read_to_string(keel_system::tasks::log_path(dir.path(), task))
            .expect("the log is kept")
            .lines()
            .filter_map(|line| line.split_once(' ').map(|(_, rest)| rest.to_owned()))
            .collect();
    assert_eq!(
        lines,
        [
            "applied user alice",
            "applied user bob",
            "applied zone example.net",
            "applied zone example.org",
            "applied secondary zone replica.example",
        ]
    );
    second.finish().await;
}

#[tokio::test]
async fn a_run_a_drain_stopped_stays_open_and_goes_on_or_is_cancelled_when_the_queue_resumes() {
    for (pressed, ending, run) in [
        (false, TaskState::Done, "done"),
        (true, TaskState::Cancelled, "cancelled"),
    ] {
        let harness = boot_run().await;
        planned(&harness, &full(), json!(["dns", "users"])).await;
        let gate = held(&harness, "example.org").await;
        let task = started(&harness).await;
        waiting(&harness, APPLYING).await;
        let drain = harness
            .registry()
            .services()
            .get::<keel_system::tasks::api::Drain>()
            .expect("the tasks module provides the drain");
        let quiescing = tokio::spawn({
            let drain = drain.clone();
            async move { drain.quiesce(Id::generate()).await }
        });
        tokio::time::timeout(WAIT, async {
            while !drain.is_quiesced().expect("the runner is up") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the runner drains");
        gate.commit().await.expect("the row is released");
        let quiesced = quiescing
            .await
            .expect("the drain ends")
            .expect("the runner is up");
        assert!(quiesced.still_running.is_empty(), "{quiesced:?}");
        assert_eq!(wait(&harness, task).await, TaskState::Interrupted);
        assert_eq!(
            rows(&harness, "SELECT state, finished_at FROM import_run").await,
            [json!({ "state": "running", "finished_at": null })]
        );

        let source = source_of(&harness).await;
        let refused = harness
            .call(
                Who::Admin,
                "import.source.delete",
                json!({ "ids": [source] }),
            )
            .await;
        assert_eq!(
            refused.error().map(|error| error.key.as_str()),
            Some("import.error.running")
        );

        if pressed {
            let reply = harness
                .call(Who::Admin, "task.cancel", json!({ "id": task }))
                .await;
            assert_eq!(data(&reply)["state"], json!("interrupted"));
        }
        drain.resume().expect("the runner is up");
        let state = tokio::time::timeout(WAIT, async {
            loop {
                let state = wait(&harness, task).await;
                if state != TaskState::Interrupted {
                    return state;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the job goes on");
        let (_, detail) = ended(&harness, task).await;
        assert_eq!(state, ending, "{detail}");
        assert_eq!(
            rows(
                &harness,
                "SELECT state, finished_at IS NOT NULL AS finished FROM import_run"
            )
            .await,
            [json!({ "state": run, "finished": true })]
        );
        let replicas = count(&harness, "SELECT count(*) AS count FROM dns_replica").await;
        assert_eq!(replicas, i64::from(!pressed));
        harness.finish().await;
    }
}

async fn refused_task(harness: &Harness, func: &str, params: Value) {
    let reply = harness.call(Who::Admin, func, params).await;
    let task: Id = data(&reply)["task"]["id"]
        .as_str()
        .expect("a task")
        .parse()
        .expect("a ulid");
    let (state, detail) = ended(harness, task).await;
    assert_eq!(state, TaskState::Failed, "{func}: {detail}");
    assert_eq!(
        detail["error"]["key"],
        json!("import.error.running"),
        "{func}: {detail}"
    );
}

#[tokio::test]
async fn a_second_run_of_the_same_source_is_refused_while_one_goes() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let source = source_of(&harness).await;
    let gate = held(&harness, "example.org").await;
    let first = started(&harness).await;
    waiting(&harness, APPLYING).await;
    let between = harness.db().begin().await.expect("a transaction");
    between
        .execute_unprepared(&format!(
            "SELECT 1 FROM task_job WHERE id = '{first}' FOR NO KEY UPDATE"
        ))
        .await
        .expect("the job row is held");
    gate.commit().await.expect("the object is released");
    waiting(&harness, REPORTING).await;
    let alice = object(&harness, "user", "alice").await;
    for (func, params) in [
        (
            "import.object.choose",
            json!({ "ids": [alice["id"]], "choice": "skip" }),
        ),
        (
            "import.object.rename",
            json!({ "id": alice["id"], "login": "alice-new" }),
        ),
        ("import.source.delete", json!({ "ids": [source] })),
    ] {
        let refused = harness.call(Who::Admin, func, params).await;
        assert_eq!(
            refused.error().map(|error| error.key.as_str()),
            Some("import.error.running"),
            "{func}"
        );
    }
    between.commit().await.expect("the job row is released");
    let (state, detail) = ended(&harness, first).await;
    assert_eq!(state, TaskState::Done, "{detail}");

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
    execute(
        &harness,
        &format!(
            "UPDATE import_run SET state = 'running', finished_at = NULL, task_id = '{elsewhere}'"
        ),
    )
    .await;
    refused_task(&harness, "import.run", json!({ "source": source })).await;
    refused_task(&harness, "import.plan.refresh", json!({ "source": source })).await;
    crate::support::put(&harness, "again.tar", &full().archive()).await;
    refused_task(
        &harness,
        "import.source.add",
        json!({ "name": "again.tar", "parts": ["dns", "users"] }),
    )
    .await;

    execute(
        &harness,
        &format!(
            "UPDATE task_job SET state = 'failed', finished_at = now() WHERE id = '{elsewhere}'"
        ),
    )
    .await;
    crate::plan::refreshed(&harness).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Failed, "{detail}");
    assert_eq!(detail["error"]["key"], json!("import.error.nothing_to_run"));
    let runs = rows(&harness, "SELECT state, error FROM import_run").await;
    assert_eq!(
        runs,
        [json!({ "state": "interrupted", "error": "import.error.interrupted" })]
    );
    harness.finish().await;
}

#[tokio::test]
async fn failed_objects_are_tried_again_by_the_next_run() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    min_length(&harness, 64).await;
    let (_, detail) = ran(&harness).await;
    assert_eq!(detail["result"]["failed"], json!(4), "{detail}");
    let found = plan(&harness).await;
    assert_eq!(row(&found, "alice")["action"], json!("failed"));
    min_length(&harness, 12).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    assert_eq!(detail["result"]["applied"], json!(4), "{detail}");
    let second = detail["result"]["run"].clone();
    for (kind, name) in [
        ("user", "alice"),
        ("user", "bob"),
        ("zone", "example.net"),
        ("zone", "example.org"),
    ] {
        let found = object(&harness, kind, name).await;
        assert_eq!(found["state"], json!("applied"), "{found}");
        assert_eq!(found["run_id"], second, "{found}");
        assert_eq!(found["error"], Value::Null);
    }
    harness.finish().await;
}

fn passwords(csv: &str) -> Vec<(String, String)> {
    let mut lines = csv.split_terminator("\r\n");
    assert_eq!(lines.next(), Some("kind,subject,login,password"), "{csv}");
    lines
        .map(|line| {
            let fields: Vec<&str> = line.split(',').collect();
            (fields[2].to_owned(), fields[3].to_owned())
        })
        .collect()
}

#[tokio::test]
async fn new_passwords_log_in() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let task = started(&harness).await;
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let source = source_of(&harness).await;
    let http = harness.http().await;
    let answer = http
        .post(
            Who::Admin,
            "/api/v1/x/import/run.secrets",
            &json!({ "source": source }),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let issued = passwords(&answer.body);
    assert_eq!(issued.len(), 2, "{issued:?}");
    let sign_in = |login: String, password: String| {
        let http = &http;
        async move {
            http.post(
                Who::Guest,
                "/api/v1/call/auth.login",
                &json!({ "login": login, "password": password }),
            )
            .await
        }
    };
    let password_of = |name: &str| {
        issued
            .iter()
            .find(|(login, _)| login == name)
            .unwrap_or_else(|| panic!("no password for {name}"))
            .1
            .clone()
    };
    let logged = sign_in("alice".to_owned(), password_of("alice")).await;
    assert_eq!(logged.status, 200, "alice: {}", logged.body);
    assert!(logged.body.contains("\"authenticated\""), "{}", logged.body);
    let refused = sign_in("bob".to_owned(), password_of("bob")).await;
    assert_eq!(refused.status, 403, "bob: {}", refused.body);
    assert!(
        refused.body.contains("auth.error.account_inactive"),
        "{}",
        refused.body
    );
    let bob = rows(
        &harness,
        &format!("SELECT id FROM keel_account WHERE origin = '{ORIGIN}' AND external_id = 'bob'"),
    )
    .await[0]["id"]
        .as_str()
        .expect("an account")
        .to_owned();
    harness
        .call(Who::Admin, "keel.account.resume", json!({ "id": bob }))
        .await;
    let resumed = sign_in("bob".to_owned(), password_of("bob")).await;
    assert_eq!(resumed.status, 200, "bob: {}", resumed.body);
    assert!(
        resumed.body.contains("\"authenticated\""),
        "{}",
        resumed.body
    );
    let wrong = http
        .post(
            Who::Guest,
            "/api/v1/call/auth.login",
            &json!({ "login": "alice", "password": "not-the-password" }),
        )
        .await;
    assert_ne!(wrong.status, 200, "{}", wrong.body);
    http.stop().await.expect("the server stops");

    flushed(&harness).await;
    for (_, password) in &issued {
        for sql in [
            "SELECT count(*) AS count FROM audit_call t WHERE to_jsonb(t)::text LIKE '%{}%'",
            "SELECT count(*) AS count FROM keel_outbox t WHERE to_jsonb(t)::text LIKE '%{}%'",
            "SELECT count(*) AS count FROM task_job t WHERE to_jsonb(t)::text LIKE '%{}%'",
            "SELECT count(*) AS count FROM import_object t WHERE to_jsonb(t)::text LIKE '%{}%'",
        ] {
            assert_eq!(
                count(&harness, &sql.replace("{}", password)).await,
                0,
                "{sql}"
            );
        }
        let log = std::fs::read_to_string(keel_system::tasks::log_path(harness.data_dir(), task))
            .expect("the log is kept");
        assert!(!log.contains(password.as_str()), "{log}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn no_login_creates_accounts_only() {
    let harness = boot_run().await;
    crate::support::put(&harness, "old.tar", &full().archive()).await;
    let (state, detail) = crate::support::add(
        &harness,
        json!({ "name": "old.tar", "parts": ["dns", "users"], "logins": "no_login" }),
    )
    .await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        count(
            &harness,
            &format!("SELECT count(*) AS count FROM keel_account WHERE origin = '{ORIGIN}'")
        )
        .await,
        2
    );
    assert_eq!(
        count(
            &harness,
            &format!("SELECT count(*) AS count FROM keel_principal WHERE origin = '{ORIGIN}'")
        )
        .await,
        0
    );
    let alice = object(&harness, "user", "alice").await;
    assert_eq!(alice["applied"]["principal"], Value::Null, "{alice}");
    assert_eq!(alice["applied"]["principalCreated"], json!(false));
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM import_secret").await,
        0
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_suspended_user_stays_suspended() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let accounts = rows(
        &harness,
        &format!(
            "SELECT external_id, state FROM keel_account WHERE origin = '{ORIGIN}' \
             ORDER BY external_id"
        ),
    )
    .await;
    assert_eq!(
        accounts,
        [
            json!({ "external_id": "alice", "state": "active" }),
            json!({ "external_id": "bob", "state": "suspended" }),
        ]
    );
    let zone = rows(
        &harness,
        "SELECT suspended FROM dns_zone WHERE name = 'example.net'",
    )
    .await;
    assert_eq!(zone, [json!({ "suspended": true })]);
    harness.finish().await;
}

#[tokio::test]
async fn secondary_zones_share_one_primary_per_set_of_masters() {
    let harness = boot_run().await;
    let manual = harness
        .call(
            Who::Admin,
            "dns.primary.create",
            json!({ "label": "manual", "addresses": ["203.0.113.5"] }),
        )
        .await;
    let manual = data(&manual)["id"].as_str().expect("an id").to_owned();
    let mut source = full();
    source.domains = vec![
        json!([3, "one.example", "one.example", 2, "slave"]),
        json!([4, "two.example", "two.example", 2, "slave"]),
        json!([5, "three.example", "three.example", 2, "slave"]),
    ];
    source.pdns_domains = vec![
        json!([3, "one.example", "SLAVE", "198.51.100.7,198.51.100.17"]),
        json!([4, "two.example", "SLAVE", "198.51.100.17,198.51.100.7"]),
        json!([5, "three.example", "SLAVE", "203.0.113.5"]),
    ];
    source.records = Vec::new();
    planned(&harness, &source, json!(["dns"])).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["applied"], json!(3), "{detail}");
    let one = object(&harness, "replica", "one.example").await;
    let two = object(&harness, "replica", "two.example").await;
    let three = object(&harness, "replica", "three.example").await;
    assert_eq!(one["applied"]["primaryCreated"], json!(true), "{one}");
    assert_eq!(two["applied"]["primaryCreated"], json!(false), "{two}");
    assert_eq!(two["applied"]["primary"], one["applied"]["primary"]);
    assert_eq!(three["applied"]["primary"], json!(manual));
    assert_eq!(three["applied"]["primaryCreated"], json!(false));
    let primaries = rows(
        &harness,
        "SELECT label, addresses FROM dns_primary ORDER BY label",
    )
    .await;
    assert_eq!(primaries.len(), 2, "{primaries:?}");
    assert_eq!(primaries[0]["label"], json!("198.51.100.7"));
    harness.finish().await;
}

#[tokio::test]
async fn a_run_of_an_applied_source_has_nothing_to_do() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let (state, _) = ran(&harness).await;
    assert_eq!(state, TaskState::Done);
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Failed, "{detail}");
    assert_eq!(detail["error"]["key"], json!("import.error.nothing_to_run"));
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM import_run").await,
        1
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_plan_and_the_run_of_the_same_archive_agree() {
    let harness = boot_run().await;
    let before = planned(&harness, &full(), json!(["dns", "users"])).await;
    let creates: Vec<String> = before
        .iter()
        .filter(|row| row["action"] == json!("create"))
        .map(|row| row["id"].as_str().expect("an id").to_owned())
        .collect();
    assert_eq!(creates.len(), 5, "{before:?}");
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let after = plan(&harness).await;
    for id in &creates {
        let found = after
            .iter()
            .find(|row| row["id"] == json!(id))
            .expect("the row stays");
        assert_eq!(found["action"], json!("applied"), "{found}");
    }
    let source = source_of(&harness).await;
    let listed = harness
        .call(
            Who::Admin,
            "import.object.list",
            json!({
                "page": 1,
                "pageSize": 50,
                "scope": { "source_id": source },
                "filters": [{ "key": "action", "op": "eq", "value": "applied" }],
            }),
        )
        .await;
    assert_eq!(data(&listed)["total"], json!(5), "{:?}", data(&listed));
    harness.finish().await;
}

#[tokio::test]
async fn the_runs_of_a_source_are_listed_with_who_started_them() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let source = source_of(&harness).await;
    let own = harness
        .call(
            Who::Admin,
            "import.run.list",
            json!({ "scope": { "source_id": source } }),
        )
        .await;
    let own = data(&own);
    assert_eq!(own["total"], json!(1), "{own}");
    let applied = count(
        &harness,
        "SELECT count(*) AS count FROM import_object WHERE state = 'applied'",
    )
    .await;
    assert_eq!(own["data"][0]["state"], json!("done"));
    assert_eq!(own["data"][0]["startedBy"], json!("admin"));
    assert_eq!(own["data"][0]["applied"], json!(applied));
    assert_eq!(own["data"][0]["failed"], json!(0));
    let other = harness
        .call(
            Who::Admin,
            "import.run.list",
            json!({ "scope": { "source_id": Id::generate().to_string() } }),
        )
        .await;
    assert_eq!(data(&other)["total"], json!(0));
    harness.finish().await;
}

#[tokio::test]
async fn a_run_is_read_with_its_counts_and_its_error() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    execute(
        &harness,
        "UPDATE import_run SET state = 'interrupted', error = 'import.error.interrupted', \
         error_params = '{}'",
    )
    .await;
    let run = rows(&harness, "SELECT id FROM import_run").await[0]["id"].clone();
    let applied = count(
        &harness,
        "SELECT count(*) AS count FROM import_object WHERE state = 'applied'",
    )
    .await;
    let got = harness
        .call(Who::Admin, "import.run.get", json!({ "id": run }))
        .await;
    let got = data(&got);
    let source = rows(&harness, "SELECT id, label FROM import_source").await[0].clone();
    assert_ne!(source["label"], source["id"]);
    assert_eq!(got["source"], source["label"]);
    assert_eq!(got["state"], json!("interrupted"));
    assert_eq!(got["applied"], json!(applied));
    assert_eq!(got["failed"], json!(0));
    assert_eq!(got["left"], json!(0));
    assert!(
        got["planned"]
            .as_i64()
            .is_some_and(|planned| planned >= applied)
    );
    assert_eq!(got["startedBy"], json!("admin"));
    assert_eq!(
        got["error"],
        json!("The work stopped before it ended. Start it again")
    );
    harness.finish().await;
}

pub(crate) fn task_of(answer: &Value) -> Id {
    answer["task"]["id"]
        .as_str()
        .expect("a task")
        .parse()
        .expect("a ulid")
}

pub(crate) fn users_archive(
    users: Value,
    emails: Value,
    domains: Value,
    records: Value,
) -> Vec<u8> {
    let mut tar = Tar::default();
    tar.flavour = "hosting";
    tar.file(
        "panel/users.json",
        &table(
            &[
                "id", "name", "active", "level", "fullname", "passwd", "parent",
            ],
            users,
        ),
    );
    tar.file(
        "panel/userprops.json",
        &table(&["users", "name", "value"], emails),
    );
    let pdns: Vec<Value> = domains
        .as_array()
        .expect("domains")
        .iter()
        .map(|domain| json!([domain[0], domain[1], "MASTER", null]))
        .collect();
    tar.file(
        "panel/domain.json",
        &table(&["id", "name", "name_idn", "users", "dtype"], domains),
    );
    tar.file(
        "dns/pdns/domains.json",
        &table(&["id", "name", "type", "master"], Value::Array(pdns)),
    );
    tar.file(
        "dns/pdns/records.json",
        &table(
            &[
                "domain_id",
                "name",
                "type",
                "content",
                "ttl",
                "prio",
                "disabled",
            ],
            records,
        ),
    );
    tar.finish(&["dns", "users"])
}

pub(crate) async fn added(harness: &Harness, bytes: &[u8], params: Value) {
    put(harness, "users.tar", bytes).await;
    let (state, detail) = add(harness, params).await;
    assert_eq!(state, TaskState::Done, "{detail}");
}

#[tokio::test]
async fn two_names_that_would_share_an_external_id_get_two_accounts() {
    let harness = boot_run().await;
    let odd = "a b";
    let twin = format!(
        "sha256-{}",
        Sha256::digest(odd.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    added(
        &harness,
        &users_archive(
            json!([
                [2, odd, "on", 16, "A", "x", null],
                [3, twin, "on", 16, "B", "x", null]
            ]),
            json!([]),
            json!([]),
            json!([]),
        ),
        json!({ "name": "users.tar", "parts": ["users"], "logins": "no_login" }),
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["applied"], json!(2), "{detail}");
    let accounts = rows(
        &harness,
        &format!("SELECT id, external_id FROM keel_account WHERE origin = '{ORIGIN}'"),
    )
    .await;
    assert_eq!(accounts.len(), 2, "{accounts:?}");
    assert_ne!(accounts[0]["external_id"], accounts[1]["external_id"]);
    let odd_row = object(&harness, "user", odd).await;
    let twin_row = object(&harness, "user", &twin).await;
    assert_ne!(odd_row["target_id"], twin_row["target_id"]);
    harness.finish().await;
}

#[tokio::test]
async fn an_applied_zone_removed_here_is_planned_and_created_again() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let (state, _) = ran(&harness).await;
    assert_eq!(state, TaskState::Done);
    let first = object(&harness, "zone", "example.net").await;
    data(
        &harness
            .call(
                Who::Admin,
                "dns.zone.delete",
                json!({ "ids": [first["target_id"]] }),
            )
            .await,
    );
    crate::plan::refreshed(&harness).await;
    let gone = object(&harness, "zone", "example.net").await;
    assert_eq!(gone["action"], json!("create"), "{gone}");
    assert_eq!(gone["state"], json!("planned"), "{gone}");
    for column in ["target_id", "applied", "error"] {
        assert_eq!(gone[column], Value::Null, "{column}");
    }
    assert_eq!(
        row(&plan(&harness).await, "example.net")["action"],
        json!("create")
    );
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["applied"], json!(1), "{detail}");
    let again = object(&harness, "zone", "example.net").await;
    assert_eq!(again["state"], json!("applied"), "{again}");
    assert_ne!(again["target_id"], first["target_id"]);
    assert_eq!(
        zone_records(&harness, "example.net").await,
        [record("@", "A", "198.51.100.10", 3600, None)]
    );
    assert_eq!(
        row(&plan(&harness).await, "example.net")["action"],
        json!("applied")
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_applied_account_removed_here_is_created_again_with_its_zone() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let (state, _) = ran(&harness).await;
    assert_eq!(state, TaskState::Done);
    let alice = object(&harness, "user", "alice").await;
    let deleting = harness
        .call(
            Who::Admin,
            "keel.account.delete",
            json!({ "id": alice["target_id"] }),
        )
        .await;
    assert_eq!(
        wait(&harness, task_of(data(&deleting))).await,
        TaskState::Done
    );
    crate::plan::refreshed(&harness).await;
    for (kind, name) in [("user", "alice"), ("zone", "example.org")] {
        let found = object(&harness, kind, name).await;
        assert_eq!(
            (&found["action"], &found["state"], &found["target_id"]),
            (&json!("create"), &json!("planned"), &Value::Null),
            "{found}"
        );
    }
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["applied"], json!(2), "{detail}");
    let account = object(&harness, "user", "alice").await["target_id"].clone();
    assert_ne!(account, alice["target_id"]);
    let zone = rows(
        &harness,
        "SELECT account_id FROM dns_zone WHERE name = 'example.org'",
    )
    .await;
    assert_eq!(zone, [json!({ "account_id": account })]);
    harness.finish().await;
}

#[tokio::test]
async fn a_source_added_again_puts_its_new_zones_in_the_account_of_the_earlier_import() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let (state, _) = ran(&harness).await;
    assert_eq!(state, TaskState::Done);
    let account = object(&harness, "user", "alice").await["target_id"].clone();
    let source = source_of(&harness).await;
    data(
        &harness
            .call(
                Who::Admin,
                "import.source.delete",
                json!({ "ids": [source] }),
            )
            .await,
    );
    let mut again = full();
    again
        .domains
        .push(json!([9, "new.example", "new.example", 2, "master"]));
    again
        .pdns_domains
        .push(json!([9, "new.example", "MASTER", null]));
    again
        .records
        .push(json!([9, "new.example", "A", "192.0.2.77", 300, null, 0]));
    added(
        &harness,
        &again.archive(),
        json!({ "name": "users.tar", "parts": ["dns", "users"] }),
    )
    .await;
    let alice = object(&harness, "user", "alice").await;
    assert_eq!(alice["action"], json!("update"), "{alice}");
    assert_eq!(alice["state"], json!("planned"), "{alice}");
    assert_eq!(alice["target_id"], account);
    assert_eq!(
        object(&harness, "zone", "new.example").await["action"],
        json!("create")
    );
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    let zone = object(&harness, "zone", "new.example").await;
    assert_eq!(zone["state"], json!("applied"), "{zone}");
    let placed = rows(
        &harness,
        "SELECT account_id FROM dns_zone WHERE name = 'new.example'",
    )
    .await;
    assert_eq!(placed, [json!({ "account_id": account })]);
    harness.finish().await;
}

#[tokio::test]
async fn a_resumed_task_without_a_checkpoint_continues_its_own_run() {
    let dir = tempfile::tempdir().expect("a data directory");
    let first = run_builder().data_dir(dir.path()).boot().await;
    planned(&first, &full(), json!(["dns", "users"])).await;
    let gate = held(&first, "example.org").await;
    let task = started(&first).await;
    waiting(&first, APPLYING).await;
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
    gate.commit().await.expect("the row is released");
    let database = stopping.await.expect("the harness stops");
    database
        .rows(&format!(
            "UPDATE task_job SET checkpoint_json = NULL WHERE id = '{task}' RETURNING id"
        ))
        .await;
    database
        .rows("UPDATE import_run SET state = 'running', finished_at = NULL RETURNING id")
        .await;

    let second = run_builder()
        .data_dir(dir.path())
        .database(database)
        .boot()
        .await;
    let state = tokio::time::timeout(WAIT, async {
        loop {
            let state = wait(&second, task).await;
            if state != TaskState::Interrupted {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the job is resumed");
    let (_, detail) = ended(&second, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["applied"], json!(5), "{detail}");
    assert_eq!(
        rows(&second, "SELECT state FROM import_run").await,
        [json!({ "state": "done" })]
    );
    assert_eq!(
        count(
            &second,
            "SELECT count(*) AS count FROM keel_outbox WHERE type = 'import.object.applied'"
        )
        .await,
        5
    );
    second.finish().await;
}

#[tokio::test]
async fn a_failed_row_counts_as_a_blocker_of_the_source() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    min_length(&harness, 64).await;
    let (_, detail) = ran(&harness).await;
    assert_eq!(detail["result"]["failed"], json!(4), "{detail}");
    let shown = count(
        &harness,
        "SELECT count(*) AS count FROM import_plan v, jsonb_array_elements(v.changes) p \
         WHERE v.action IS DISTINCT FROM 'gone' AND p->>'severity' = 'blocker'",
    )
    .await;
    let failed = count(
        &harness,
        "SELECT count(*) AS count FROM import_plan WHERE action = 'failed'",
    )
    .await;
    assert_eq!(failed, 4);
    let listed = harness
        .call(Who::Admin, "import.source.list", json!({}))
        .await;
    assert_eq!(data(&listed)["data"][0]["blockers"], json!(shown));
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_whose_records_are_all_refused_fails_and_leaves_nothing() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns"])).await;
    execute(
        &harness,
        "UPDATE import_object SET payload = jsonb_set(payload, '{records}', \
         '[{\"name\": \"a\", \"kind\": \"A\", \"value\": \"192.0.2.300\", \"ttl\": 300, \
         \"priority\": null, \"weight\": null, \"port\": null}, \
         {\"name\": \"b\", \"kind\": \"A\", \"value\": \"192.0.2.301\", \"ttl\": 300, \
         \"priority\": null, \"weight\": null, \"port\": null}]'::jsonb) \
         WHERE kind = 'zone' AND name = 'example.net'",
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("partial"), "{detail}");
    let zone = object(&harness, "zone", "example.net").await;
    assert_eq!(zone["state"], json!("failed"), "{zone}");
    assert_eq!(zone["error"], json!("import.error.records_refused"));
    assert_eq!(zone["error_params"]["count"], json!(2));
    assert_eq!(zone["error_params"]["reason"], json!("keel.check.ipv4"));
    assert_eq!(zone["target_id"], Value::Null);
    assert_eq!(
        count(
            &harness,
            "SELECT count(*) AS count FROM dns_zone WHERE name = 'example.net'"
        )
        .await,
        0
    );
    let shown = harness
        .call(Who::Admin, "import.object.get", json!({ "id": zone["id"] }))
        .await;
    assert_eq!(
        data(&shown)["changes"][0]["text"],
        json!(
            "No record was created (2 refused): Enter an IPv4 address. Correct the records and \
             run the import again"
        )
    );
    assert_eq!(
        object(&harness, "zone", "example.org").await["state"],
        json!("applied")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_read_only_token_cannot_start_a_run() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let source = source_of(&harness).await;
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    let reply = harness
        .call_as_principal(&reader, "import.run", json!({ "source": source }))
        .await;
    let (state, detail) = ended(&harness, task_of(data(&reply))).await;
    assert_eq!(state, TaskState::Failed, "{detail}");
    assert_eq!(detail["error"]["key"], json!("keel.error.token_read_only"));
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM import_run").await,
        0
    );
    assert_eq!(
        count(
            &harness,
            "SELECT count(*) AS count FROM import_object WHERE state <> 'planned'"
        )
        .await,
        0
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_run_started_over_the_socket_names_the_owner() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let source = source_of(&harness).await;
    let socket = harness.socket().await;
    let envelope = socket.call("import.run", json!({ "source": source })).await;
    let envelope = serde_json::to_value(&envelope).expect("an envelope");
    let (state, detail) = ended(&harness, task_of(&envelope["data"])).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        rows(&harness, "SELECT started_by FROM import_run").await,
        [json!({ "started_by": "owner" })]
    );
    let listed = harness
        .call(
            Who::Admin,
            "import.run.list",
            json!({ "scope": { "source_id": source } }),
        )
        .await;
    assert_eq!(data(&listed)["data"][0]["startedBy"], json!("owner"));
    socket.stop().await.expect("the socket stops");
    harness.finish().await;
}

#[tokio::test]
async fn users_three_levels_deep_keep_their_tree_with_a_reseller_in_the_middle() {
    let harness = boot_run().await;
    added(
        &harness,
        &users_archive(
            json!([
                [2, "top", "on", 16, "T", "x", null],
                [3, "mid", "on", 20, "M", "x", 2],
                [4, "low", "off", 16, "L", "x", 3]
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
    assert_eq!(detail["result"]["applied"], json!(6), "{detail}");
    let accounts = rows(
        &harness,
        &format!(
            "SELECT a.external_id, a.kind, a.state, \
             coalesce(p.external_id, 'root') AS parent, l.level, \
             (SELECT z.name FROM dns_zone z WHERE z.account_id = a.id) AS zone \
             FROM keel_account a LEFT JOIN keel_account p ON p.id = a.parent_id \
             JOIN keel_principal l ON l.account_id = a.id \
             WHERE a.origin = '{ORIGIN}' ORDER BY a.external_id"
        ),
    )
    .await;
    assert_eq!(
        accounts,
        [
            json!({ "external_id": "low", "kind": "user", "state": "suspended", "parent": "mid",
                    "level": "user", "zone": "low.example" }),
            json!({ "external_id": "mid", "kind": "reseller", "state": "active", "parent": "top",
                    "level": "reseller", "zone": "mid.example" }),
            json!({ "external_id": "top", "kind": "user", "state": "active", "parent": "root",
                    "level": "user", "zone": "top.example" }),
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_address_that_is_not_valid_is_reported_and_not_set() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    execute(
        &harness,
        "UPDATE import_object SET payload = jsonb_set(payload, '{email}', '\"not an address\"') \
         WHERE kind = 'user' AND name = 'bob'",
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let addresses = rows(
        &harness,
        "SELECT p.login, a.value FROM auth_principal_address a \
         JOIN keel_principal p ON p.id = a.principal_id ORDER BY p.login",
    )
    .await;
    assert_eq!(
        addresses,
        [json!({ "login": "alice", "value": "alice@example.org" })]
    );
    let bob = row(&plan(&harness).await, "bob").clone();
    assert_eq!(bob["action"], json!("applied"), "{bob}");
    let warned = bob["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .find(|change| change["key"] == json!("import.user.address_invalid"))
        .cloned()
        .unwrap_or_else(|| panic!("no warning: {bob}"));
    assert_eq!(warned["severity"], json!("warning"));
    assert_eq!(warned["params"]["address"], json!("not an address"));
    harness.finish().await;
}

#[tokio::test]
async fn no_password_creates_logins_without_a_password() {
    let harness = boot_run().await;
    added(
        &harness,
        &full().archive(),
        json!({ "name": "users.tar", "parts": ["dns", "users"], "logins": "no_password" }),
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        count(
            &harness,
            &format!("SELECT count(*) AS count FROM keel_principal WHERE origin = '{ORIGIN}'")
        )
        .await,
        2
    );
    assert_eq!(
        count(
            &harness,
            &format!(
                "SELECT count(*) AS count FROM auth_password w JOIN keel_principal p \
                 ON p.id = w.principal_id WHERE p.origin = '{ORIGIN}'"
            )
        )
        .await,
        0
    );
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM import_secret").await,
        0
    );
    harness.finish().await;
}

async fn filtered(harness: &Harness, action: &str) -> Value {
    let source = source_of(harness).await;
    let listed = harness
        .call(
            Who::Admin,
            "import.object.list",
            json!({
                "page": 1,
                "pageSize": 50,
                "scope": { "source_id": source },
                "filters": [{ "key": "action", "op": "eq", "value": action }],
            }),
        )
        .await;
    data(&listed)["total"].clone()
}

#[tokio::test]
async fn the_plan_list_filters_applied_and_failed_rows() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    min_length(&harness, 64).await;
    let (_, detail) = ran(&harness).await;
    assert_eq!(detail["result"]["failed"], json!(4), "{detail}");
    assert_eq!(filtered(&harness, "failed").await, json!(4));
    assert_eq!(filtered(&harness, "applied").await, json!(1));
    min_length(&harness, 12).await;
    let (state, _) = ran(&harness).await;
    assert_eq!(state, TaskState::Done);
    assert_eq!(filtered(&harness, "failed").await, json!(0));
    assert_eq!(filtered(&harness, "applied").await, json!(5));
    harness.finish().await;
}

#[tokio::test]
async fn a_run_holds_no_transaction_of_its_own() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let gate = held(&harness, "example.org").await;
    let task = started(&harness).await;
    waiting(&harness, APPLYING).await;
    let mut fewest = i64::MAX;
    for _ in 0..10 {
        let open = count(
            &harness,
            "SELECT count(*) AS count FROM pg_stat_activity \
             WHERE datname = current_database() AND state = 'idle in transaction'",
        )
        .await;
        fewest = fewest.min(open);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fewest, 1, "only the held row keeps a transaction open");
    gate.commit().await.expect("the row is released");
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    harness.finish().await;
}
