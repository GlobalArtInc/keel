use keel::prelude::*;
use keel_testkit::{Harness, Who, tokio};

use crate::support::{PRODUCTION, STAGING, data, execute, names, rows, seeded};

const RELEASES: &str = "kube/resources/helm/releases";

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
            "all": { "func": "kube.cluster.list", "label": "kube.menu.all_clusters" },
            "edit": { "func": "kube.cluster.edit", "label": "kube.menu.edit_cluster" },
            "create": { "func": "kube.cluster.create", "label": "kube.menu.connect_cluster" },
        })
    );
    let children = |item: &Value| item["children"].as_array().cloned().unwrap_or_default();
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
            ["kube/resources/network", "network"],
            ["kube/resources/helm", "package"],
        ])
    );
    assert!(entries.iter().all(|entry| entry["scoped"] == json!(true)));
    let entries: Vec<[&Value; 2]> = entries
        .iter()
        .map(|entry| [&entry["path"], &entry["func"]])
        .collect();
    assert_eq!(
        json!(entries),
        json!([
            ["kube/resources/overview", "kube.cluster.overview"],
            ["kube/resources/workloads/all", "kube.workload.list"],
            ["kube/resources/workloads/pods", "kube.pod.list"],
            [
                "kube/resources/workloads/deployments",
                "kube.deployment.list"
            ],
            ["kube/resources/config/config-maps", "kube.config_map.list"],
            ["kube/resources/network/services", "kube.service.list"],
            ["kube/resources/network/ingresses", "kube.ingress.list"],
            [RELEASES, "kube.release.list"],
        ])
    );
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
