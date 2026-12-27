use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel_testkit::{Harness, tokio};

use crate::support::{boot, execute, seeded};

const TABLES: [&str; 6] = [
    "kube_cluster",
    "kube_workload",
    "kube_cluster_load",
    "kube_release",
    "kube_chart_repository",
    "kube_chart",
];

async fn there(harness: &Harness, table: &str) -> bool {
    harness
        .db()
        .execute_unprepared(&format!("SELECT 1 FROM {table}"))
        .await
        .is_ok()
}

#[tokio::test]
async fn the_tables_go_down_and_come_up_again() {
    let harness = boot().await;
    let ledger = |module: &ModuleDef| module.migrations.expect("the module has migrations");
    let clusters = ledger(&keel_kube_clusters::MODULE);
    let releases = ledger(&keel_kube_releases::MODULE);
    let charts = ledger(&keel_kube_chart_store::MODULE);

    charts.revert(harness.db(), 1).await.expect("charts down");
    releases
        .revert(harness.db(), 2)
        .await
        .expect("releases down");
    clusters
        .revert(harness.db(), 6)
        .await
        .expect("clusters down");
    for table in TABLES {
        assert!(!there(&harness, table).await, "{table}");
    }

    clusters.apply(harness.db()).await.expect("clusters up");
    releases.apply(harness.db()).await.expect("releases up");
    charts.apply(harness.db()).await.expect("charts up");
    for table in TABLES {
        assert!(there(&harness, table).await, "{table}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_cluster_connected_before_the_switch_of_the_terminal_has_it_off() {
    let harness = seeded().await;
    execute(&harness, "UPDATE kube_cluster SET terminal = true").await;
    let clusters = keel_kube_clusters::MODULE
        .migrations
        .expect("the module has migrations");
    let switches = "SELECT terminal::text FROM kube_cluster";

    clusters.revert(harness.db(), 1).await.expect("down");
    assert!(harness.db().execute_unprepared(switches).await.is_err());

    clusters.apply(harness.db()).await.expect("up");
    let found = harness.database().rows(switches).await;
    assert_eq!(found, ["false", "false"]);
    harness.finish().await;
}
