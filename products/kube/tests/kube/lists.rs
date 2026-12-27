use std::collections::BTreeMap;

use keel::prelude::*;
use keel_testkit::{Who, tokio};

use crate::object_yaml::key;
use crate::objects::{searched, words};
use crate::support::{CREDENTIAL, PRODUCTION, data, execute, names, rows, seeded};

const EXPORT: &str = "/api/v1/x/keel/export";
const DEPLOYMENTS: &str = "kube.deployment.list";
const STATEFUL_SETS: &str = "kube.stateful_set.list";
const JOBS: &str = "kube.job.list";

#[tokio::test]
async fn the_lists_answer_the_stored_rows_in_the_words_of_the_screens() {
    let harness = seeded().await;

    let clusters = rows(&harness, "kube.cluster.list", json!({})).await;
    assert_eq!(names(&clusters), ["production", "staging"]);
    assert_eq!(clusters[0]["nodes"], json!("3 of 4"));
    assert_eq!(clusters[0]["cpu"], json!("25 %"));
    assert_eq!(clusters[0]["memory"], json!("57 %"));
    assert_eq!(clusters[1]["nodes"], Value::Null);
    assert_eq!(clusters[1]["cpu"], Value::Null);

    let workloads = rows(&harness, "kube.workload.list", json!({})).await;
    assert_eq!(names(&workloads), ["checkout", "collector"]);
    assert_eq!(workloads[0]["readiness"], json!("2 of 3"));
    assert_eq!(workloads[0]["image"], json!("…/shop/checkout:3.8.1"));
    assert_eq!(workloads[0]["manager"], json!("Flux"));
    assert_eq!(workloads[1]["readiness"], Value::Null);
    assert_eq!(workloads[1]["image"], json!("otel/collector:1"));

    let releases = rows(&harness, "kube.release.list", json!({})).await;
    assert_eq!(names(&releases), ["traefik"]);
    assert_eq!(releases[0]["version"], json!("37.1.0"));

    let options = harness
        .call(
            Who::Admin,
            "kube.cluster.options",
            json!({ "values": [PRODUCTION] }),
        )
        .await;
    assert_eq!(data(&options)["data"][0]["label"], json!("production"));
    harness.finish().await;
}

#[tokio::test]
async fn the_name_of_a_workload_opens_its_page() {
    let harness = seeded().await;
    let http = harness.http().await;

    let list = http
        .get(Who::Admin, "/api/v1/functions/kube.workload.list")
        .await;

    assert_eq!(list.status, 200, "{}", list.body);
    let descriptor = list.json();
    let name = descriptor["ui"]["columns"]
        .as_array()
        .expect("the columns")
        .iter()
        .find(|column| column["key"] == json!("name"))
        .expect("the name column");
    assert_eq!(
        name["to"],
        json!({ "screen": "kube.workload.get", "params": { "id": "$id" } })
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_row_of_every_section_opens_beside_the_list_what_its_name_leads_to() {
    let harness = seeded().await;
    let of_the_row = |field: &str| json!({ "id": field, "cluster": "$screen.params.cluster" });
    let mut seen = 0;
    for function in harness.registry().functions() {
        let descriptor = function.descriptor();
        let name = function.name();
        if !name.starts_with("kube.") || descriptor.kind != Kind::List {
            continue;
        }
        let ui = json!(descriptor)["ui"].clone();
        let own = ui["columns"]
            .as_array()
            .expect("the columns")
            .iter()
            .find(|column| column["primary"] == json!(true))
            .unwrap_or_else(|| panic!("{name} has no primary column"));
        let (screen, params) = match name {
            "kube.release.list" => continue,
            "kube.cluster.list" => ("kube.cluster.overview", json!({ "cluster": "$id" })),
            "kube.chart.list" => {
                let mut params = of_the_row("$id");
                params["cluster"] = json!("$screen.params.cluster?");
                params["namespaces"] = json!("$screen.params.namespaces?");
                ("kube.chart.get", params)
            }
            "kube.chart.repository.list" => ("kube.chart.repository.edit", json!({ "id": "$id" })),
            "kube.event.list" => ("kube.object.get", of_the_row("$target")),
            "kube.secret.list" => ("kube.secret.get", of_the_row("$object")),
            "kube.definition.list" => (
                "kube.custom.list",
                json!({ "cluster": "$screen.params.cluster", "kind": "$custom" }),
            ),
            "kube.workload.list"
            | "kube.deployment.list"
            | "kube.stateful_set.list"
            | "kube.daemon_set.list"
            | "kube.job.list"
            | "kube.cron_job.list" => ("kube.workload.get", json!({ "id": "$id" })),
            _ => ("kube.object.get", of_the_row("$object")),
        };
        assert_eq!(own["type"], json!("link"), "{name}");
        let link = json!({ "screen": screen, "params": params });
        assert_eq!(own["to"], link, "{name}");
        let beside = match name {
            "kube.cluster.list" | "kube.chart.repository.list" | "kube.definition.list" => {
                Value::Null
            }
            _ => link,
        };
        assert_eq!(ui["detail"], beside, "{name}");
        assert_eq!(ui["layout"], Value::Null, "{name}");
        seen += 1;
    }
    assert!(seen > 50, "{seen}");
    harness.finish().await;
}

#[tokio::test]
async fn every_list_is_read_by_scrolling() {
    let harness = seeded().await;
    let mut seen = 0;
    for function in harness.registry().functions() {
        let descriptor = function.descriptor();
        let name = function.name();
        if !name.starts_with("kube.") || descriptor.kind != Kind::List {
            continue;
        }
        assert_eq!(json!(descriptor)["ui"]["paging"], json!("scroll"), "{name}");
        seen += 1;
    }
    assert!(seen > 50, "{seen}");
    harness.finish().await;
}

#[tokio::test]
async fn a_list_of_what_a_person_writes_has_a_button_to_create_it_from_yaml() {
    let harness = seeded().await;
    let mut without = Vec::new();
    let mut kinds = BTreeMap::new();
    for function in harness.registry().functions() {
        let name = function.name();
        let descriptor = function.descriptor();
        if !name.starts_with("kube.") || descriptor.kind != Kind::List {
            continue;
        }
        let ui = json!(descriptor)["ui"].clone();
        let mut actions = ui["actions"].as_array().into_iter().flatten();
        let create = actions.find(|action| action["screen"] == json!("kube.object.create"));
        let Some(create) = create else {
            without.push(name.to_owned());
            continue;
        };
        assert_eq!(create["role"], json!("new"), "{name}");
        let mut params = create["params"].clone();
        kinds.insert(name.to_owned(), params["kind"].take());
        let expected = json!({
            "cluster": "$screen.params.cluster",
            "namespaces": "$screen.params.namespaces",
            "kind": null,
        });
        assert_eq!(params, expected, "{name}");
        let key = format!(
            "{}.action.create",
            name.strip_suffix(".list").expect("a list")
        );
        assert_eq!(words(&harness, &key, &json!({})), "Create from YAML");
    }
    without.sort();
    assert_eq!(
        without,
        [
            "kube.chart.list",
            "kube.chart.repository.list",
            "kube.cluster.list",
            "kube.endpoint.list",
            "kube.endpoints.list",
            "kube.event.list",
            "kube.flux_source.list",
            "kube.helm_release.list",
            "kube.image_automation.list",
            "kube.kustomization.list",
            "kube.lease.list",
            "kube.mutating_webhook.list",
            "kube.node.list",
            "kube.notification.list",
            "kube.pending_pod.list",
            "kube.pod.list",
            "kube.release.list",
            "kube.replica_set.list",
            "kube.resource_slice.list",
            "kube.scaled_job.list",
            "kube.scaled_object.list",
            "kube.trigger_authentication.list",
            "kube.validating_webhook.list",
        ]
    );
    for (name, kind) in [
        ("kube.cron_job.list", json!("cron_job")),
        ("kube.config_map.list", json!("config_map")),
        ("kube.secret.list", json!("secret")),
        ("kube.namespace.list", json!("namespace")),
        ("kube.definition.list", json!("definition")),
        ("kube.custom.list", json!("$screen.params.kind")),
        ("kube.admission_policy.list", Value::Null),
        ("kube.workload.list", Value::Null),
    ] {
        assert_eq!(kinds.get(name), Some(&kind), "{name}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_list_of_one_kind_holds_its_workloads_in_one_cluster_and_the_actions_they_take() {
    let harness = seeded().await;
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_workload (id, cluster_id, namespace, kind, name, uid, ready, wanted, status,
                                        image, system, seen_at)
             VALUES ('00000000000000000000000014', '{PRODUCTION}', 'shop', 'StatefulSet', 'db', 'u4', 1, 1,
                     'ready', 'postgres:18', false, now())"
        ),
    )
    .await;
    let http = harness.http().await;

    let chosen = json!({ "scope": { "cluster": PRODUCTION } });
    let workloads = rows(&harness, "kube.workload.list", chosen.clone()).await;
    assert_eq!(names(&workloads), ["checkout", "db"]);
    let deployments = rows(&harness, DEPLOYMENTS, chosen.clone()).await;
    assert_eq!(deployments, workloads[..1]);
    let sets = rows(&harness, STATEFUL_SETS, chosen.clone()).await;
    assert_eq!(sets, workloads[1..]);
    let jobs = rows(&harness, JOBS, chosen).await;
    assert_eq!(jobs, Vec::<Value>::new());
    let bare = harness.call(Who::Admin, DEPLOYMENTS, json!({})).await;
    assert_eq!(key(&bare), "kube.object.error.cluster");

    let ui = |name: &str| format!("/api/v1/functions/{name}");
    let own = http.get(Who::Admin, &ui(DEPLOYMENTS)).await.json()["ui"].clone();
    let all = http.get(Who::Admin, &ui("kube.workload.list")).await.json()["ui"].clone();
    let columns = |ui: &Value| ui["columns"].as_array().expect("the columns").clone();
    let mut expected = columns(&all);
    expected.retain(|column| {
        !["kind", "clusterId"]
            .map(Value::from)
            .contains(&column["key"])
    });
    assert_eq!(columns(&own), expected);
    assert_eq!(
        own["columns"][0]["to"]["screen"],
        json!("kube.workload.get")
    );
    let of_a_row = |ui: &Value| {
        let mut actions = ui["actions"].as_array().expect("the actions").clone();
        actions.retain(|action| action["id"] != json!("create"));
        actions
    };
    assert_eq!(of_a_row(&own), of_a_row(&all));
    for (function, offered) in [
        (DEPLOYMENTS, json!(["restart", "scale"])),
        (STATEFUL_SETS, json!(["restart", "scale"])),
        ("kube.daemon_set.list", json!(["restart"])),
        (JOBS, Value::Null),
        ("kube.cron_job.list", Value::Null),
    ] {
        let drawn = http.get(Who::Admin, &ui(function)).await.json()["ui"].clone();
        assert_eq!(drawn["row_actions"], offered, "{function}");
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn a_row_of_a_cluster_opens_and_offers_its_actions() {
    let harness = seeded().await;
    let http = harness.http().await;

    let list = http
        .get(Who::Admin, "/api/v1/functions/kube.cluster.list")
        .await;

    assert_eq!(list.status, 200, "{}", list.body);
    let ui = list.json()["ui"].clone();
    let offered = ["open", "edit", "access", "recheck", "disconnect"];
    assert_eq!(ui["row_actions"], json!(offered));
    let targets = offered.map(|id| {
        let actions = ui["actions"].as_array().expect("the actions");
        let action = actions
            .iter()
            .find(|action| action["id"] == json!(id))
            .unwrap_or_else(|| panic!("no action {id}"));
        let params = match id {
            "open" => json!({ "cluster": "$id" }),
            _ => json!({ "id": "$id" }),
        };
        assert_eq!(action["params"], params, "{id}");
        assert_eq!(action["default"] == json!(true), id == "open", "{id}");
        [&action["screen"], &action["function"]]
            .into_iter()
            .find_map(Value::as_str)
            .unwrap_or_else(|| panic!("{id} leads nowhere"))
            .to_owned()
    });
    assert_eq!(
        targets,
        [
            "kube.cluster.overview",
            "kube.cluster.edit",
            "kube.cluster.access",
            "kube.cluster.recheck",
            "kube.cluster.delete",
        ]
    );
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn workloads_of_system_namespaces_stay_out_until_a_namespace_is_asked_for() {
    let harness = seeded().await;

    let hidden = json!(words(
        &harness,
        "kube.object.system",
        &json!({ "count": 1 })
    ));
    let scope = json!({ "cluster": PRODUCTION });
    let system = json!([{ "key": "namespace", "value": "kube-system" }]);
    for (function, params, total, notes, footer) in [
        (
            "kube.workload.list",
            json!({}),
            2,
            Value::Null,
            hidden.clone(),
        ),
        (
            "kube.workload.list",
            json!({ "search": "kube" }),
            0,
            json!([hidden]),
            Value::Null,
        ),
        (
            "kube.workload.list",
            json!({ "search": "checkout" }),
            1,
            Value::Null,
            Value::Null,
        ),
        (
            "kube.workload.list",
            json!({ "search": "0 of 0" }),
            0,
            Value::Null,
            Value::Null,
        ),
        (
            "kube.daemon_set.list",
            json!({ "scope": scope }),
            0,
            json!([hidden]),
            Value::Null,
        ),
        (
            DEPLOYMENTS,
            json!({ "scope": scope }),
            1,
            Value::Null,
            Value::Null,
        ),
        (
            "kube.daemon_set.list",
            json!({ "scope": scope, "filters": system }),
            1,
            Value::Null,
            Value::Null,
        ),
    ] {
        let reply = harness.call(Who::Admin, function, params.clone()).await;
        let page = data(&reply);
        assert_eq!(
            (&page["total"], &page["notes"], &page["footer"]),
            (&json!(total), &notes, &footer),
            "{function} {params}"
        );
    }
    let asked = rows(
        &harness,
        "kube.workload.list",
        json!({ "filters": [{ "key": "namespace", "value": "kube-system" }] }),
    )
    .await;
    assert_eq!(names(&asked), ["kube-proxy"]);
    let narrowed = rows(
        &harness,
        "kube.workload.list",
        json!({ "filters": [{ "key": "manager", "value": "flux" }] }),
    )
    .await;
    assert_eq!(names(&narrowed), ["checkout"]);

    let namespaces = harness
        .call(Who::Admin, "kube.workload.namespaces", json!({}))
        .await;
    let values: Vec<&Value> = data(&namespaces)["data"]
        .as_array()
        .expect("the choices")
        .iter()
        .map(|choice| &choice["value"])
        .collect();
    assert_eq!(values, ["default", "kube-system", "shop"]);
    harness.finish().await;
}

#[tokio::test]
async fn stored_rows_are_found_by_the_state_in_the_language_of_the_caller() {
    let harness = seeded().await;
    let (all, releases) = ("kube.workload.list", "kube.release.list");
    for (lang, function, search, expected) in [
        ("en", all, "in progress", vec!["checkout"]),
        ("ru", all, "обновляется", vec!["checkout"]),
        ("ru", DEPLOYMENTS, "обновляется", vec!["checkout"]),
        ("en", all, "обновляется", vec![]),
        ("en", all, "2 of 3", vec!["checkout"]),
        ("ru", DEPLOYMENTS, "2 из 3", vec!["checkout"]),
        ("en", all, "2 из 3", vec![]),
        ("en", all, "3 of 3", vec![]),
        ("ru", all, " PROGRESS ", vec!["checkout"]),
        ("en", all, "deployment", vec!["checkout"]),
        ("en", DEPLOYMENTS, "deployment", vec![]),
        ("en", DEPLOYMENTS, "%", vec![]),
        ("en", releases, "deployed", vec!["traefik"]),
        ("ru", releases, "развёрнут", vec!["traefik"]),
        ("ru", releases, "развернут", vec!["traefik"]),
    ] {
        let found = searched(&harness, lang, function, search).await;
        assert_eq!(found, expected, "{lang} {function} {search}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_credential_of_a_cluster_leaves_through_neither_the_list_nor_the_export() {
    let harness = seeded().await;

    let listed = harness
        .call(Who::Admin, "kube.cluster.list", json!({}))
        .await;
    let listed = data(&listed).to_string();
    assert!(!listed.contains(CREDENTIAL), "{listed}");
    assert!(!listed.contains("credential"), "{listed}");

    let http = harness.http().await;
    for format in ["csv", "json"] {
        let answer = http
            .post(
                Who::Admin,
                EXPORT,
                &json!({ "func": "kube.cluster.list", "format": format }),
            )
            .await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert!(answer.body.contains("production"), "{}", answer.body);
        assert!(!answer.body.contains(CREDENTIAL), "{}", answer.body);
        assert!(!answer.body.contains("credential"), "{}", answer.body);
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn a_reseller_and_a_user_are_refused_every_function() {
    let harness = seeded().await;
    for who in [Who::Reseller, Who::A1] {
        for function in [
            "kube.cluster.list",
            "kube.cluster.options",
            "kube.cluster.get",
            "kube.cluster.overview",
            "kube.cluster.load",
            "kube.cluster.manifest",
            "kube.cluster.check",
            "kube.cluster.create",
            "kube.cluster.access",
            "kube.cluster.edit",
            "kube.cluster.edit.check",
            "kube.cluster.recheck",
            "kube.cluster.rights",
            "kube.cluster.delete",
            "kube.custom.options",
            "kube.flux.overview",
            "kube.workload.list",
            "kube.deployment.list",
            "kube.workload.namespaces",
            "kube.workload.get",
            "kube.workload.restart",
            "kube.workload.scale",
            "kube.workload.pod.delete",
            "kube.workload.rollback",
            "kube.workload.log",
            "kube.release.list",
            "kube.release.namespaces",
            "kube.chart.list",
            "kube.chart.get",
            "kube.chart.flux",
            "kube.chart.repository.list",
            "kube.chart.repository.options",
            "kube.chart.repository.get",
            "kube.chart.repository.create",
            "kube.chart.repository.edit",
            "kube.chart.repository.refresh",
            "kube.chart.repository.delete",
        ] {
            let reply = harness.call(who, function, json!({})).await;
            let error = reply
                .error()
                .unwrap_or_else(|| panic!("{function} answered {who:?}"));
            assert_eq!(error.key, "keel.error.level", "{function} {who:?}");
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_namespace_filter_and_the_type_filter_of_events_stay_in_sight() {
    let harness = seeded().await;
    let http = harness.http().await;
    let ui = |name: &str| format!("/api/v1/functions/{name}");
    let column = |screen: &Value, key: &str| {
        screen["columns"]
            .as_array()
            .expect("the columns")
            .iter()
            .find(|item| item["key"] == json!(key))
            .expect("the column")
            .clone()
    };
    for function in [
        DEPLOYMENTS,
        "kube.workload.list",
        "kube.service.list",
        "kube.event.list",
        "kube.custom.list",
    ] {
        let screen = http.get(Who::Admin, &ui(function)).await.json()["ui"].clone();
        let namespace = column(&screen, "namespace");
        assert_eq!(
            namespace["pinned"],
            json!("kube.object.anywhere"),
            "{function}"
        );
        assert_eq!(
            namespace["filter"]["unless"],
            json!("cluster"),
            "{function}"
        );
    }
    let events = http.get(Who::Admin, &ui("kube.event.list")).await.json()["ui"].clone();
    assert_eq!(
        column(&events, "status")["pinned"],
        json!("kube.event.any_type")
    );
    harness.finish().await;
}
