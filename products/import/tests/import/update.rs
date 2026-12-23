use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel::types::TaskState;
use keel_testkit::{Harness, Who, tokio};

use crate::plan::{full, has, param_of, plan, planned, row, severity_of};
use crate::run::{
    APPLYING, ORIGIN, count, ended, held, object, ran, record, started, waiting, zone_records,
};
use crate::support::{Source, add, boot_run, data, execute, put, rows, run_builder, wait};

const WAIT: Duration = Duration::from_secs(30);
const SOA: &str = "ns1.example.org hostmaster.example.org 2024010101";

async fn again(harness: &Harness, name: &str, source: &Source, params: Value) -> Vec<Value> {
    put(harness, name, &source.archive()).await;
    let mut params = params;
    params["name"] = json!(name);
    let (state, detail) = add(harness, params).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    plan(harness).await
}

async fn imported(harness: &Harness) {
    planned(harness, &full(), json!(["dns", "users"])).await;
    let (state, detail) = ran(harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
}

fn without(source: &mut Source, name: &str, kind: &str) {
    source
        .records
        .retain(|found| !(found[1] == json!(name) && found[2] == json!(kind)));
}

fn with(source: &mut Source, domain: i64, name: &str, kind: &str, value: &str, ttl: i64) {
    source
        .records
        .push(json!([domain, name, kind, value, ttl, null, 0]));
}

fn soa(source: &mut Source, refresh: i64) {
    without(source, "example.org", "SOA");
    with(
        source,
        1,
        "example.org",
        "SOA",
        &format!("{SOA} {refresh} 3600 604800 3600"),
        3600,
    );
}

async fn zone_id(harness: &Harness, name: &str) -> String {
    rows(
        harness,
        &format!("SELECT id FROM dns_zone WHERE name = '{name}'"),
    )
    .await[0]["id"]
        .as_str()
        .expect("a zone")
        .to_owned()
}

async fn record_id(harness: &Harness, zone: &str, name: &str, kind: &str) -> String {
    rows(
        harness,
        &format!(
            "SELECT r.id FROM dns_record r JOIN dns_zone z ON z.id = r.zone_id \
             WHERE z.name = '{zone}' AND r.name = '{name}' AND r.type = '{kind}'"
        ),
    )
    .await[0]["id"]
        .as_str()
        .expect("a record")
        .to_owned()
}

async fn by_hand(harness: &Harness, func: &str, params: Value) {
    data(&harness.call(Who::Admin, func, params).await);
}

async fn events(harness: &Harness, kind: &str) -> i64 {
    count(
        harness,
        &format!("SELECT count(*) AS count FROM keel_outbox WHERE type = '{kind}'"),
    )
    .await
}

#[tokio::test]
async fn a_second_archive_adds_deletes_and_keeps_records_as_its_plan_says() {
    let harness = boot_run().await;
    imported(&harness).await;
    let mx = record_id(&harness, "example.org", "@", "MX").await;
    let mut second = full();
    without(&mut second, "www.example.org", "A");
    with(&mut second, 1, "new.example.org", "A", "192.0.2.20", 300);
    with(&mut second, 1, "two.example.org", "A", "192.0.2.21", 300);
    let found = again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let zone = row(&found, "example.org");
    assert_eq!(zone["action"], json!("update"), "{zone}");
    assert_eq!(severity_of(zone, "import.plan.zone.update"), "info");
    assert_eq!(
        param_of(zone, "import.plan.zone.update", "added"),
        json!("2")
    );
    assert_eq!(
        param_of(zone, "import.plan.zone.update", "removed"),
        json!("1")
    );
    assert!(!has(row(&found, "example.net"), "import.plan.zone.update"));
    assert_eq!(row(&found, "example.net")["action"], json!("applied"));
    let shown = harness
        .call(Who::Admin, "import.object.get", json!({ "id": zone["id"] }))
        .await;
    let texts: Vec<&str> = data(&shown)["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .filter_map(|change| change["text"].as_str())
        .collect();
    assert!(
        texts.contains(&"Records to add: 2, to delete: 1. What was changed here by hand stays"),
        "{texts:?}"
    );

    let task = started(&harness).await;
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    assert_eq!(detail["result"]["planned"], json!(1), "{detail}");
    assert_eq!(detail["result"]["applied"], json!(1), "{detail}");
    assert_eq!(
        zone_records(&harness, "example.org").await,
        [
            record("@", "MX", "mail.example.org", 3600, Some(10)),
            record("new", "A", "192.0.2.20", 300, None),
            record("two", "A", "192.0.2.21", 300, None),
        ]
    );
    assert_eq!(record_id(&harness, "example.org", "@", "MX").await, mx);
    assert_eq!(events(&harness, "dns.record.deleted").await, 1);
    let updated = object(&harness, "zone", "example.org").await;
    let entries = updated["applied"]["records"].as_array().expect("records");
    assert_eq!(entries.len(), 3, "{updated}");
    assert!(
        entries
            .iter()
            .all(|entry| entry["source"].as_str().is_some_and(|sum| sum.len() == 64))
    );
    let log = std::fs::read_to_string(keel_system::tasks::log_path(harness.data_dir(), task))
        .expect("the log is kept");
    assert!(log.contains("updated zone example.org"), "{log}");

    let after = plan(&harness).await;
    assert_eq!(row(&after, "example.org")["action"], json!("applied"));
    assert_eq!(
        rows(
            &harness,
            "SELECT action FROM import_object WHERE kind = 'zone' AND name = 'example.org'"
        )
        .await,
        [json!({ "action": "unchanged" })]
    );
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Failed, "{detail}");
    assert_eq!(detail["error"]["key"], json!("import.error.nothing_to_run"));
    harness.finish().await;
}

#[tokio::test]
async fn records_made_or_changed_here_by_hand_stay_and_one_deleted_by_hand_does_not_come_back() {
    let harness = boot_run().await;
    imported(&harness).await;
    let zone = zone_id(&harness, "example.org").await;
    by_hand(
        &harness,
        "dns.record.create",
        json!({ "zone": zone, "type": "A", "name": "hand", "value": "192.0.2.99", "ttl": 300 }),
    )
    .await;
    let www = record_id(&harness, "example.org", "www", "A").await;
    by_hand(
        &harness,
        "dns.record.edit",
        json!({ "id": www, "type": "A", "name": "www", "value": "192.0.2.10", "ttl": 600 }),
    )
    .await;
    let mx = record_id(&harness, "example.org", "@", "MX").await;
    by_hand(&harness, "dns.record.delete", json!({ "ids": [mx] })).await;
    let mut second = full();
    without(&mut second, "www.example.org", "A");
    with(&mut second, 1, "new.example.org", "A", "192.0.2.20", 300);
    again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    assert_eq!(
        zone_records(&harness, "example.org").await,
        [
            record("hand", "A", "192.0.2.99", 300, None),
            record("new", "A", "192.0.2.20", 300, None),
            record("www", "A", "192.0.2.10", 600, None),
        ]
    );
    let updated = object(&harness, "zone", "example.org").await;
    let names: Vec<&str> = updated["applied"]["records"]
        .as_array()
        .expect("records")
        .iter()
        .map(|entry| entry["name"].as_str().expect("a name"))
        .collect();
    assert_eq!(names, ["@", "new"], "{updated}");
    let found = plan(&harness).await;
    let kept = row(&found, "www.example.org A");
    assert_eq!(kept["severity"], json!("warning"), "{kept}");
    assert_eq!(kept["changes"][0]["key"], json!("import.record.kept"));
    harness.finish().await;
}

#[tokio::test]
async fn a_cname_replaces_an_a_record_of_the_same_name() {
    let harness = boot_run().await;
    imported(&harness).await;
    let mut second = full();
    without(&mut second, "www.example.org", "A");
    with(
        &mut second,
        1,
        "www.example.org",
        "CNAME",
        "web.example.net",
        300,
    );
    again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    assert_eq!(
        zone_records(&harness, "example.org").await,
        [
            record("@", "MX", "mail.example.org", 3600, Some(10)),
            record("www", "CNAME", "web.example.net", 300, None),
        ]
    );
    harness.finish().await;
}

async fn refresh_of(harness: &Harness) -> Value {
    rows(
        harness,
        "SELECT refresh FROM dns_zone WHERE name = 'example.org'",
    )
    .await[0]["refresh"]
        .clone()
}

#[tokio::test]
async fn the_timers_follow_the_source_unless_they_were_changed_here_by_hand() {
    let harness = boot_run().await;
    imported(&harness).await;
    let mut second = full();
    soa(&mut second, 7200);
    again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(refresh_of(&harness).await, json!(7200));
    let updated = object(&harness, "zone", "example.org").await;
    assert_eq!(
        updated["applied"]["soa"]["refresh"],
        json!(7200),
        "{updated}"
    );

    let zone = zone_id(&harness, "example.org").await;
    by_hand(
        &harness,
        "dns.zone.edit",
        json!({ "id": zone, "refresh": 9000, "retry": 3600, "expire": 604800, "minimum": 3600 }),
    )
    .await;
    let mut third = full();
    soa(&mut third, 5400);
    again(
        &harness,
        "third.tar",
        &third,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(refresh_of(&harness).await, json!(9000));
    let found = plan(&harness).await;
    assert_eq!(
        severity_of(row(&found, "example.org"), "import.zone.soa_kept"),
        "warning"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_whose_owner_changed_at_the_source_is_not_moved() {
    let harness = boot_run().await;
    imported(&harness).await;
    let before = rows(
        &harness,
        "SELECT account_id FROM dns_zone WHERE name = 'example.org'",
    )
    .await;
    let mut second = full();
    second.domains[0] = json!([1, "example.org", "example.org", 3, "master"]);
    let found = again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    assert_eq!(row(&found, "example.org")["action"], json!("update"));
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        rows(
            &harness,
            "SELECT account_id FROM dns_zone WHERE name = 'example.org'"
        )
        .await,
        before
    );
    let found = plan(&harness).await;
    let zone = row(&found, "example.org");
    assert_eq!(zone["action"], json!("applied"), "{zone}");
    assert_eq!(severity_of(zone, "import.zone.owner_kept"), "warning");
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_deleted_here_before_its_update_fails_and_is_planned_again() {
    let harness = boot_run().await;
    imported(&harness).await;
    let mut second = full();
    with(&mut second, 1, "new.example.org", "A", "192.0.2.20", 300);
    again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let zone = zone_id(&harness, "example.org").await;
    let gate = held(&harness, "example.org").await;
    let task = started(&harness).await;
    waiting(&harness, APPLYING).await;
    by_hand(&harness, "dns.zone.delete", json!({ "ids": [zone] })).await;
    gate.commit().await.expect("the row is released");
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("partial"), "{detail}");
    let failed = object(&harness, "zone", "example.org").await;
    assert_eq!(failed["state"], json!("failed"), "{failed}");
    assert_eq!(failed["error"], json!("import.error.target_gone"));
    assert_eq!(failed["action"], json!("create"), "{failed}");
    assert_eq!(failed["applied"], Value::Null, "{failed}");
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    assert_eq!(
        zone_records(&harness, "example.org").await,
        [
            record("@", "MX", "mail.example.org", 3600, Some(10)),
            record("new", "A", "192.0.2.20", 300, None),
            record("www", "A", "192.0.2.10", 300, None),
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_record_refused_in_an_update_is_reported_and_the_update_goes_on() {
    let harness = boot_run().await;
    imported(&harness).await;
    let mut second = full();
    with(&mut second, 1, "bad.example.org", "A", "192.0.2.30", 300);
    again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    execute(
        &harness,
        "UPDATE import_object SET payload = jsonb_set(payload, '{records}', \
         (SELECT jsonb_agg(CASE WHEN r->>'name' = 'bad' \
            THEN jsonb_set(r, '{value}', '\"192.0.2.300\"') ELSE r END) \
          FROM jsonb_array_elements(payload->'records') r)) \
         WHERE kind = 'zone' AND name = 'example.org'",
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    let zone = object(&harness, "zone", "example.org").await;
    assert_eq!(zone["state"], json!("applied"), "{zone}");
    assert_eq!(zone["applied"]["records"].as_array().map(Vec::len), Some(2));
    let found = plan(&harness).await;
    let refused = row(&found, "bad.example.org A");
    assert_eq!(refused["changes"][0]["key"], json!("import.record.refused"));
    assert_eq!(
        refused["changes"][0]["params"]["reason"],
        json!("keel.check.ipv4")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_report_of_a_run_survives_the_next_archive() {
    let harness = boot_run().await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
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
    let stored = rows(
        &harness,
        "SELECT problems, run_problems FROM import_object WHERE kind = 'zone' AND name = 'example.org'",
    )
    .await;
    assert!(
        !stored[0]["problems"]
            .to_string()
            .contains("import.record.refused"),
        "{stored:?}"
    );
    assert!(
        stored[0]["run_problems"]
            .to_string()
            .contains("import.record.refused"),
        "{stored:?}"
    );
    let found = again(
        &harness,
        "second.tar",
        &full(),
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let refused = row(&found, "bad.example.org A");
    assert_eq!(refused["changes"][0]["key"], json!("import.record.refused"));
    assert_eq!(row(&found, "example.org")["action"], json!("applied"));
    let listed = harness
        .call(Who::Admin, "import.source.list", json!({}))
        .await;
    assert!(
        data(&listed)["data"][0]["warnings"]
            .as_i64()
            .is_some_and(|warnings| warnings >= 1),
        "{:?}",
        data(&listed)
    );
    harness.finish().await;
}

async fn primary_of(harness: &Harness, name: &str) -> Value {
    rows(
        harness,
        &format!(
            "SELECT p.id, p.addresses FROM dns_replica r JOIN dns_primary p ON p.id = r.primary_id \
             WHERE r.name = '{name}'"
        ),
    )
    .await[0]
        .clone()
}

#[tokio::test]
async fn a_secondary_zone_follows_new_masters_unless_it_was_moved_here_by_hand() {
    let harness = boot_run().await;
    let mut first = full();
    first
        .domains
        .push(json!([4, "two.example", "two.example", 2, "slave"]));
    first.pdns_domains.push(json!([
        5,
        "two.example",
        "SLAVE",
        "198.51.100.7,198.51.100.17"
    ]));
    planned(&harness, &first, json!(["dns", "users"])).await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let manual = harness
        .call(
            Who::Admin,
            "dns.primary.create",
            json!({ "label": "manual", "addresses": ["203.0.113.5"] }),
        )
        .await;
    let manual = data(&manual)["id"].as_str().expect("an id").to_owned();
    execute(
        &harness,
        &format!("UPDATE dns_replica SET primary_id = '{manual}' WHERE name = 'two.example'"),
    )
    .await;
    let before = object(&harness, "replica", "replica.example").await;
    let mut second = first;
    for domain in &mut second.pdns_domains {
        if domain[2] == json!("SLAVE") {
            domain[3] = json!("203.0.113.9");
        }
    }
    let found = again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    assert_eq!(row(&found, "replica.example")["action"], json!("update"));
    assert_eq!(row(&found, "two.example")["action"], json!("update"));
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    let moved = primary_of(&harness, "replica.example").await;
    assert_eq!(moved["addresses"], json!(["203.0.113.9"]), "{moved}");
    let after = object(&harness, "replica", "replica.example").await;
    assert_ne!(after["target_id"], before["target_id"]);
    assert_eq!(after["applied"]["primary"], moved["id"]);
    assert_eq!(after["applied"]["primaryCreated"], json!(true));
    assert_eq!(after["applied"]["label"], json!("203.0.113.9"));
    assert_eq!(before["applied"]["label"], json!("198.51.100.7"));
    assert_eq!(after["applied"]["masters"], json!(["203.0.113.9"]));
    assert_eq!(
        after["applied"]["abandoned"],
        json!([{ "primary": before["applied"]["primary"],
                 "label": before["applied"]["label"],
                 "masters": before["applied"]["masters"] }])
    );
    assert_eq!(
        primary_of(&harness, "two.example").await["id"],
        json!(manual)
    );
    let found = plan(&harness).await;
    assert_eq!(
        severity_of(row(&found, "two.example"), "import.replica.masters_kept"),
        "warning"
    );
    assert!(!has(
        row(&found, "replica.example"),
        "import.replica.masters_kept"
    ));
    harness.finish().await;
}

#[tokio::test]
async fn a_user_changed_at_the_source_stays_as_it_is_here() {
    let harness = boot_run().await;
    imported(&harness).await;
    let mut second = full();
    second.users[1] = json!([
        2,
        "alice",
        "off",
        20,
        "Alice Changed",
        "SECRET-passwd-alice"
    ]);
    second.users[2] = json!([3, "bob", "on", 16, "Bob Example", "SECRET-passwd-bob"]);
    let found = again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    for name in ["alice", "bob"] {
        let user = row(&found, name);
        assert_eq!(user["action"], json!("applied"), "{user}");
        assert_eq!(severity_of(user, "import.plan.user.changed"), "info");
    }
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Failed, "{detail}");
    assert_eq!(detail["error"]["key"], json!("import.error.nothing_to_run"));
    let accounts = rows(
        &harness,
        &format!(
            "SELECT external_id, kind, state FROM keel_account WHERE origin = '{ORIGIN}' \
             ORDER BY external_id"
        ),
    )
    .await;
    assert_eq!(
        accounts,
        [
            json!({ "external_id": "alice", "kind": "user", "state": "active" }),
            json!({ "external_id": "bob", "kind": "user", "state": "suspended" }),
        ]
    );
    harness.finish().await;
}

async fn source_id(harness: &Harness) -> String {
    rows(harness, "SELECT id FROM import_source").await[0]["id"]
        .as_str()
        .expect("a source")
        .to_owned()
}

#[tokio::test]
async fn a_source_deleted_and_added_again_adopts_its_users_as_they_are() {
    let harness = boot_run().await;
    imported(&harness).await;
    let principals = rows(
        &harness,
        &format!(
            "SELECT p.id, p.login, p.level, a.id AS account, a.kind FROM keel_principal p \
             JOIN keel_account a ON a.id = p.account_id WHERE p.origin = '{ORIGIN}' ORDER BY p.login"
        ),
    )
    .await;
    let source = source_id(&harness).await;
    by_hand(&harness, "import.source.delete", json!({ "ids": [source] })).await;
    let mut second = full();
    second.users[1] = json!([2, "alice", "on", 20, "Alice Example", "SECRET-passwd-alice"]);
    let found = again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let alice = row(&found, "alice");
    assert_eq!(alice["action"], json!("update"), "{alice}");
    assert!(!has(alice, "import.plan.password.new"));
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        rows(
            &harness,
            &format!(
                "SELECT p.id, p.login, p.level, a.id AS account, a.kind FROM keel_principal p \
                 JOIN keel_account a ON a.id = p.account_id WHERE p.origin = '{ORIGIN}' \
                 ORDER BY p.login"
            ),
        )
        .await,
        principals
    );
    for (name, known) in ["alice", "bob"].iter().zip(&principals) {
        let user = object(&harness, "user", name).await;
        assert_eq!(user["state"], json!("applied"), "{user}");
        assert_eq!(
            user["applied"],
            json!({ "v": 1, "account": known["account"], "accountCreated": false,
                    "principal": known["id"], "principalCreated": false })
        );
    }
    let run = detail["result"]["run"].as_str().expect("a run").to_owned();
    assert_eq!(
        count(
            &harness,
            &format!("SELECT count(*) AS count FROM import_secret WHERE run_id = '{run}'")
        )
        .await,
        0
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_login_wanted_later_is_created_with_a_password() {
    let harness = boot_run().await;
    put(&harness, "old.tar", &full().archive()).await;
    let (state, detail) = add(
        &harness,
        json!({ "name": "old.tar", "parts": ["dns", "users"], "logins": "no_login" }),
    )
    .await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let first = object(&harness, "user", "alice").await;
    let found = again(
        &harness,
        "second.tar",
        &full(),
        json!({ "parts": ["dns", "users"], "logins": "new_password" }),
    )
    .await;
    let alice = row(&found, "alice");
    assert_eq!(alice["action"], json!("update"), "{alice}");
    assert_eq!(severity_of(alice, "import.plan.password.new"), "info");
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["applied"], json!(2), "{detail}");
    let alice = object(&harness, "user", "alice").await;
    assert_eq!(alice["target_id"], first["target_id"]);
    assert_eq!(alice["applied"]["accountCreated"], json!(true));
    assert_eq!(alice["applied"]["principalCreated"], json!(true));
    let logins = rows(
        &harness,
        &format!("SELECT login FROM keel_principal WHERE origin = '{ORIGIN}' ORDER BY login"),
    )
    .await;
    assert_eq!(
        logins,
        [json!({ "login": "alice" }), json!({ "login": "bob" })]
    );
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM import_secret").await,
        2
    );
    assert_eq!(
        row(&plan(&harness).await, "alice")["action"],
        json!("applied")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_crash_between_two_updates_resumes_without_a_second_apply() {
    let dir = tempfile::tempdir().expect("a data directory");
    let first = run_builder().data_dir(dir.path()).boot().await;
    imported(&first).await;
    let mut second = full();
    without(&mut second, "www.example.org", "A");
    with(&mut second, 2, "new.example.net", "A", "198.51.100.20", 300);
    again(
        &first,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let created = events(&first, "dns.record.created").await;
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
    .expect("the job is resumed");
    let (_, detail) = ended(&resumed, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(detail["result"]["state"], json!("done"), "{detail}");
    assert_eq!(detail["result"]["applied"], json!(2), "{detail}");
    assert_eq!(events(&resumed, "dns.record.created").await, created + 1);
    assert_eq!(events(&resumed, "dns.record.deleted").await, 1);
    assert_eq!(
        zone_records(&resumed, "example.net").await,
        [
            record("@", "A", "198.51.100.10", 3600, None),
            record("new", "A", "198.51.100.20", 300, None),
        ]
    );
    let lines: Vec<String> =
        std::fs::read_to_string(keel_system::tasks::log_path(dir.path(), task))
            .expect("the log is kept")
            .lines()
            .filter_map(|line| line.split_once(' ').map(|(_, rest)| rest.to_owned()))
            .collect();
    assert_eq!(
        lines,
        ["updated zone example.net", "updated zone example.org"]
    );
    resumed.finish().await;
}

fn without_www(source: &mut Source) {
    without(source, "www.example.org", "A");
}

#[tokio::test]
async fn a_record_edited_by_hand_while_the_run_waits_for_the_zone_stays() {
    let harness = boot_run().await;
    imported(&harness).await;
    let mut second = full();
    without_www(&mut second);
    again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let hand = harness.db().begin().await.expect("a transaction");
    hand.execute_unprepared("SELECT 1 FROM dns_zone WHERE name = 'example.org' FOR UPDATE")
        .await
        .expect("the zone is held");
    hand.execute_unprepared("UPDATE dns_record SET ttl = 999 WHERE name = 'www'")
        .await
        .expect("edited by hand");
    let task = started(&harness).await;
    waiting(&harness, "minimum FROM dns_zone WHERE id = $1 FOR UPDATE").await;
    hand.commit().await.expect("the edit is committed");
    let (state, detail) = ended(&harness, task).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(
        zone_records(&harness, "example.org").await,
        [
            record("@", "MX", "mail.example.org", 3600, Some(10)),
            record("www", "A", "192.0.2.10", 999, None),
        ]
    );
    let found = plan(&harness).await;
    assert_eq!(
        row(&found, "www.example.org A")["changes"][0]["key"],
        json!("import.record.kept")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_primary_edited_by_hand_keeps_its_secondary_zone_when_the_masters_change() {
    let harness = boot_run().await;
    imported(&harness).await;
    let primary = primary_of(&harness, "replica.example").await;
    data(
        &harness
            .call(
                Who::Admin,
                "dns.primary.edit",
                json!({ "id": primary["id"], "label": "mine", "addresses": ["203.0.113.50"] }),
            )
            .await,
    );
    let mut second = full();
    for domain in &mut second.pdns_domains {
        if domain[2] == json!("SLAVE") {
            domain[3] = json!("203.0.113.9");
        }
    }
    again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let kept = primary_of(&harness, "replica.example").await;
    assert_eq!(kept["id"], primary["id"]);
    assert_eq!(kept["addresses"], json!(["203.0.113.50"]));
    assert_eq!(
        count(&harness, "SELECT count(*) AS count FROM dns_primary").await,
        1
    );
    let found = plan(&harness).await;
    assert_eq!(
        severity_of(
            row(&found, "replica.example"),
            "import.replica.masters_kept"
        ),
        "warning"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_given_to_another_account_here_is_left_alone() {
    let harness = boot_run().await;
    imported(&harness).await;
    let root = Id::ROOT_ACCOUNT;
    execute(
        &harness,
        &format!(
            "UPDATE dns_zone SET account_id = '{root}' WHERE name = 'example.org'; \
             UPDATE dns_record SET account_id = '{root}' WHERE zone_id IN \
             (SELECT id FROM dns_zone WHERE name = 'example.org')"
        ),
    )
    .await;
    let before = zone_records(&harness, "example.org").await;
    let mut second = full();
    without_www(&mut second);
    with(&mut second, 1, "new.example.org", "A", "192.0.2.20", 300);
    again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(zone_records(&harness, "example.org").await, before);
    let found = plan(&harness).await;
    let zone = row(&found, "example.org");
    assert_eq!(severity_of(zone, "import.zone.moved"), "warning", "{zone}");
    assert!(!has(zone, "import.zone.owner_kept"), "{zone}");
    harness.finish().await;
}

fn with_level(source: &mut Source, name: &str, level: i64) {
    for user in &mut source.users {
        if user[1] == json!(name) {
            user[3] = json!(level);
        }
    }
}

#[tokio::test]
async fn a_parent_that_became_an_administrator_at_the_source_keeps_its_zones_in_plan_and_run() {
    let harness = boot_run().await;
    imported(&harness).await;
    let mut second = full();
    with_level(&mut second, "alice", 29);
    with(&mut second, 1, "new.example.org", "A", "192.0.2.20", 300);
    let found = again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let zone = row(&found, "example.org");
    assert!(!has(zone, "import.plan.zone.root_owner"), "{zone}");
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let zone = row(&plan(&harness).await, "example.org").clone();
    assert!(!has(&zone, "import.zone.owner_kept"), "{zone}");
    assert!(!has(&zone, "import.plan.zone.root_owner"), "{zone}");
    assert_eq!(
        rows(
            &harness,
            "SELECT a.external_id FROM dns_zone z JOIN keel_account a ON a.id = z.account_id \
             WHERE z.name = 'example.org'"
        )
        .await,
        [json!({ "external_id": "alice" })]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_user_changed_at_the_source_keeps_its_notice_after_its_login_was_added() {
    let harness = boot_run().await;
    put(&harness, "old.tar", &full().archive()).await;
    let (state, detail) = add(
        &harness,
        json!({ "name": "old.tar", "parts": ["dns", "users"], "logins": "no_login" }),
    )
    .await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let mut second = full();
    for user in &mut second.users {
        if user[1] == json!("alice") {
            user[2] = json!("off");
        }
    }
    let found = again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"], "logins": "new_password" }),
    )
    .await;
    assert!(has(row(&found, "alice"), "import.plan.user.changed"));
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let alice = object(&harness, "user", "alice").await;
    assert_eq!(alice["applied"]["principalCreated"], json!(true));
    let found = plan(&harness).await;
    let alice = row(&found, "alice");
    assert!(has(alice, "import.plan.user.changed"), "{alice}");
    harness.finish().await;
}

#[tokio::test]
async fn a_record_the_new_archive_could_not_read_is_not_deleted() {
    let harness = boot_run().await;
    imported(&harness).await;
    let before = zone_records(&harness, "example.org").await;
    let mut second = full();
    without_www(&mut second);
    second
        .records
        .push(json!([1, "www.example.org", "A", { "x": 1 }, 3600, null, 0]));
    let found = again(
        &harness,
        "second.tar",
        &second,
        json!({ "parts": ["dns", "users"] }),
    )
    .await;
    let zone = row(&found, "example.org");
    assert!(has(zone, "import.zone.records_unreadable"), "{zone}");
    assert_eq!(
        param_of(zone, "import.plan.zone.update", "removed"),
        json!("0"),
        "{zone}"
    );
    let (state, detail) = ran(&harness).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    assert_eq!(zone_records(&harness, "example.org").await, before);
    harness.finish().await;
}
