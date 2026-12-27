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

    let functions: Vec<(String, bool)> = harness
        .registry()
        .functions()
        .filter(|function| !function.def().is_internal())
        .map(|function| (function.name().to_owned(), function.def().is_pipe()))
        .filter(|(name, _)| name.starts_with("kube."))
        .filter(|(name, _)| {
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
        "kube.custom.options",
        "kube.definition.list",
        "kube.deployment.list",
        "kube.event.list",
        "kube.flux.overview",
        "kube.flux_source.list",
        "kube.ingress.list",
        "kube.namespace.list",
        "kube.namespace.options",
        "kube.node.list",
        "kube.object.create",
        "kube.object.create.check",
        "kube.object.create.start",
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
        assert!(
            functions.iter().any(|(name, _)| name == expected),
            "{expected}"
        );
    }
    let off = "keel.error.component_off";
    let http = harness.http().await;
    for (function, is_pipe) in functions {
        if is_pipe {
            let path = format!("/api/v1/call/{function}");
            let told = http.post(Who::Admin, &path, &json!({})).await.json();
            assert_eq!(told["error"]["key"], json!(off), "{function}: {told}");
            assert_eq!(told["data"], Value::Null, "{function}: {told}");
            continue;
        }
        let reply = harness.call(Who::Admin, &function, json!({})).await;
        let key = reply.error().map(|error| error.key.as_str());
        assert_eq!(key, Some(off), "{function}");
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
