use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel_testkit::{Harness, tokio};

use crate::support::boot;

const TABLES: [&str; 4] = [
    "kube_cluster",
    "kube_workload",
    "kube_cluster_load",
    "kube_release",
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

    releases
        .revert(harness.db(), 1)
        .await
        .expect("releases down");
    clusters
        .revert(harness.db(), 5)
        .await
        .expect("clusters down");
    for table in TABLES {
        assert!(!there(&harness, table).await, "{table}");
    }

    clusters.apply(harness.db()).await.expect("clusters up");
    releases.apply(harness.db()).await.expect("releases up");
    for table in TABLES {
        assert!(there(&harness, table).await, "{table}");
    }
    harness.finish().await;
}
