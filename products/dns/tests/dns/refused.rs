use std::fs;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel_system::cron::api::Outcome;
use keel_testkit::{Harness, Who, tokio};

use crate::support::{
    Site, create, data, dns, eventually, rows, state_becomes, tick_ends, zone_file_has,
};

const REFUSED: &str = "refused by the test";

async fn active(harness: &Harness, name: &str) -> String {
    let id = create(harness, Who::A1, name).await;
    state_becomes(harness, &id, "active").await;
    id
}

async fn add(harness: &Harness, zone: &str, params: Value) -> String {
    let mut params = params;
    params["zone"] = json!(zone);
    let reply = harness.call(Who::A1, "dns.record.create", params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

async fn switch(harness: &Harness, verb: &str) {
    let a1 = harness.fixtures().accounts.a1;
    let func = format!("keel.account.{verb}");
    data(&harness.call(Who::Admin, &func, json!({ "id": a1 })).await);
}

async fn standing(harness: &Harness, zone: &str) -> String {
    let sql = format!(
        "SELECT state || ' ' || served || ' ' || coalesce(error, '-') FROM dns_zone \
         WHERE id = '{zone}'"
    );
    rows(harness, &sql).await.remove(0)
}

async fn suspended(harness: &Harness, site: &Site) {
    switch(harness, "suspend").await;
    eventually("the index without the zones", async || {
        site.index() == site.index_of(&[], &[])
    })
    .await;
}

fn damage(site: &Site, zone: &str) {
    let file = site.zone_file(zone);
    let text = fs::read_to_string(&file).expect("the zone file");
    fs::write(&file, format!("{text}x 3600 IN TXT \"{REFUSED}\"\n")).expect("the damaged file");
}

#[tokio::test]
async fn a_resumed_zone_the_check_refuses_keeps_its_last_file_and_the_others_apply() {
    let site = Site::new();
    let harness = dns(&site).await;
    let bad = active(&harness, "a-bad.example").await;
    let good = active(&harness, "b-good.example").await;
    let other = active(&harness, "c-good.example").await;
    suspended(&harness, &site).await;
    add(
        &harness,
        &bad,
        json!({ "type": "TXT", "name": "x", "value": REFUSED }),
    )
    .await;
    add(
        &harness,
        &good,
        json!({ "type": "A", "name": "x", "value": "192.0.2.1" }),
    )
    .await;

    switch(&harness, "resume").await;
    state_becomes(&harness, &bad, "error").await;
    for zone in [&good, &other] {
        state_becomes(&harness, zone, "active").await;
        assert_eq!(standing(&harness, zone).await, "active true -");
    }
    let refused = standing(&harness, &bad).await;
    assert!(refused.starts_with("error true "), "{refused}");
    assert!(refused.contains("a-bad.example"), "{refused}");
    assert!(!refused.contains("good.example"), "{refused}");
    zone_file_has(
        &site,
        "b-good.example",
        &["x 3600 IN A 192.0.2.1".to_owned()],
    )
    .await;
    assert!(
        !fs::read_to_string(site.zone_file("a-bad.example"))
            .expect("the last file")
            .contains(REFUSED)
    );
    assert_eq!(
        site.index(),
        site.index_of(&[], &["a-bad.example", "b-good.example", "c-good.example"])
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_refused_with_its_records_too_leaves_the_list_until_it_is_mended() {
    let site = Site::new();
    let harness = dns(&site).await;
    let bad = active(&harness, "a-bad.example").await;
    let good = active(&harness, "b-good.example").await;
    suspended(&harness, &site).await;
    let record = add(
        &harness,
        &bad,
        json!({ "type": "TXT", "name": "x", "value": REFUSED }),
    )
    .await;
    damage(&site, "a-bad.example");

    switch(&harness, "resume").await;
    state_becomes(&harness, &bad, "error").await;
    state_becomes(&harness, &good, "active").await;
    assert_eq!(standing(&harness, &good).await, "active true -");
    let refused = standing(&harness, &bad).await;
    assert!(refused.starts_with("error false "), "{refused}");
    assert!(refused.contains("a-bad.example"), "{refused}");
    assert_eq!(site.index(), site.index_of(&[], &["b-good.example"]));

    data(
        &harness
            .call(Who::A1, "dns.record.delete", json!({ "ids": [record] }))
            .await,
    );
    state_becomes(&harness, &bad, "active").await;
    assert_eq!(standing(&harness, &bad).await, "active true -");
    assert_eq!(
        site.index(),
        site.index_of(&[], &["a-bad.example", "b-good.example"])
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_error_of_a_zone_names_the_cname_an_earlier_release_let_in() {
    let site = Site::new();
    let harness = dns(&site).await;
    let zone = active(&harness, "old.example").await;
    add(
        &harness,
        &zone,
        json!({ "type": "CNAME", "name": "www", "value": "example.net" }),
    )
    .await;
    state_becomes(&harness, &zone, "active").await;
    harness
        .db()
        .execute(Statement::from_string(
            DbBackend::Postgres,
            "INSERT INTO dns_record (id, zone_id, account_id, type, name, value, ttl, created_at, updated_at) \
             SELECT '01J9R0000000000000000000R1', zone_id, account_id, 'TXT', name, '\"old\"', ttl, created_at, updated_at \
             FROM dns_record WHERE type = 'CNAME'",
        ))
        .await
        .expect("a record of an earlier release");
    add(
        &harness,
        &zone,
        json!({ "type": "TXT", "name": "x", "value": REFUSED }),
    )
    .await;
    state_becomes(&harness, &zone, "error").await;
    let refused = standing(&harness, &zone).await;
    assert!(
        refused.starts_with("error true www.old.example: CNAME and other data\n"),
        "{refused}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_damaged_file_of_a_served_zone_is_written_again_and_the_next_zone_applies() {
    let site = Site::new();
    let harness = dns(&site).await;
    let damaged = active(&harness, "a-damaged.example").await;
    let text = fs::read_to_string(site.zone_file("a-damaged.example")).expect("the zone file");
    damage(&site, "a-damaged.example");

    let next = active(&harness, "b-next.example").await;
    for zone in [&damaged, &next] {
        assert_eq!(standing(&harness, zone).await, "active true -");
    }
    assert_eq!(
        fs::read_to_string(site.zone_file("a-damaged.example")).expect("the zone file"),
        text
    );
    assert_eq!(
        site.index(),
        site.index_of(&[], &["a-damaged.example", "b-next.example"])
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_the_name_server_still_answers_for_is_never_taken_out() {
    let site = Site::new();
    let harness = dns(&site).await;
    let live = active(&harness, "a-live.example").await;
    site.named().serve("a-live.example", 1);
    add(
        &harness,
        &live,
        json!({ "type": "TXT", "name": "x", "value": REFUSED }),
    )
    .await;
    state_becomes(&harness, &live, "error").await;
    damage(&site, "a-live.example");

    let next = create(&harness, Who::A1, "b-next.example").await;
    tick_ends(&harness, Outcome::Failed).await;
    assert_eq!(standing(&harness, &next).await, "pending false -");
    assert!(standing(&harness, &live).await.starts_with("error true "));
    assert_eq!(site.index(), site.index_of(&[], &["a-live.example"]));
    harness.finish().await;
}
