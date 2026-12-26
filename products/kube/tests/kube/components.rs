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
    assert!(refused(&harness, "kube.chart.list").await);
    harness.finish().await;
}

#[tokio::test]
async fn nothing_of_a_cluster_is_answered_when_the_clusters_are_turned_off() {
    let harness = seeded().await;
    turn_off(&harness, "kube.cluster").await;

    let functions: Vec<String> = harness
        .registry()
        .functions()
        .filter(|function| !function.def().is_internal())
        .map(|function| function.name().to_owned())
        .filter(|name| name.starts_with("kube."))
        .filter(|name| {
            !["kube.release.", "kube.chart."]
                .iter()
                .any(|own| name.starts_with(own))
        })
        .collect();
    for expected in [
        "kube.autoscaling.overview",
        "kube.cluster.rights",
        "kube.config_map.list",
        "kube.cron_job.list",
        "kube.custom.list",
        "kube.definition.list",
        "kube.deployment.list",
        "kube.event.list",
        "kube.flux.overview",
        "kube.flux_source.list",
        "kube.ingress.list",
        "kube.namespace.list",
        "kube.namespace.options",
        "kube.node.list",
        "kube.object.delete",
        "kube.object.delete.preview",
        "kube.object.get",
        "kube.object.yaml",
        "kube.object.yaml.apply",
        "kube.object.yaml.check",
        "kube.pending_pod.list",
        "kube.pod.list",
        "kube.pod.log",
        "kube.pod.terminal",
        "kube.secret.get",
        "kube.secret.list",
        "kube.secret.reveal",
        "kube.service.list",
        "kube.stateful_set.list",
    ] {
        assert!(functions.iter().any(|name| name == expected), "{expected}");
    }
    for function in functions {
        let reply = harness.call(Who::Admin, &function, json!({})).await;
        let key = reply.error().map(|error| error.key.as_str());
        assert_eq!(key, Some("keel.error.component_off"), "{function}");
    }
    harness.finish().await;
}
