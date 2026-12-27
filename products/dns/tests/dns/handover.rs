use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel::types::{CallError, ErrorCode, TaskState};
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::support::{
    PATIENCE, Site, create, data, dns, eventually, names, rows, run_poll, state_becomes,
};

async fn hand(harness: &Harness, who: Who, ids: &[&str], account: Id) -> Reply {
    harness
        .call(
            who,
            "dns.zone.move",
            json!({ "ids": ids, "account": account }),
        )
        .await
}

fn refused(reply: &Reply) -> &CallError {
    reply
        .error()
        .unwrap_or_else(|| panic!("a refusal was expected, got {:?}", reply.data()))
}

fn refused_on_account(reply: &Reply, key: &str) {
    let error = refused(reply);
    assert_eq!(error.fields.len(), 1, "{error:?}");
    assert_eq!(error.fields[0].path, "account", "{error:?}");
    assert_eq!(error.fields[0].key.as_deref(), Some(key), "{error:?}");
}

async fn owners(harness: &Harness) -> Vec<String> {
    rows(
        harness,
        "SELECT name || ' ' || account_id FROM dns_zone ORDER BY name",
    )
    .await
}

async fn events(harness: &Harness) -> Vec<String> {
    rows(
        harness,
        "SELECT (data_json ->> 'name') || ' ' || (subject_json ->> 'accountId') FROM keel_outbox \
         WHERE type = 'dns.zone.moved' ORDER BY seq",
    )
    .await
}

async fn run(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .expect("the statement of the test");
}

fn included(site: &Site, zone: &str) -> bool {
    site.index()
        .contains(&format!("include \"{}\";", site.include(zone).display()))
}

#[tokio::test]
async fn moved_zones_go_with_their_records_and_both_accounts_are_told() {
    let site = Site::new();
    let harness = dns(&site).await;
    let (a1, a2) = (
        harness.fixtures().accounts.a1,
        harness.fixtures().accounts.a2,
    );
    let first = create(&harness, Who::A1, "first.example").await;
    let nested = create(&harness, Who::A1, "www.first.example").await;
    let own = create(&harness, Who::A2, "own.example").await;
    for zone in [&first, &nested] {
        data(
            &harness
                .call(
                    Who::A1,
                    "dns.record.create",
                    json!({ "zone": zone, "name": "@", "type": "A", "value": "192.0.2.1" }),
                )
                .await,
        );
    }
    for zone in [&first, &nested, &own] {
        state_becomes(&harness, zone, "active").await;
    }
    let state =
        "SELECT concat_ws(' ', name, serial, state, served, suspended) FROM dns_zone ORDER BY name";
    let before = rows(&harness, state).await;
    let applied = site.read("named-checkconf.calls");

    let reply = hand(&harness, Who::Reseller, &[&first, &nested, &own], a2).await;
    assert_eq!(data(&reply), &json!({ "moved": 2 }));

    assert_eq!(
        owners(&harness).await,
        [
            format!("first.example {a2}"),
            format!("own.example {a2}"),
            format!("www.first.example {a2}"),
        ]
    );
    assert_eq!(rows(&harness, state).await, before);
    assert_eq!(site.read("named-checkconf.calls"), applied);
    for (function, params) in [
        ("dns.zone.list", json!({})),
        ("dns.record.list", json!({ "scope": { "zone_id": first } })),
    ] {
        let old = harness.call(Who::A1, function, params.clone()).await;
        assert!(names(&old).is_empty(), "{function}");
        let new = harness.call(Who::A2, function, params).await;
        assert!(!names(&new).is_empty(), "{function}");
    }
    assert_eq!(
        rows(&harness, "SELECT DISTINCT account_id FROM dns_record").await,
        [a2.to_string()]
    );
    let mut told = events(&harness).await;
    told.sort();
    let mut wanted = Vec::new();
    for zone in ["first.example", "www.first.example"] {
        for account in [a1, a2] {
            wanted.push(format!("{zone} {account}"));
        }
    }
    wanted.sort();
    assert_eq!(told, wanted);
    assert_eq!(
        rows(
            &harness,
            "SELECT DISTINCT k FROM keel_outbox, jsonb_object_keys(data_json) k \
             WHERE type = 'dns.zone.moved' ORDER BY k"
        )
        .await,
        ["id", "name", "serial"]
    );

    let again = hand(&harness, Who::Reseller, &[&first], a2).await;
    assert_eq!(data(&again), &json!({ "moved": 0 }));
    assert_eq!(events(&harness).await.len(), 4);
    harness.finish().await;
}

#[tokio::test]
async fn a_reseller_moves_neither_out_of_nor_into_an_account_outside_its_branch() {
    let site = Site::new();
    let harness = dns(&site).await;
    let accounts = harness.fixtures().accounts.clone();
    let mine = create(&harness, Who::A1, "mine.example").await;
    let foreign = create(&harness, Who::Unrelated, "foreign.example").await;
    let before = owners(&harness).await;

    let outside = hand(&harness, Who::Reseller, &[&mine], accounts.unrelated).await;
    refused_on_account(&outside, "keel.error.account_not_found");
    let taken = hand(&harness, Who::Reseller, &[&mine, &foreign], accounts.a2).await;
    assert_eq!(refused(&taken).code, ErrorCode::NotFound);
    let unknown = Id::generate().to_string();
    let missing = hand(&harness, Who::Reseller, &[&mine, &unknown], accounts.a2).await;
    let answer = |reply: &Reply| {
        let error = refused(reply).clone();
        (error.code, error.key, error.params, error.fields)
    };
    assert_eq!(answer(&missing), answer(&taken));
    let user = hand(&harness, Who::A1, &[&mine], accounts.a1).await;
    assert_eq!(refused(&user).code, ErrorCode::Forbidden);
    assert_eq!(owners(&harness).await, before);
    assert!(events(&harness).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_inside_a_zone_left_behind_is_not_moved_by_a_reseller() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a2 = harness.fixtures().accounts.a2;
    create(&harness, Who::A1, "parent.example").await;
    let child = create(&harness, Who::A1, "www.parent.example").await;

    let refused = hand(&harness, Who::Reseller, &[&child], a2).await;
    refused_on_account(&refused, "dns.zone.error.inside_foreign_zone");
    let admitted = hand(&harness, Who::Admin, &[&child], a2).await;
    assert_eq!(data(&admitted), &json!({ "moved": 1 }));
    harness.finish().await;
}

#[tokio::test]
async fn a_batch_over_the_limit_of_the_new_account_moves_nothing() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a2 = harness.fixtures().accounts.a2;
    let first = create(&harness, Who::A1, "first.example").await;
    let second = create(&harness, Who::A1, "second.example").await;
    create(&harness, Who::A2, "own.example").await;
    run(
        &harness,
        &format!("INSERT INTO keel_limit (account_id, key, value) VALUES ('{a2}', 'dns.zones', '2'::jsonb)"),
    )
    .await;
    let before = owners(&harness).await;

    let over = hand(&harness, Who::Admin, &[&first, &second], a2).await;
    refused_on_account(&over, "keel.error.limit_exceeded");
    assert_eq!(refused(&over).fields[0].params["max"], json!(2));
    assert_eq!(owners(&harness).await, before);
    let fits = hand(&harness, Who::Admin, &[&first], a2).await;
    assert_eq!(data(&fits), &json!({ "moved": 1 }));
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_goes_off_with_a_suspended_account_and_comes_back_with_an_active_one() {
    let site = Site::new();
    let harness = dns(&site).await;
    let (a1, a2) = (
        harness.fixtures().accounts.a1,
        harness.fixtures().accounts.a2,
    );
    let zone = create(&harness, Who::A1, "first.example").await;
    state_becomes(&harness, &zone, "active").await;
    data(
        &harness
            .call(Who::Admin, "keel.account.suspend", json!({ "id": a2 }))
            .await,
    );
    let suspended = format!("SELECT suspended::text FROM dns_zone WHERE id = '{zone}'");

    data(&hand(&harness, Who::Admin, &[&zone], a2).await);
    assert_eq!(rows(&harness, &suspended).await, ["true"]);
    eventually("the zone leaves the index", async || {
        !included(&site, "first.example")
    })
    .await;

    data(&hand(&harness, Who::Admin, &[&zone], a1).await);
    assert_eq!(rows(&harness, &suspended).await, ["false"]);
    eventually("the zone is back in the index", async || {
        included(&site, "first.example")
    })
    .await;
    state_becomes(&harness, &zone, "active").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_template_the_new_account_cannot_see_is_forgotten() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a2 = harness.fixtures().accounts.a2;
    let own = harness
        .call(
            Who::A1,
            "dns.template.create",
            json!({ "name": "Own", "records": [] }),
        )
        .await;
    let platform = harness
        .call(Who::A1, "dns.template.list", json!({ "search": "Empty" }))
        .await;
    let platform = &data(&platform)["data"][0]["id"];
    let mut zones = Vec::new();
    for (name, template) in [
        ("own.example", &data(&own)["id"]),
        ("platform.example", platform),
    ] {
        let zone = harness
            .call(
                Who::A1,
                "dns.zone.create",
                json!({ "name": name, "template": template }),
            )
            .await;
        zones.push(data(&zone)["id"].as_str().expect("an id").to_owned());
    }

    data(&hand(&harness, Who::Reseller, &[&zones[0], &zones[1]], a2).await);
    assert_eq!(
        rows(
            &harness,
            "SELECT coalesce(template, '-') FROM dns_zone ORDER BY name"
        )
        .await,
        ["-", platform.as_str().expect("an id")]
    );
    harness.finish().await;
}

async fn given_away_meanwhile<T>(
    harness: &Harness,
    zone: &str,
    account: Id,
    waiting: impl Future<Output = T>,
) -> T {
    let other = harness.db().begin().await.expect("a transaction");
    other
        .execute_unprepared(&format!(
            "SELECT pg_advisory_xact_lock(hashtextextended('dns_zone:' || account_id, 0)) \
             FROM dns_zone WHERE id = '{zone}'; \
             UPDATE dns_zone SET account_id = '{account}' WHERE id = '{zone}'"
        ))
        .await
        .expect("the other move");
    let (reply, ()) = tokio::join!(waiting, async {
        eventually("the call waits for the other move", async || {
            rows(
                harness,
                "SELECT count(*)::text FROM pg_stat_activity WHERE datname = current_database() \
                 AND wait_event_type = 'Lock' AND query LIKE '%dns_zone%'",
            )
            .await
                == ["1"]
        })
        .await;
        other.commit().await.expect("the other move commits");
    });
    reply
}

#[tokio::test]
async fn a_zone_that_changes_hands_while_the_move_waits_is_a_conflict() {
    let site = Site::new();
    let harness = dns(&site).await;
    let accounts = harness.fixtures().accounts.clone();
    let zone = create(&harness, Who::A1, "first.example").await;
    state_becomes(&harness, &zone, "active").await;

    let ids = [zone.as_str()];
    let waiting = hand(&harness, Who::Reseller, &ids, accounts.a2);
    let reply = given_away_meanwhile(&harness, &zone, accounts.unrelated, waiting).await;
    let error = refused(&reply);
    assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
    assert_eq!(error.key, "dns.zone.error.changed");
    assert_eq!(
        owners(&harness).await,
        [format!("first.example {}", accounts.unrelated)]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_that_changes_hands_while_its_edit_waits_is_not_edited() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a2 = harness.fixtures().accounts.a2;
    let zone = create(&harness, Who::A1, "first.example").await;
    state_becomes(&harness, &zone, "active").await;
    let state = "SELECT concat_ws(' ', serial, refresh, state) FROM dns_zone";
    let before = rows(&harness, state).await;

    let waiting = harness.call(
        Who::A1,
        "dns.zone.edit",
        json!({ "id": zone, "refresh": 7200, "retry": 1800, "expire": 1209600, "minimum": 300 }),
    );
    let reply = given_away_meanwhile(&harness, &zone, a2, waiting).await;
    assert_eq!(refused(&reply).code, ErrorCode::NotFound);
    assert_eq!(rows(&harness, state).await, before);
    harness.finish().await;
}

#[tokio::test]
async fn a_batch_with_a_zone_that_changes_hands_while_its_delete_waits_deletes_nothing() {
    let site = Site::new();
    let harness = dns(&site).await;
    let (a1, a2) = (
        harness.fixtures().accounts.a1,
        harness.fixtures().accounts.a2,
    );
    let kept = create(&harness, Who::A1, "kept.example").await;
    let given = create(&harness, Who::A1, "given.example").await;
    for zone in [&kept, &given] {
        state_becomes(&harness, zone, "active").await;
    }

    let waiting = harness.call(Who::A1, "dns.zone.delete", json!({ "ids": [kept, given] }));
    let reply = given_away_meanwhile(&harness, &given, a2, waiting).await;
    assert_eq!(refused(&reply).code, ErrorCode::NotFound);
    assert_eq!(
        owners(&harness).await,
        [format!("given.example {a2}"), format!("kept.example {a1}")]
    );
    assert!(site.zone_file("kept.example").exists());
    assert!(site.zone_file("given.example").exists());
    harness.finish().await;
}

#[tokio::test]
async fn deleting_the_old_account_waits_for_the_move_and_leaves_the_moved_zone() {
    let site = Site::new();
    let harness = dns(&site).await;
    let (a1, a2) = (
        harness.fixtures().accounts.a1,
        harness.fixtures().accounts.a2,
    );
    let kept = create(&harness, Who::A1, "kept.example").await;
    let given = create(&harness, Who::A1, "given.example").await;
    for zone in [&kept, &given] {
        state_becomes(&harness, zone, "active").await;
    }

    let deleting = async {
        let queued = harness
            .call(Who::Reseller, "keel.account.delete", json!({ "id": a1 }))
            .await;
        let task: Id = data(&queued)["task"]["id"]
            .as_str()
            .and_then(|id| id.parse().ok())
            .expect("the task id");
        let drain = harness
            .registry()
            .services()
            .get::<Drain>()
            .expect("the tasks module provides the drain");
        let state = tokio::time::timeout(PATIENCE, drain.wait(task))
            .await
            .expect("the job ends in time")
            .expect("the state is read");
        assert_eq!(state, TaskState::Done);
        harness
            .call(Who::Reseller, "task.get", json!({ "id": task }))
            .await
    };
    let detail = given_away_meanwhile(&harness, &given, a2, deleting).await;
    let log = data(&detail)["logTail"].to_string();
    assert!(
        log.contains(&format!("dropped 1 zone(s) of account {a1}")),
        "{log}"
    );
    assert_eq!(owners(&harness).await, [format!("given.example {a2}")]);
    eventually("the files of the dropped zone are removed", async || {
        !site.zone_file("kept.example").exists() && !site.include("kept.example").exists()
    })
    .await;
    assert!(site.zone_file("given.example").exists());
    assert!(site.include("given.example").exists());
    assert_eq!(site.index(), site.index_of(&[], &["given.example"]));
    harness.finish().await;
}

#[tokio::test]
async fn the_problem_of_a_failed_zone_follows_it_to_the_new_account() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a2 = harness.fixtures().accounts.a2;
    site.fail_checks(true);
    let zone = create(&harness, Who::A1, "broken.example").await;
    state_becomes(&harness, &zone, "error").await;
    let problems = async |who: Who| {
        let listed = harness.call(who, "notify.problem.list", json!({})).await;
        data(&listed)["data"]
            .as_array()
            .expect("a page")
            .iter()
            .map(|row| row["subject"].as_str().expect("a subject").to_owned())
            .collect::<Vec<_>>()
    };
    run_poll(&harness).await;
    assert_eq!(problems(Who::A1).await, [zone.as_str()]);

    data(&hand(&harness, Who::Reseller, &[&zone], a2).await);
    run_poll(&harness).await;
    assert!(problems(Who::A1).await.is_empty());
    assert_eq!(problems(Who::A2).await, [zone.as_str()]);
    harness.finish().await;
}
