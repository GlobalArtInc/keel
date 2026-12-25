use keel::prelude::*;
use keel_testkit::{Harness, Who, tokio};

use crate::support::{data, seeded};

async fn turn_off(harness: &Harness, id: &str) {
    data(
        &harness
            .call(Who::Admin, "keel.component.off", json!({ "ids": [id] }))
            .await,
    );
}

async fn refused(harness: &Harness, function: &str) -> bool {
    harness
        .call(Who::Admin, function, json!({}))
        .await
        .error()
        .is_some()
}

#[tokio::test]
async fn a_turned_off_part_closes_its_lists_and_releases_go_with_the_clusters() {
    let harness = seeded().await;

    turn_off(&harness, "kube.release").await;
    assert!(refused(&harness, "kube.release.list").await);
    assert!(!refused(&harness, "kube.cluster.list").await);
    assert!(!refused(&harness, "kube.workload.list").await);

    turn_off(&harness, "kube.cluster").await;
    assert!(refused(&harness, "kube.cluster.list").await);
    assert!(refused(&harness, "kube.workload.list").await);
    assert!(refused(&harness, "kube.release.list").await);
    harness.finish().await;
}
