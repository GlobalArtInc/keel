use keel::prelude::*;
use keel_testkit::{Harness, Who, tokio};

use crate::support::{PRODUCTION, STAGING, data, execute, names, rows, seeded};

const RELEASES: &str = "kube/resources/helm/releases";
const ENTRIES: &[[&str; 2]] = &[
    ["kube/resources/overview", "kube.cluster.overview"],
    ["kube/resources/nodes", "kube.node.list"],
    ["kube/resources/namespaces", "kube.namespace.list"],
    ["kube/resources/events", "kube.event.list"],
    ["kube/resources/workloads/all", "kube.workload.list"],
    ["kube/resources/workloads/pods", "kube.pod.list"],
    [
        "kube/resources/workloads/deployments",
        "kube.deployment.list",
    ],
    [
        "kube/resources/workloads/daemon-sets",
        "kube.daemon_set.list",
    ],
    [
        "kube/resources/workloads/stateful-sets",
        "kube.stateful_set.list",
    ],
    [
        "kube/resources/workloads/replica-sets",
        "kube.replica_set.list",
    ],
    [
        "kube/resources/workloads/replication-controllers",
        "kube.replication_controller.list",
    ],
    ["kube/resources/workloads/jobs", "kube.job.list"],
    ["kube/resources/workloads/cron-jobs", "kube.cron_job.list"],
    ["kube/resources/config/config-maps", "kube.config_map.list"],
    ["kube/resources/config/secrets", "kube.secret.list"],
    ["kube/resources/config/quotas", "kube.quota.list"],
    ["kube/resources/config/limits", "kube.limit_range.list"],
    ["kube/resources/config/autoscalers", "kube.autoscaler.list"],
    [
        "kube/resources/config/vertical-autoscalers",
        "kube.vertical_autoscaler.list",
    ],
    [
        "kube/resources/config/disruption-budgets",
        "kube.disruption_budget.list",
    ],
    [
        "kube/resources/config/priority-classes",
        "kube.priority_class.list",
    ],
    [
        "kube/resources/config/runtime-classes",
        "kube.runtime_class.list",
    ],
    ["kube/resources/config/leases", "kube.lease.list"],
    [
        "kube/resources/config/mutating-webhooks",
        "kube.mutating_webhook.list",
    ],
    [
        "kube/resources/config/validating-webhooks",
        "kube.validating_webhook.list",
    ],
    [
        "kube/resources/config/admission-policies",
        "kube.admission_policy.list",
    ],
    [
        "kube/resources/autoscaling/overview",
        "kube.autoscaling.overview",
    ],
    [
        "kube/resources/autoscaling/pending-pods",
        "kube.pending_pod.list",
    ],
    [
        "kube/resources/autoscaling/scaled-objects",
        "kube.scaled_object.list",
    ],
    [
        "kube/resources/autoscaling/scaled-jobs",
        "kube.scaled_job.list",
    ],
    [
        "kube/resources/autoscaling/trigger-authentications",
        "kube.trigger_authentication.list",
    ],
    ["kube/resources/network/services", "kube.service.list"],
    [
        "kube/resources/network/endpoint-slices",
        "kube.endpoint.list",
    ],
    ["kube/resources/network/endpoints", "kube.endpoints.list"],
    ["kube/resources/network/ingresses", "kube.ingress.list"],
    [
        "kube/resources/network/ingress-classes",
        "kube.ingress_class.list",
    ],
    [
        "kube/resources/network/policies",
        "kube.network_policy.list",
    ],
    ["kube/resources/gateway/classes", "kube.gateway_class.list"],
    ["kube/resources/gateway/gateways", "kube.gateway.list"],
    ["kube/resources/gateway/http-routes", "kube.http_route.list"],
    ["kube/resources/gateway/grpc-routes", "kube.grpc_route.list"],
    ["kube/resources/gateway/tls-routes", "kube.tls_route.list"],
    ["kube/resources/gateway/tcp-routes", "kube.tcp_route.list"],
    ["kube/resources/gateway/udp-routes", "kube.udp_route.list"],
    [
        "kube/resources/gateway/listener-sets",
        "kube.listener_set.list",
    ],
    [
        "kube/resources/gateway/backend-tls-policies",
        "kube.backend_tls_policy.list",
    ],
    [
        "kube/resources/gateway/reference-grants",
        "kube.reference_grant.list",
    ],
    [
        "kube/resources/storage/volume-claims",
        "kube.volume_claim.list",
    ],
    ["kube/resources/storage/volumes", "kube.volume.list"],
    [
        "kube/resources/storage/storage-classes",
        "kube.storage_class.list",
    ],
    [
        "kube/resources/devices/resource-claims",
        "kube.resource_claim.list",
    ],
    [
        "kube/resources/devices/resource-claim-templates",
        "kube.resource_claim_template.list",
    ],
    [
        "kube/resources/devices/device-classes",
        "kube.device_class.list",
    ],
    [
        "kube/resources/devices/resource-slices",
        "kube.resource_slice.list",
    ],
    [RELEASES, "kube.release.list"],
    ["kube/resources/helm/charts", "kube.chart.list"],
    [
        "kube/resources/helm/repositories",
        "kube.chart.repository.list",
    ],
    ["kube/resources/flux/overview", "kube.flux.overview"],
    [
        "kube/resources/flux/kustomizations",
        "kube.kustomization.list",
    ],
    [
        "kube/resources/flux/helm-releases",
        "kube.helm_release.list",
    ],
    ["kube/resources/flux/sources", "kube.flux_source.list"],
    [
        "kube/resources/flux/image-automation",
        "kube.image_automation.list",
    ],
    [
        "kube/resources/flux/notifications",
        "kube.notification.list",
    ],
    [
        "kube/resources/access/service-accounts",
        "kube.service_account.list",
    ],
    ["kube/resources/access/roles", "kube.role.list"],
    [
        "kube/resources/access/cluster-roles",
        "kube.cluster_role.list",
    ],
    [
        "kube/resources/access/role-bindings",
        "kube.role_binding.list",
    ],
    [
        "kube/resources/access/cluster-role-bindings",
        "kube.cluster_role_binding.list",
    ],
    ["kube/resources/custom/definitions", "kube.definition.list"],
];

async fn choices(harness: &Harness) -> Vec<Value> {
    let reply = harness
        .call(Who::Admin, "kube.cluster.options", json!({}))
        .await;
    data(&reply)["data"]
        .as_array()
        .expect("the choices")
        .clone()
}

#[tokio::test]
async fn a_choice_of_a_cluster_says_how_it_is() {
    let harness = seeded().await;
    for (change, hint, tone) in [
        ("nodes = 20", Some("20 nodes"), "success"),
        ("nodes = 1", Some("1 node"), "success"),
        ("nodes = NULL", None, "success"),
        ("problems = 1", Some("1 problem"), "warning"),
        ("problems = 3", Some("3 problems"), "warning"),
        ("state = 'silent'", Some("not answering"), "warning"),
        ("state = 'refused'", Some("refused"), "danger"),
        ("state = 'error'", Some("error"), "danger"),
        ("state = 'new'", Some("new"), "neutral"),
    ] {
        execute(
            &harness,
            &format!("UPDATE kube_cluster SET {change} WHERE id = '{PRODUCTION}'"),
        )
        .await;
        let choice = &choices(&harness).await[0];
        assert_eq!(choice["hint"], json!(hint), "{change}");
        assert_eq!(choice["tone"], json!(tone), "{change}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_cluster_without_the_right_to_secrets_has_no_releases_in_its_menu() {
    let harness = seeded().await;
    execute(
        &harness,
        &format!("UPDATE kube_cluster SET secrets = true WHERE id = '{PRODUCTION}'"),
    )
    .await;

    let choices = choices(&harness).await;

    assert_eq!(choices[0]["absent"], Value::Null);
    assert_eq!(choices[1]["absent"], json!([RELEASES]));
    harness.finish().await;
}

#[tokio::test]
async fn what_a_cluster_does_not_have_is_not_in_its_menu_and_the_unknown_is() {
    let harness = seeded().await;
    let ingresses = json!("kube/resources/network/ingresses");
    execute(
        &harness,
        "UPDATE kube_cluster SET kinds = '[\"config_map\", \"pod\", \"service\"]'",
    )
    .await;
    execute(
        &harness,
        &format!("UPDATE kube_cluster SET secrets = true WHERE id = '{PRODUCTION}'"),
    )
    .await;

    let known = choices(&harness).await;
    for (choice, has_releases) in [(&known[0], true), (&known[1], false)] {
        let absent = choice["absent"].as_array().expect("the hidden paths");
        assert!(absent.contains(&ingresses), "{absent:?}");
        assert_eq!(!absent.contains(&json!(RELEASES)), has_releases);
        for shown in [
            "kube/resources/workloads",
            "kube/resources/workloads/pods",
            "kube/resources/network",
            "kube/resources/network/services",
        ] {
            assert!(!absent.contains(&json!(shown)), "{absent:?}");
        }
    }

    execute(&harness, "UPDATE kube_cluster SET kinds = NULL").await;
    let unknown = choices(&harness).await;
    assert_eq!(unknown[0]["absent"], Value::Null);
    assert_eq!(unknown[1]["absent"], json!([RELEASES]));
    harness.finish().await;
}

#[tokio::test]
async fn the_lists_keep_to_the_chosen_cluster_and_a_crooked_one_holds_nothing() {
    let harness = seeded().await;
    let chosen = |cluster: Value| json!({ "scope": { "cluster": cluster } });
    for (cluster, workloads, releases) in [
        (json!(PRODUCTION), vec!["checkout"], vec!["traefik"]),
        (json!(STAGING), vec!["collector"], vec![]),
        (json!("0000000000000000000000000Z"), vec![], vec![]),
        (json!("' OR true --"), vec![], vec![]),
        (json!(7), vec![], vec![]),
    ] {
        let found = rows(&harness, "kube.workload.list", chosen(cluster.clone())).await;
        assert_eq!(names(&found), workloads, "{cluster}");
        let found = rows(&harness, "kube.release.list", chosen(cluster.clone())).await;
        assert_eq!(names(&found), releases, "{cluster}");
    }
    for (function, cluster, namespaces) in [
        ("kube.workload.namespaces", STAGING, vec!["default"]),
        ("kube.release.namespaces", PRODUCTION, vec!["ingress"]),
        ("kube.release.namespaces", STAGING, vec![]),
    ] {
        let reply = harness
            .call(Who::Admin, function, chosen(json!(cluster)))
            .await;
        let found: Vec<&Value> = data(&reply)["data"]
            .as_array()
            .expect("the choices")
            .iter()
            .map(|choice| &choice["value"])
            .collect();
        assert_eq!(found, namespaces, "{function} {cluster}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_notes_of_the_releases_speak_of_the_chosen_cluster_only() {
    let harness = seeded().await;
    let chosen = json!({ "scope": { "cluster": PRODUCTION } });
    for (params, noted) in [
        (json!({}), true),
        (json!({ "scope": { "cluster": PRODUCTION } }), true),
        (json!({ "scope": { "cluster": STAGING } }), false),
    ] {
        let reply = harness
            .call(Who::Admin, "kube.release.list", params.clone())
            .await;
        let notes = data(&reply)["notes"].to_string();
        assert_eq!(notes.contains("production"), noted, "{params} {notes}");
    }
    execute(&harness, "DELETE FROM kube_release").await;
    let reply = harness
        .call(Who::Admin, "kube.release.list", json!({}))
        .await;
    let page = data(&reply);
    assert_eq!(page["notice"], Value::Null, "no cluster is chosen");
    assert!(page["notes"].to_string().contains("production"), "{page}");
    let reply = harness.call(Who::Admin, "kube.release.list", chosen).await;
    let page = data(&reply);
    assert_eq!(page["notes"], Value::Null);
    assert_eq!(
        (
            &page["notice"]["open"]["screen"],
            &page["notice"]["open"]["params"]
        ),
        (&json!("kube.cluster.edit"), &json!({ "id": PRODUCTION }))
    );
    harness.finish().await;
}

#[tokio::test]
async fn boot_gives_the_section_its_switcher_and_scoped_entries_in_branches() {
    let harness = seeded().await;
    let http = harness.http().await;

    let boot = http.get(Who::Admin, "/api/v1/boot").await;

    assert_eq!(boot.status, 200, "{}", boot.body);
    let boot = boot.json();
    let section = boot["menu"]
        .as_array()
        .expect("the groups")
        .iter()
        .flat_map(|group| group["items"].as_array().expect("the items"))
        .find(|item| item["path"] == json!("kube/resources"))
        .expect("the section");
    assert_eq!(
        section["switcher"],
        json!({
            "label": "kube.menu.cluster",
            "func": "kube.cluster.options",
            "param": "cluster",
            "narrow": {
                "label": "kube.menu.namespaces",
                "func": "kube.namespace.options",
                "param": "namespaces",
                "also": ["kube.custom.list"],
            },
            "all": { "func": "kube.cluster.list", "label": "kube.menu.all_clusters" },
            "edit": { "func": "kube.cluster.edit", "label": "kube.menu.edit_cluster" },
            "create": { "func": "kube.cluster.create", "label": "kube.menu.connect_cluster" },
        })
    );
    let children = |item: &Value| item["children"].as_array().cloned().unwrap_or_default();
    let grown: Vec<[Value; 2]> = children(section)
        .iter()
        .filter(|child| !child["growth"].is_null())
        .map(|child| [child["path"].clone(), child["growth"].clone()])
        .collect();
    assert_eq!(
        json!(grown),
        json!([["kube/resources/custom", {
            "func": "kube.custom.options",
            "to": "kube.custom.list",
            "param": "kind",
            "narrowed": true,
        }]])
    );
    let mut branches = Vec::new();
    let mut entries = Vec::new();
    for child in children(section) {
        let inside = children(&child);
        if inside.is_empty() {
            entries.push(child);
        } else {
            branches.push([child["path"].clone(), child["icon"].clone()]);
            entries.extend(inside);
        }
    }
    assert_eq!(
        json!(branches),
        json!([
            ["kube/resources/workloads", "boxes"],
            ["kube/resources/config", "sliders-horizontal"],
            ["kube/resources/autoscaling", "chevrons-up-down"],
            ["kube/resources/network", "network"],
            ["kube/resources/gateway", "globe"],
            ["kube/resources/storage", "hard-drive"],
            ["kube/resources/devices", "cpu"],
            ["kube/resources/helm", "package"],
            ["kube/resources/flux", "git-branch"],
            ["kube/resources/access", "shield"],
            ["kube/resources/custom", "puzzle"],
        ])
    );
    assert!(entries.iter().all(|entry| entry["scoped"] == json!(true)));
    for (function, is_narrowed) in [
        ("kube.pod.list", true),
        ("kube.event.list", true),
        ("kube.workload.list", true),
        ("kube.trigger_authentication.list", true),
        ("kube.cluster.overview", true),
        ("kube.flux.overview", true),
        ("kube.autoscaling.overview", true),
        ("kube.pending_pod.list", true),
        ("kube.release.list", true),
        ("kube.chart.list", true),
        ("kube.chart.repository.list", false),
        ("kube.node.list", false),
        ("kube.namespace.list", false),
        ("kube.cluster_role.list", false),
        ("kube.definition.list", false),
    ] {
        let entry = entries
            .iter()
            .find(|entry| entry["func"] == json!(function))
            .expect("the entry");
        assert_eq!(entry["narrowed"] == json!(true), is_narrowed, "{function}");
    }
    let entries: Vec<[&Value; 2]> = entries
        .iter()
        .map(|entry| [&entry["path"], &entry["func"]])
        .collect();
    assert_eq!(json!(entries), json!(ENTRIES));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
