use std::fs;

use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel_testkit::{Harness, Who, tokio};

use crate::replicas::{CREATE, MANUAL, replica_by_hand};
use crate::support::{LIST, Site, create, data, dns, rows, run_job, state_becomes};

const TICK: &str = "dns.secondary.tick";
const SOURCE: &str = "dns.zonefiles";

async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

async fn serial(harness: &Harness, id: &str) -> i64 {
    let sql = format!("SELECT serial::text FROM dns_zone WHERE id = '{id}'");
    rows(harness, &sql).await[0].parse().expect("a serial")
}

async fn forget_as_the_restore_does(harness: &Harness) {
    let forgotten = harness
        .registry()
        .contributions()
        .of::<BackupSource>()
        .find(|source| source.name() == SOURCE)
        .expect("the zone files source")
        .forgotten()
        .to_vec();
    assert!(!forgotten.is_empty());
    for (table, column) in forgotten {
        execute(harness, &format!("UPDATE {table} SET {column} = DEFAULT")).await;
    }
}

#[tokio::test]
async fn a_restore_onto_an_empty_bind_directory_is_published_by_the_next_tick() {
    let site = Site::new();
    let harness = dns(&site).await;
    let kept = create(&harness, Who::A1, "kept.example").await;
    let held = create(&harness, Who::A1, "held.example").await;
    state_becomes(&harness, &kept, "active").await;
    state_becomes(&harness, &held, "active").await;
    execute(
        &harness,
        &format!("UPDATE dns_zone SET suspended = true WHERE id = '{held}'"),
    )
    .await;
    let created = harness
        .call(
            Who::Admin,
            CREATE,
            json!({ "label": "hand", "addresses": [MANUAL] }),
        )
        .await;
    let source = data(&created)["id"].as_str().expect("an id").to_owned();
    replica_by_hand(&harness, &source, "hand.org").await;
    let before = serial(&harness, &kept).await;

    forget_as_the_restore_does(&harness).await;
    site.empty();
    site.check_includes();
    run_job(&harness, TICK).await;

    assert!(serial(&harness, &kept).await > before);
    assert!(site.zone_file("kept.example").exists());
    assert!(!site.zone_file("held.example").exists());
    assert!(!site.include("held.example").exists());
    let primary = site.path("named").join(format!(
        "keel-dns-primary-{}.conf",
        source.to_ascii_lowercase()
    ));
    assert!(fs::read_to_string(&primary).is_ok_and(|text| text.contains("hand.org")));
    assert_eq!(
        site.index(),
        format!(
            "acl \"{LIST}\" {{ none; }};\nprimaries \"{LIST}\" {{ }};\ninclude \"{}\";\ninclude \"{}\";\n",
            primary.display(),
            site.include("kept.example").display()
        )
    );
    assert_eq!(
        rows(
            &harness,
            "SELECT name || ' ' || state || ' ' || coalesce(error, '-') FROM dns_replica"
        )
        .await,
        ["hand.org active -"]
    );
    assert_eq!(
        rows(&harness, "SELECT coalesce(error, '-') FROM dns_primary").await,
        ["-"]
    );
    harness.finish().await;
}
