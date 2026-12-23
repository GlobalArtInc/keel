use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DatabaseTransaction, TransactionTrait};
use keel::types::TaskState;
use keel_testkit::{Harness, Who, tokio};

use crate::plan::{full, plan, planned, row};
use crate::support::{boot_run, data, execute, rows, run_builder, wait};

const WAIT: Duration = Duration::from_secs(30);
const WAITERS: &str = "SELECT count(*) AS count FROM pg_stat_activity \
    WHERE datname = current_database() AND wait_event_type = 'Lock' AND query LIKE '%";
const APPLYING: &str = "import_object WHERE id = $1 FOR UPDATE";
const REPORTING: &str = "UPDATE \"task_job\"";
const ORIGIN: &str = "import:mgr5:0123456789abcdef";

async fn source_of(harness: &Harness) -> String {
    rows(harness, "SELECT id FROM import_source").await[0]["id"]
        .as_str()
        .expect("a source")
        .to_owned()
}

async fn started(harness: &Harness) -> Id {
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

async fn ended(harness: &Harness, task: Id) -> (TaskState, Value) {
    let state = wait(harness, task).await;
    let detail = harness
        .call(Who::Admin, "task.get", json!({ "id": task }))
        .await;
    (state, data(&detail).clone())
}

async fn ran(harness: &Harness) -> (TaskState, Value) {
    let task = started(harness).await;
    ended(harness, task).await
}

async fn object(harness: &Harness, kind: &str, name: &str) -> Value {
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

async fn count(harness: &Harness, sql: &str) -> i64 {
    rows(harness, sql).await[0]["count"]
        .as_i64()
        .expect("a count")
}

async fn held(harness: &Harness, name: &str) -> DatabaseTransaction {
    let gate = harness.db().begin().await.expect("a transaction");
    gate.execute_unprepared(&format!(
        "SELECT 1 FROM import_object WHERE name = '{name}' FOR UPDATE"
    ))
    .await
    .expect("the row is held");
    gate
}

async fn waiting(harness: &Harness, needle: &str) {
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

async fn zone_records(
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

fn record(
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
        "UPDATE import_object SET payload = jsonb_set(payload, '{records}', payload->'records' || \
         '[{\"name\": \"bad\", \"kind\": \"A\", \"value\": \"192.0.2.300\", \"ttl\": 300, \
         \"priority\": null, \"weight\": null, \"port\": null}]'::jsonb) \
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
        "SELECT count(*) AS count FROM keel_outbox WHERE type = 'dns.record.created' \
         AND data_json::text LIKE '%192.0.2.300%'",
    )
    .await;
    assert_eq!(events, 0);
    flushed(&harness).await;
    assert_eq!(
        count(
            &harness,
            "SELECT count(*) AS count FROM audit_call WHERE function = 'dns.record.create'"
        )
        .await,
        0
    );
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
    for (login, password) in &issued {
        let logged = http
            .post(
                Who::Guest,
                "/api/v1/call/auth.login",
                &json!({ "login": login, "password": password }),
            )
            .await;
        assert_eq!(logged.status, 200, "{login}: {}", logged.body);
        assert!(logged.body.contains("\"authenticated\""), "{}", logged.body);
    }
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
