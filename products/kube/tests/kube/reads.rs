use std::collections::BTreeSet;

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::fake::{Answer, Fake, REVIEWS, Seen, reviewed, well};
use crate::object_yaml::key;
use crate::objects::{list, paths, row, rows, searched, table, words};
use crate::support::{PRODUCTION, attach, data, execute, names, seeded};

const CHECKOUT: &str = "00000000000000000000000011";
const CONFIG_MAPS: &str = "kube.config_map.list";
const LEFT_OUT: &str = "kube.object.refusal.left_out";
const LISTED: &str = "/api/v1/configmaps";
const NAMESPACES: &str = "kube.namespace.options";
const RELEASES: &str = "kube.release.list";

fn address(rest: &str) -> String {
    format!("{PRODUCTION}/{rest}")
}

pub(crate) fn only(names: &[&str]) -> Value {
    json!({ "mode": "only", "namespaces": names })
}

pub(crate) fn except(names: &[&str]) -> Value {
    json!({ "mode": "except", "namespaces": names })
}

pub(crate) async fn reading(harness: &Harness, chosen: &Value) {
    let chosen = match chosen {
        Value::Null => "NULL".to_owned(),
        chosen => format!("'{chosen}'"),
    };
    let sql = format!("UPDATE kube_cluster SET reads = {chosen} WHERE id = '{PRODUCTION}'");
    execute(harness, &sql).await;
}

fn told(harness: &Harness, reason: &str) -> Value {
    let word = |part: &str| words(harness, &format!("{reason}.{part}"), &json!({}));
    json!(["title", "text"].map(word))
}

fn said(page: &Value) -> Value {
    json!(["title", "text"].map(|part| &page["notice"][part]))
}

fn numbered(count: usize) -> Vec<String> {
    (0..count).map(|place| format!("n{place:02}")).collect()
}

fn maps(seen: &Seen) -> Answer {
    let own = |place: &str| row(place, &format!("of-{place}"), json!([1]));
    let all = numbered(25);
    let place = seen.path.split('/').nth(4);
    let found: Vec<Value> = match place {
        None if seen.path == LISTED => all.iter().map(|place| own(place)).collect(),
        Some("gone") => return Answer::Json(403, json!({ "message": "no such namespace" })),
        Some(place) => vec![own(place)],
        None => return Answer::Json(404, json!({ "message": "not found" })),
    };
    table(&["Data"], &found, "")
}

#[tokio::test]
async fn a_namespace_left_out_is_closed_to_every_list_and_page_and_the_cluster_is_not_asked() {
    let fake = Fake::start(|_| Answer::Json(500, json!({ "message": "not to be asked" })));
    let harness = seeded().await;
    attach(&harness, &fake, "work", "null").await;
    execute(&harness, "UPDATE kube_cluster SET secrets = true").await;
    let expected = told(&harness, LEFT_OUT);

    for chosen in [only(&["blog"]), except(&["shop"])] {
        reading(&harness, &chosen).await;
        for function in [
            CONFIG_MAPS,
            "kube.event.list",
            "kube.pod.list",
            "kube.role_binding.list",
            "kube.secret.list",
            "kube.service.list",
        ] {
            let shop = json!({ "filters": [{ "key": "namespace", "value": "shop" }] });
            let page = list(&harness, function, shop).await;
            assert_eq!(said(&page), expected, "{function} {chosen}");
            let screen = &page["notice"]["open"]["screen"];
            assert_eq!(screen, &json!("kube.cluster.edit"), "{function}");
            assert_eq!(page["total"], json!(0), "{function}");
        }
        for (function, rest) in [
            ("kube.object.get", "config_map/shop/settings"),
            ("kube.object.get", "pod/shop/checkout-1"),
            ("kube.object.get", "kustomization/shop/apps"),
            ("kube.object.get", "backups.example.com/shop/nightly"),
            ("kube.object.get", "namespace//shop"),
            ("kube.secret.get", "secret/shop/db"),
        ] {
            let params = json!({ "id": address(rest), "cluster": PRODUCTION });
            let page = data(&harness.call(Who::Admin, function, params).await).clone();
            let refusal = [&page["refusal"]["title"], &page["refusal"]["text"]];
            assert_eq!(page["refusal"]["reason"], json!("left_out"), "{rest}");
            assert_eq!(json!(refusal), expected, "{rest}");
        }
    }
    assert_eq!(paths(&fake), Vec::<String>::new());
    harness.finish().await;
}

#[tokio::test]
async fn what_is_left_out_is_neither_read_nor_changed_past_its_page() {
    let fake = Fake::start(|_| Answer::Json(500, json!({ "message": "not to be asked" })));
    let harness = seeded().await;
    attach(&harness, &fake, "work", "null").await;
    execute(&harness, "UPDATE kube_cluster SET secrets = true").await;
    reading(&harness, &except(&["shop"])).await;
    let text = format!("{LEFT_OUT}.text");

    let map = address("config_map/shop/settings");
    let kept = json!({ "ids": [format!("{map}/u-settings")] });
    let edit = |id: &str| json!({ "id": id, "version": "41", "text": "kind: ConfigMap" });
    for (function, params) in [
        ("kube.object.yaml", json!({ "id": map })),
        ("kube.object.yaml.check", edit(&map)),
        ("kube.object.yaml.apply", edit(&map)),
        ("kube.object.delete.preview", kept.clone()),
        ("kube.object.delete", kept),
        (
            "kube.secret.reveal",
            json!({ "id": address("secret/shop/db/u-db"), "key": "password" }),
        ),
        ("kube.workload.get", json!({ "id": CHECKOUT })),
        ("kube.workload.yaml", json!({ "id": CHECKOUT })),
        ("kube.workload.yaml.check", edit(CHECKOUT)),
        ("kube.workload.yaml.apply", edit(CHECKOUT)),
        ("kube.workload.restart", json!({ "id": CHECKOUT })),
        (
            "kube.workload.scale",
            json!({ "id": CHECKOUT, "replicas": 1 }),
        ),
        (
            "kube.workload.rollback",
            json!({ "id": CHECKOUT, "number": 2 }),
        ),
        (
            "kube.workload.pod.delete",
            json!({ "id": CHECKOUT, "pod": "checkout-1", "uid": "u-1" }),
        ),
    ] {
        let reply = harness.call(Who::Admin, function, params).await;
        assert_eq!(key(&reply), text, "{function}");
        let code = reply.error().map(|error| error.code);
        assert_eq!(code, Some(ErrorCode::Forbidden), "{function}");
    }

    let http = harness.http().await;
    let pod = address("pod/shop/checkout-1");
    for log in [
        format!("pod.log?id={pod}"),
        format!("workload.log?id={CHECKOUT}&pod=checkout-1&container=app&tail=50"),
    ] {
        let answer = http.get(Who::Admin, &format!("/api/v1/x/kube/{log}")).await;
        assert_eq!(answer.status, 403, "{log} {}", answer.body);
        assert!(answer.body.contains(&text), "{log} {}", answer.body);
    }
    http.stop().await.expect("the server stops");
    assert_eq!(paths(&fake), Vec::<String>::new());
    harness.finish().await;
}

#[tokio::test]
async fn a_release_of_a_namespace_left_out_is_not_listed() {
    let harness = seeded().await;
    for (chosen, expected) in [
        (only(&["ingress"]), 1),
        (except(&["shop"]), 1),
        (only(&["shop"]), 0),
        (except(&["ingress"]), 0),
        (json!({ "mode": "only", "namespaces": ["Not a name"] }), 0),
    ] {
        reading(&harness, &chosen).await;
        for function in [RELEASES, "kube.release.namespaces"] {
            let reply = harness.call(Who::Admin, function, json!({})).await;
            assert_eq!(rows(data(&reply)).len(), expected, "{function} {chosen}");
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_search_by_state_finds_nothing_stored_of_a_namespace_left_out() {
    let harness = seeded().await;
    for (function, search, home, name) in [
        ("kube.workload.list", "in progress", "shop", "checkout"),
        ("kube.deployment.list", "2 of 3", "shop", "checkout"),
        (RELEASES, "deployed", "ingress", "traefik"),
    ] {
        for (chosen, expected) in [(only(&[home]), vec![name]), (except(&[home]), vec![])] {
            reading(&harness, &chosen).await;
            let found = searched(&harness, "en", function, search).await;
            assert_eq!(found, expected, "{function} {search} {chosen}");
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn nothing_to_read_is_a_refusal_and_not_an_empty_list() {
    let fake = Fake::start(maps);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "[\"shop\"]").await;
    reading(&harness, &only(&["blog"])).await;

    let expected = told(&harness, "kube.object.refusal.nothing_read");
    for function in [CONFIG_MAPS, "kube.namespace.list"] {
        let page = list(&harness, function, json!({})).await;
        assert_eq!(said(&page), expected, "{function}");
    }
    let params = json!({ "scope": { "cluster": PRODUCTION } });
    let offered = harness.call(Who::Admin, NAMESPACES, params).await;
    assert_eq!(key(&offered), "kube.object.refusal.nothing_read.text");
    assert_eq!(paths(&fake), Vec::<String>::new());
    harness.finish().await;
}

#[tokio::test]
async fn the_twenty_first_namespace_changes_the_number_of_requests_and_not_the_rows() {
    let harness = seeded().await;
    for (count, requests) in [(20, 20), (21, 1)] {
        let fake = Fake::start(maps);
        attach(&harness, &fake, "view", "null").await;
        let chosen = numbered(count);
        let chosen: Vec<&str> = chosen.iter().map(String::as_str).collect();
        reading(&harness, &only(&chosen)).await;

        let page = list(&harness, CONFIG_MAPS, json!({ "pageSize": 100 })).await;

        let found: BTreeSet<&str> = rows(&page)
            .iter()
            .map(|row| row["namespace"].as_str().expect("a namespace"))
            .collect();
        assert_eq!(found, chosen.into_iter().collect::<BTreeSet<_>>());
        assert_eq!(page["total"], json!(count));
        assert_eq!(fake.seen().len(), requests, "{count}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_hidden_namespace_is_dropped_even_when_the_cluster_sends_it() {
    let fake = Fake::start(maps);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    reading(&harness, &except(&["n03"])).await;

    let page = list(&harness, CONFIG_MAPS, json!({ "pageSize": 100 })).await;

    assert_eq!(page["total"], json!(24));
    assert!(!names(rows(&page)).contains(&"of-n03"), "{page}");
    let seen = fake.seen();
    assert_eq!(seen.len(), 1);
    let query = &seen[0].query;
    assert!(query.contains("metadata.namespace%21%3Dn03"), "{query}");
    harness.finish().await;
}

#[tokio::test]
async fn a_namespace_gone_from_the_cluster_is_named_and_closes_no_other() {
    let harness = seeded().await;
    let fake = Fake::start(maps);
    attach(&harness, &fake, "view", "[\"gone\", \"n01\", \"n02\"]").await;
    execute(&harness, "UPDATE kube_cluster SET own_account = true").await;

    let page = list(&harness, CONFIG_MAPS, json!({})).await;

    assert_eq!(names(rows(&page)), ["of-n01", "of-n02"]);
    let closed = words(&harness, "kube.object.closed", &json!({ "names": "gone" }));
    assert_eq!(page["notes"], json!([closed]));
    let gone = json!({ "filters": [{ "key": "namespace", "value": "gone" }] });
    let alone = list(&harness, CONFIG_MAPS, gone).await;
    let outdated = told(&harness, "kube.object.refusal.outdated");
    assert_eq!(said(&alone), outdated);
    harness.finish().await;
}

#[tokio::test]
async fn the_questions_about_the_rights_do_not_follow_what_is_read() {
    let harness = seeded().await;
    let mut asked = Vec::new();
    for chosen in [Value::Null, only(&["shop"]), except(&["shop"])] {
        let fake = Fake::start(|seen| match seen.path.as_str() {
            REVIEWS => reviewed(true),
            _ => well(seen),
        });
        attach(&harness, &fake, "view", "[\"blog\", \"shop\"]").await;
        reading(&harness, &chosen).await;
        let params = json!({ "cluster": PRODUCTION });
        let page = harness
            .call(Who::Admin, "kube.cluster.overview", params)
            .await;
        assert!(data(&page)["nodes"].is_object(), "{chosen}");
        let reviews: BTreeSet<String> = fake
            .seen()
            .into_iter()
            .filter(|seen| seen.path == REVIEWS)
            .map(|seen| seen.body.to_string())
            .collect();
        asked.push(reviews);
    }
    assert!(!asked[0].is_empty());
    assert_eq!([&asked[1], &asked[2]], [&asked[0]; 2]);
    harness.finish().await;
}

#[tokio::test]
async fn stored_workloads_of_a_namespace_left_out_are_neither_listed_nor_counted() {
    let fake = Fake::start(well);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    let counted = "UPDATE kube_cluster SET namespaces_total = 24, namespaces_read = 20";
    execute(&harness, counted).await;
    for (chosen, is_read, total) in [
        (Value::Null, true, 2),
        (only(&["shop", "blog"]), true, 1),
        (except(&["shop"]), false, 1),
        (
            json!({ "mode": "only", "namespaces": ["Not a name"] }),
            false,
            0,
        ),
    ] {
        reading(&harness, &chosen).await;
        for function in [
            "kube.workload.list",
            "kube.deployment.list",
            "kube.workload.namespaces",
        ] {
            let page = list(&harness, function, json!({})).await;
            let found = page.to_string().contains("\"shop\"");
            assert_eq!(found, is_read, "{function} {chosen}");
        }
        let everywhere = harness
            .call(Who::Admin, "kube.workload.list", json!({}))
            .await;
        let everywhere = names(rows(data(&everywhere))).contains(&"collector");
        assert!(everywhere, "{chosen}");

        let params = json!({ "cluster": PRODUCTION, "namespaces": "*" });
        let page = harness
            .call(Who::Admin, "kube.cluster.overview", params)
            .await;
        let page = data(&page);
        assert_eq!(page["workloads"]["total"], json!(total), "{chosen}");
        let counted = json!({ "shown": null, "read": 20, "total": 24 });
        assert_eq!(page["namespaces"], counted, "{chosen}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_form_is_offered_what_is_left_out_too_and_pods_are_counted_only_where_keel_reads() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/api/v1/namespaces" => {
            let found =
                ["bank", "blog", "kube-system", "shop"].map(|name| row("", name, json!([name])));
            table(&["Name"], &found, "")
        }
        "/api/v1/pods" => {
            let pods = [("bank", "a"), ("blog", "b"), ("shop", "c"), ("shop", "d")];
            let found = pods.map(|(home, name)| row(home, name, json!([name])));
            table(&["Name"], &found, "")
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    reading(&harness, &except(&["bank"])).await;
    let asked = |all: Value| json!({ "scope": { "cluster": PRODUCTION, "all": all } });

    let blog = json!(["blog", "1 pod", null]);
    let system = json!(["kube-system", "0 pods", "kube.namespace.tag.system"]);
    let shop = json!(["shop", "2 pods", null]);
    for (all, expected) in [
        (
            json!(false),
            vec![blog.clone(), system.clone(), shop.clone()],
        ),
        (
            json!(true),
            vec![json!(["bank", null, null]), blog, system, shop],
        ),
    ] {
        let offered = harness.call(Who::Admin, NAMESPACES, asked(all)).await;
        assert_eq!(data(&offered)["total"], json!(expected.len()));
        let offered: Vec<Value> = rows(data(&offered))
            .iter()
            .map(|choice| json!([choice["value"], choice["hint"], choice["tag"]]))
            .collect();
        assert_eq!(offered, expected);
    }

    let narrow = Fake::start(|_| Answer::Json(404, json!({ "message": "not found" })));
    attach(&harness, &narrow, "view", "[\"blog\", \"shop\"]").await;
    let offered = harness
        .call(Who::Admin, NAMESPACES, asked(json!(true)))
        .await;
    let offered: Vec<&Value> = rows(data(&offered))
        .iter()
        .map(|choice| &choice["value"])
        .collect();
    assert_eq!(json!(offered), json!(["blog", "shop"]));
    let names = "/api/v1/namespaces".to_owned();
    assert!(!paths(&narrow).contains(&names));

    let odd = harness
        .call(Who::Admin, NAMESPACES, asked(json!("yes")))
        .await;
    let error = odd.error().expect("a refusal");
    assert_eq!(error.fields[0].path, "scope.all");
    harness.finish().await;
}

#[tokio::test]
async fn a_source_in_a_namespace_left_out_is_not_followed_from_the_page_of_a_workload() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/apis/apps/v1/namespaces/shop/deployments/checkout" => {
            let labels = json!({
                "helm.toolkit.fluxcd.io/name": "web",
                "helm.toolkit.fluxcd.io/namespace": "shop",
            });
            Answer::Json(
                200,
                json!({
                    "apiVersion": "apps/v1",
                    "kind": "Deployment",
                    "metadata": { "name": "checkout", "namespace": "shop", "uid": "u1",
                                  "generation": 1, "labels": labels },
                    "spec": {
                        "replicas": 1,
                        "selector": { "matchLabels": { "app": "checkout" } },
                        "template": { "spec": { "containers": [{ "name": "app", "image": "web:1" }] } },
                    },
                    "status": { "observedGeneration": 1, "replicas": 1, "readyReplicas": 1,
                                "updatedReplicas": 1 },
                }),
            )
        }
        "/apis/helm.toolkit.fluxcd.io/v2/namespaces/shop/helmreleases/web" => Answer::Json(
            200,
            json!({ "spec": { "chartRef": { "kind": "OCIRepository", "name": "charts",
                                            "namespace": "flux-system" } } }),
        ),
        "/apis/source.toolkit.fluxcd.io/v1/namespaces/flux-system/ocirepositories/charts" => {
            let spec = json!({ "url": "oci://registry.example.com/web", "ref": { "tag": "21" } });
            Answer::Json(200, json!({ "spec": spec }))
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    let hidden = |path: &String| path.contains("/flux-system/");

    for (chosen, address, version, reason) in [
        (
            except(&["flux-system"]),
            Value::Null,
            Value::Null,
            json!(format!("{LEFT_OUT}.text")),
        ),
        (
            Value::Null,
            json!("oci://registry.example.com/web"),
            json!("21"),
            Value::Null,
        ),
    ] {
        reading(&harness, &chosen).await;
        let params = json!({ "id": CHECKOUT });
        let page = harness.call(Who::Admin, "kube.workload.get", params).await;
        let page = data(&page);
        let manager = &page["manager"];
        assert_eq!(manager["name"], json!("web"), "{page}");
        assert_eq!(manager["address"], address, "{chosen}");
        assert_eq!(manager["reference"], version, "{chosen}");
        assert_eq!(page["managerReason"], reason, "{chosen}");
        let is_followed = paths(&fake).iter().any(hidden);
        assert_eq!(is_followed, chosen.is_null(), "{chosen}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_claim_of_a_volume_in_a_namespace_left_out_is_empty_and_is_not_found() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/api/v1/persistentvolumes" => {
            let volumes = [("one", "bank/ledger"), ("two", "shop/orders"), ("tri", "")];
            let found = volumes.map(|(name, claim)| row("", name, json!([name, "Bound", claim])));
            table(&["Name", "Status", "Claim"], &found, "")
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    let volumes = "kube.volume.list";

    for (chosen, claim, matches) in [
        (except(&["bank"]), Value::Null, 0),
        (only(&["shop"]), Value::Null, 0),
        (Value::Null, json!("bank/ledger"), 1),
    ] {
        reading(&harness, &chosen).await;
        let page = list(&harness, volumes, json!({})).await;
        assert_eq!(names(rows(&page)), ["one", "tri", "two"], "{chosen}");
        assert_eq!(rows(&page)[0]["claim"], claim, "{chosen}");
        assert_eq!(rows(&page)[2]["claim"], json!("shop/orders"), "{chosen}");
        let found = list(&harness, volumes, json!({ "search": "ledger" })).await;
        assert_eq!(found["total"], json!(matches), "{chosen}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_list_cut_before_the_choice_counts_what_was_chosen_and_advises_fewer_namespaces() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        LISTED => {
            let own = |place: usize| {
                let home = if place < 130 { "shop" } else { "bank" };
                row(home, &format!("of-{place}"), json!([1]))
            };
            let found: Vec<Value> = (0..20_001).map(own).collect();
            table(&["Data"], &found, "")
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    let mut chosen = numbered(20);
    chosen.push("shop".to_owned());
    let chosen: Vec<&str> = chosen.iter().map(String::as_str).collect();
    let said = words(&harness, "kube.object.cut_wide", &json!({ "limit": 130 }));
    let filter = json!({ "filters": [{ "key": "namespace", "op": "eq", "value": chosen }] });

    for (reads, query) in [(only(&chosen), json!({})), (Value::Null, filter)] {
        reading(&harness, &reads).await;
        let page = list(&harness, CONFIG_MAPS, query).await;
        assert_eq!(page["total"], json!(130), "{reads}");
        assert_eq!(page["footer"], json!(said), "{reads}");
    }
    harness.finish().await;
}
