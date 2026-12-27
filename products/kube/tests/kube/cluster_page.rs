use keel::prelude::*;
use keel::sdk::chrono::{TimeDelta, Utc};
use keel_testkit::{Harness, Who, tokio};

use crate::fake::{Answer, Authority, Fake, REVIEWS, Seen, TOKEN, reviewed};
use crate::reads::{except, only, reading};
use crate::support::{PRODUCTION, attach, data, execute, seeded};

const OVERVIEW: &str = "kube.cluster.overview";
const LOAD: &str = "kube.cluster.load";
const CHECKOUT: &str = "00000000000000000000000011";
const LOST: &str = "2026-12-25T15:20:00Z";

fn office(seen: &Seen) -> Answer {
    let list = |items: Value| {
        Answer::Json(
            200,
            json!({ "kind": "PartialObjectMetadataList", "items": items }),
        )
    };
    match seen.path.as_str() {
        "/version" => Answer::Json(200, json!({ "gitVersion": "v1.34.2" })),
        REVIEWS => {
            let asked = &seen.body["spec"]["resourceAttributes"];
            reviewed(asked["resource"] != "secrets" && asked["subresource"] != "exec")
        }
        "/api/v1/nodes" => list(json!([
            node("eu-3", "True", ""),
            node("eu-1", "True", "control-plane"),
            node("eu-2", "Unknown", ""),
        ])),
        "/apis/metrics.k8s.io/v1beta1/nodes" => list(json!([
            { "metadata": { "name": "eu-1" }, "usage": { "cpu": "1", "memory": "4Gi" } },
            { "metadata": { "name": "eu-3" }, "usage": { "cpu": "2", "memory": "7Gi" } },
        ])),
        "/api/v1/pods" => Answer::Json(
            200,
            json!({
                "kind": "Table",
                "columnDefinitions": [{ "name": "Name" }, { "name": "Node", "priority": 1 }],
                "rows": [
                    running("eu-1", "shop"),
                    running("eu-1", "kube-system"),
                    running("eu-3", "data"),
                ],
            }),
        ),
        "/api/v1/events" | "/api/v1/namespaces/shop/events" => list((0..12).map(event).collect()),
        "/apis/apps/v1/namespaces/shop/deployments/checkout" => Answer::Json(
            200,
            json!({
                "metadata": { "name": "checkout", "namespace": "shop", "uid": "u1",
                              "annotations": { "deployment.kubernetes.io/revision": "3" } },
                "spec": { "replicas": 3, "selector": { "matchLabels": { "app": "checkout" } } },
            }),
        ),
        "/apis/apps/v1/namespaces/shop/replicasets" => list(json!([{ "metadata": {
            "name": "checkout-3", "namespace": "shop", "uid": "r3",
            "annotations": { "deployment.kubernetes.io/revision": "3" },
            "ownerReferences": [{ "uid": "u1", "controller": true }],
        } }])),
        "/api/v1/namespaces/shop/pods" => list(json!([{
            "metadata": { "name": "checkout-3-a", "namespace": "shop",
                          "ownerReferences": [{ "uid": "r3", "controller": true }] },
            "status": {
                "conditions": [{ "type": "Ready", "status": "False", "lastTransitionTime": LOST }],
                "containerStatuses": [{
                    "name": "app", "state": { "waiting": { "reason": "CrashLoopBackOff" } },
                    "lastState": { "terminated": { "reason": "OOMKilled", "exitCode": 137 } },
                }],
            },
        }])),
        _ => Answer::Json(404, json!({ "message": "not found" })),
    }
}

fn node(name: &str, ready: &str, role: &str) -> Value {
    let labels = match role {
        "" => json!({}),
        role => json!({ format!("node-role.kubernetes.io/{role}"): "" }),
    };
    json!({
        "metadata": { "name": name, "labels": labels },
        "status": {
            "allocatable": { "cpu": "4", "memory": "8Gi", "pods": "110" },
            "conditions": [{ "type": "Ready", "status": ready, "lastTransitionTime": LOST }],
        },
    })
}

fn running(node: &str, namespace: &str) -> Value {
    let metadata = json!({ "name": "checkout", "namespace": namespace });
    json!({ "cells": ["checkout", node], "object": { "metadata": metadata } })
}

fn event(number: i32) -> Value {
    json!({
        "metadata": { "name": format!("e{number}"), "namespace": "shop" },
        "involvedObject": { "kind": "Pod", "name": format!("checkout-{number}"), "namespace": "shop" },
        "type": "Warning", "reason": "OOMKilling", "message": format!("out of\nmemory\u{202e}{}", "x".repeat(2000)),
        "count": 3, "lastTimestamp": format!("2026-12-25T17:{number:02}:00Z"),
    })
}

async fn page(harness: &Harness) -> Value {
    let reply = harness
        .call(Who::Admin, OVERVIEW, json!({ "cluster": PRODUCTION }))
        .await;
    data(&reply).clone()
}

async fn page_of(harness: &Harness, namespaces: &str) -> Value {
    let params = json!({ "cluster": PRODUCTION, "namespaces": namespaces });
    data(&harness.call(Who::Admin, OVERVIEW, params).await).clone()
}

async fn workloads(harness: &Harness, kind: &str, status: &str, ready: i32, count: i32) {
    execute(
        harness,
        &format!(
            "INSERT INTO kube_workload (id, cluster_id, namespace, kind, name, uid, ready, wanted, status,
                                        image, system, seen_at)
             SELECT lower('{kind}') || '-' || number, '{PRODUCTION}', 'shop', '{kind}',
                    lower('{kind}') || '-' || number, 'u', {ready}, greatest({ready}, 1), '{status}', 'app:1',
                    false, now()
             FROM generate_series(1, {count}) AS number"
        ),
    )
    .await;
}

fn asked(fake: &Fake, path: &str) -> bool {
    fake.seen().iter().any(|seen| seen.path == path)
}

#[tokio::test]
async fn the_page_of_a_cluster_shows_it_whole_with_every_kind_of_problem_and_without_its_key() {
    let ending = Arc::new(Authority::ending(Utc::now() + TimeDelta::days(10)));
    let fake = Fake::under(&ending, &["127.0.0.1"], office);
    let harness = seeded().await;
    attach(&harness, &fake, "work", "[\"shop\"]").await;
    workloads(&harness, "Job", "failed", 0, 1).await;

    let page = page(&harness).await;
    assert_eq!(page["silent"], Value::Null, "{page}");
    assert_eq!(page["name"], json!("production"));
    assert_eq!(page["metrics"], json!("ok"));
    assert_eq!(
        (&page["denied"], &page["unread"]),
        (&json!([]), &json!([])),
        "{page}"
    );
    assert_eq!(
        page["account"],
        json!({ "own": false, "access": "work", "namespaces": ["shop"], "secrets": false,
                "terminal": false,
                "granted": { "see": true, "change": true, "secrets": false, "terminal": false,
                             "everything": true, "elsewhere": true } })
    );
    assert_eq!(
        page["nodes"],
        json!({ "ready": 2, "total": 3, "rows": [
            { "name": "eu-1", "roles": ["control-plane"], "ready": true, "cpu": 0.25, "memory": 0.5, "pods": 2 },
            { "name": "eu-2", "roles": [], "ready": false, "cpu": null, "memory": null, "pods": 0 },
            { "name": "eu-3", "roles": [], "ready": true, "cpu": 0.5, "memory": 0.875, "pods": 1 },
        ] })
    );
    assert_eq!(page["pods"], json!({ "running": 2, "capacity": null }));
    assert_eq!(
        page["workloads"],
        json!({ "ready": 0, "total": 2, "managed": [{ "by": "flux", "count": 1 }] })
    );

    let problems = page["problems"].as_array().expect("the problems");
    let shown: Vec<(&Value, &Value, &Value)> = problems
        .iter()
        .map(|problem| (&problem["kind"], &problem["name"], &problem["reason"]))
        .collect();
    let reason = |reason: &str| json!(format!("kube.cluster.problem.{reason}"));
    assert_eq!(
        shown,
        [
            (
                &json!("cluster"),
                &json!("production"),
                &reason("authority_ends")
            ),
            (&json!("node"), &json!("eu-2"), &reason("node_not_ready")),
            (&json!("workload"), &json!("job-1"), &reason("job")),
            (&json!("node"), &json!("eu-3"), &reason("node_memory")),
            (
                &json!("workload"),
                &json!("checkout"),
                &reason("out_of_memory")
            ),
        ]
    );
    assert_eq!(problems[1]["since"], json!(LOST));
    assert_eq!(problems[3]["params"], json!({ "percent": 88 }));
    assert_eq!(problems[4]["params"], json!({ "ready": 2, "wanted": 3 }));
    assert_eq!(problems[4]["target"], json!(CHECKOUT));
    assert_eq!(problems[4]["since"], json!(LOST));

    let events = page["events"].as_array().expect("the events");
    assert_eq!(events.len(), 10);
    assert_eq!(events[0]["at"], json!("2026-12-25T17:11:00Z"));
    assert_eq!(
        events[0]["object"],
        json!({ "kind": "Pod", "name": "checkout-11", "namespace": "shop" })
    );
    let message = events[0]["message"].as_str().expect("a text");
    assert!(message.starts_with("out of memoryx"), "{message}");
    assert_eq!(message.len(), 1000);

    let text = page.to_string();
    for secret in [TOKEN, "BEGIN CERTIFICATE", "sealed", "credential"] {
        assert!(!text.contains(secret), "{secret}: {text}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_showing_narrows_the_page_but_the_nodes_and_counts_the_problems_elsewhere() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_workload (id, cluster_id, namespace, kind, name, uid, ready, wanted, status,
                                        image, system, seen_at)
             SELECT 'job-' || place, '{PRODUCTION}', place, 'Job', 'of-' || place, 'u', 0, 1, 'failed',
                    'app:1', place = 'kube-system', now()
             FROM unnest(ARRAY['data', 'kube-system', 'shop']) AS place;
             UPDATE kube_cluster SET namespaces_read = 24, namespaces_total = 30"
        ),
    )
    .await;
    let troubled = |page: &Value| -> Vec<Value> {
        let problems = page["problems"].as_array().expect("the problems");
        let of_node = problems.iter().filter(|one| one["kind"] == json!("node"));
        assert_eq!(of_node.count(), 2, "{page}");
        let workloads = problems
            .iter()
            .filter(|one| one["kind"] == json!("workload"));
        workloads.map(|one| one["name"].clone()).collect()
    };

    let ordinary = page(&harness).await;
    assert_eq!(
        json!(troubled(&ordinary)),
        json!(["of-data", "of-kube-system", "of-shop", "checkout"])
    );
    assert_eq!(ordinary["elsewhere"], json!(0));
    assert_eq!(ordinary["workloads"]["total"], json!(3));
    assert_eq!(
        ordinary["namespaces"],
        json!({ "shown": null, "read": 24, "total": 30 })
    );

    let shop = page_of(&harness, "shop").await;
    assert_eq!(json!(troubled(&shop)), json!(["of-shop", "checkout"]));
    assert_eq!(shop["elsewhere"], json!(2));
    assert_eq!(shop["workloads"]["total"], json!(2));
    assert_eq!(shop["pods"], json!({ "running": 1, "capacity": null }));
    assert_eq!(shop["namespaces"]["shown"], json!(1));
    assert_eq!(shop["nodes"], ordinary["nodes"]);
    assert_eq!(shop["events"].as_array().map(Vec::len), Some(10));
    assert!(asked(&fake, "/api/v1/namespaces/shop/events"));

    let all = page_of(&harness, "*").await;
    assert_eq!(all["workloads"]["total"], json!(5));
    assert_eq!(all["pods"], json!({ "running": 3, "capacity": 330 }));

    let crooked = json!({ "cluster": PRODUCTION, "namespaces": "shop,shop" });
    let refused = harness.call(Who::Admin, OVERVIEW, crooked).await;
    let field = refused.error().and_then(|error| error.fields.first());
    assert_eq!(field.map(|field| field.path.as_str()), Some("namespaces"));
    harness.finish().await;
}

#[tokio::test]
async fn the_warnings_of_the_system_are_among_the_last_events_without_a_choice() {
    let fake = Fake::start(|seen| {
        let told = |place: &str, name: &str, kind: &str| {
            json!({
                "metadata": { "name": name, "namespace": place },
                "involvedObject": { "kind": "Pod", "name": name, "namespace": place },
                "type": kind, "reason": "Told", "count": 1, "lastTimestamp": LOST,
            })
        };
        let ours = told("shop", "web", "Normal");
        let found = match seen.path.as_str() {
            "/api/v1/events" => json!([
                told("kube-system", "etcd", "Warning"),
                told("kube-system", "proxy", "Normal"),
                ours,
            ]),
            "/api/v1/namespaces/shop/events" => json!([ours]),
            _ => return office(seen),
        };
        Answer::Json(200, json!({ "items": found }))
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let ordinary = page(&harness).await;
    for (page, expected) in [
        (ordinary, json!(["etcd", "web"])),
        (
            page_of(&harness, "*").await,
            json!(["etcd", "proxy", "web"]),
        ),
        (page_of(&harness, "shop").await, json!(["web"])),
    ] {
        let events = page["events"].as_array().expect("the events");
        let mut about: Vec<&str> = events
            .iter()
            .filter_map(|event| event["object"]["name"].as_str())
            .collect();
        about.sort_unstable();
        assert_eq!(json!(about), expected);
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_event_about_a_namespace_left_out_is_not_among_the_last_ones() {
    let fake = Fake::start(|seen| {
        let told = |name: &str| {
            json!({
                "metadata": { "name": name, "namespace": "default" },
                "involvedObject": { "kind": "Namespace", "name": name },
                "type": "Warning", "reason": "Told", "count": 1, "lastTimestamp": LOST,
            })
        };
        match seen.path.as_str() {
            "/api/v1/events" | "/api/v1/namespaces/default/events" => {
                Answer::Json(200, json!({ "items": [told("bank"), told("shop")] }))
            }
            _ => office(seen),
        }
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    for (reads, chosen, expected) in [
        (Value::Null, "*", json!(["bank", "shop"])),
        (except(&["bank"]), "*", json!(["shop"])),
        (except(&["bank"]), "default", json!(["shop"])),
        (only(&["default"]), "*", json!([])),
    ] {
        reading(&harness, &reads).await;
        let page = page_of(&harness, chosen).await;
        let events = page["events"].as_array().expect("the events");
        let mut about: Vec<&str> = events
            .iter()
            .filter_map(|event| event["object"]["name"].as_str())
            .collect();
        about.sort_unstable();
        assert_eq!(json!(about), expected, "{reads} {chosen}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn neither_the_page_nor_elsewhere_tells_of_what_keel_may_not_or_does_not_read() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_workload (id, cluster_id, namespace, kind, name, uid, ready, wanted, status,
                                        image, system, seen_at)
             SELECT 'job-' || place, '{PRODUCTION}', place, 'Job', 'of-' || place, 'u', 0, 1, 'failed',
                    'app:1', false, now()
             FROM unnest(ARRAY['blog', 'data']) AS place"
        ),
    )
    .await;
    let without = except(&["data"]);
    let ours = "[\"shop\"]";
    for (rights, reads, chosen, troubled, elsewhere, shown) in [
        ("null", &without, "shop", json!(["checkout"]), 1, 1),
        ("null", &without, "data,shop", json!(["checkout"]), 1, 1),
        ("null", &without, "data", json!([]), 2, 0),
        (ours, &Value::Null, "shop", json!(["checkout"]), 0, 1),
        (ours, &Value::Null, "data", json!([]), 1, 0),
    ] {
        attach(&harness, &fake, "view", rights).await;
        reading(&harness, reads).await;
        let page = page_of(&harness, chosen).await;
        let of_workloads: Vec<&Value> = page["problems"]
            .as_array()
            .expect("the problems")
            .iter()
            .filter(|one| one["kind"] == json!("workload"))
            .map(|one| &one["name"])
            .collect();
        assert_eq!(json!(of_workloads), troubled, "{rights} {chosen}");
        assert_eq!(page["elsewhere"], json!(elsewhere), "{rights} {chosen}");
        assert_eq!(
            page["namespaces"]["shown"],
            json!(shown),
            "{rights} {chosen}"
        );
    }
    assert!(!asked(&fake, "/api/v1/namespaces/data/events"));
    harness.finish().await;
}

#[tokio::test]
async fn a_silent_cluster_and_a_broken_grant_leave_only_what_is_stored() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "work", "null").await;
    execute(
        &harness,
        "UPDATE kube_cluster SET server = 'https://127.0.0.1:1',
                                 error = 'kube.cluster.error.unauthorized: words of the cluster'",
    )
    .await;

    let silent = page(&harness).await;
    assert_eq!(
        silent["silent"],
        json!("kube.cluster.error.unreachable"),
        "{silent}"
    );
    assert_eq!(silent["error"], json!("kube.cluster.error.unauthorized"));
    assert_eq!(silent["account"]["namespaces"], Value::Null);
    assert_eq!(
        (&silent["nodes"], &silent["pods"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(silent["workloads"]["total"], json!(1));
    assert_eq!(
        silent["problems"][0]["reason"],
        json!("kube.cluster.problem.not_ready")
    );
    assert_eq!(
        silent["unread"],
        json!(["nodes", "metrics", "pods", "events", "rights"])
    );

    attach(&harness, &fake, "work", "\"shop\"").await;
    let broken = page(&harness).await;
    assert_eq!(broken["account"], Value::Null, "{broken}");
    assert_eq!(broken["silent"], json!("kube.cluster.error.credential"));
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    harness.finish().await;
}

fn granting(grants: impl Fn(&str, &str, &str) -> bool + Send + Sync + 'static) -> Fake {
    Fake::start(move |seen| {
        if seen.path != REVIEWS {
            return office(seen);
        }
        let asked = &seen.body["spec"]["resourceAttributes"];
        let [verb, resource, part, namespace] = ["verb", "resource", "subresource", "namespace"]
            .map(|part| asked[part].as_str().unwrap_or_default());
        let resource = match part {
            "" => resource.to_owned(),
            part => format!("{resource}/{part}"),
        };
        reviewed(grants(verb, &resource, namespace))
    })
}

async fn granted(harness: &Harness, fake: &Fake, access: &str, namespaces: &str) -> Value {
    attach(harness, fake, access, namespaces).await;
    let page = page(harness).await;
    let granted = &page["account"]["granted"];
    json!([
        { "see": granted["see"], "change": granted["change"], "secrets": granted["secrets"],
          "terminal": granted["terminal"] },
        page["unread"],
    ])
}

async fn left(harness: &Harness, fake: &Fake, access: &str, namespaces: &str) -> Value {
    attach(harness, fake, access, namespaces).await;
    let page = page(harness).await;
    let granted = &page["account"]["granted"];
    json!([granted["everything"], granted["elsewhere"], page["unread"]])
}

fn silent_about(resource: &'static str) -> Fake {
    Fake::start(move |seen| {
        let asked = &seen.body["spec"]["resourceAttributes"];
        if seen.path == REVIEWS && asked["resource"] == resource {
            return Answer::Json(500, json!({ "message": "broken" }));
        }
        office(seen)
    })
}

#[tokio::test]
async fn what_the_cluster_allows_is_told_whatever_was_chosen() {
    let harness = seeded().await;
    let told = |see: bool, change: bool, secrets: bool, terminal: bool| {
        let granted =
            json!({ "see": see, "change": change, "secrets": secrets, "terminal": terminal });
        json!([granted, []])
    };

    let waiting = granting(|verb, resource, _| {
        (verb, resource) != ("update", "services") && !["secrets", "pods/exec"].contains(&resource)
    });
    let answer = granted(&harness, &waiting, "work", "[\"shop\"]").await;
    assert_eq!(
        answer,
        told(true, false, false, false),
        "chosen and not granted"
    );

    let whole = granting(|_, resource, _| resource != "secrets");
    let answer = granted(&harness, &whole, "work", "null").await;
    assert_eq!(answer, told(true, true, false, true), "chosen and granted");

    let homeless = granting(|_, resource, _| resource != "nodes");
    let answer = granted(&harness, &homeless, "view", "null").await;
    assert_eq!(
        answer,
        told(false, true, true, true),
        "a kind without a namespace"
    );

    let former = granting(|_, _, _| true);
    let answer = granted(&harness, &former, "view", "null").await;
    assert_eq!(
        answer,
        told(true, true, true, true),
        "former rights remained"
    );

    let second = granting(|_, _, namespace| namespace == "shop");
    for (access, expected) in [
        ("work", told(false, false, true, true)),
        ("view", told(false, true, true, true)),
    ] {
        let answer = granted(&harness, &second, access, "[\"blog\", \"shop\"]").await;
        assert_eq!(
            answer[0], expected[0],
            "only the second namespace: {access}"
        );
    }

    let any = granting(|verb, resource, _| (verb, resource) == ("*", "*"));
    let answer = granted(&harness, &any, "full", "null").await;
    assert_eq!(
        answer,
        told(false, true, false, false),
        "everything is one right"
    );

    execute(&harness, "UPDATE kube_cluster SET terminal = true").await;
    for (fake, is_held) in [(&second, false), (&former, true)] {
        let answer = granted(&harness, fake, "view", "[\"blog\", \"shop\"]").await;
        assert_eq!(answer[0]["terminal"], json!(is_held), "a chosen terminal");
    }
    harness.finish().await;
}

#[tokio::test]
async fn rights_left_beyond_the_choice_are_told_and_the_widest_choice_asks_of_none() {
    let harness = seeded().await;
    let shop = "[\"shop\"]";
    let admin = granting(|_, _, _| true);
    let worker = granting(|_, resource, _| resource != "*");
    let applied = granting(|verb, resource, namespace| {
        !["*", "secrets", "pods/exec"].contains(&resource)
            && (["get", "list"].contains(&verb) || namespace == "shop")
    });
    let listed = json!({ "verb": "list", "group": "apps", "resource": "deployments" });
    let former = Fake::start(move |seen| match seen.path.as_str() {
        REVIEWS => reviewed(seen.body["spec"]["resourceAttributes"] == listed),
        _ => office(seen),
    });
    let narrow = granting(|_, _, namespace| namespace == "shop");
    for (case, fake, access, namespaces, everything, elsewhere) in [
        ("admin", &admin, "work", "null", true, None),
        ("worker", &worker, "work", "null", false, None),
        ("admin", &admin, "work", shop, true, Some(true)),
        ("admin", &admin, "full", shop, true, Some(true)),
        ("worker", &worker, "work", shop, false, Some(true)),
        ("applied", &applied, "work", shop, false, Some(false)),
        ("former", &former, "view", shop, false, Some(true)),
        ("narrow", &narrow, "view", shop, false, Some(false)),
    ] {
        assert_eq!(
            left(&harness, fake, access, namespaces).await,
            json!([everything, elsewhere, []]),
            "{case} {access} {namespaces}"
        );
    }

    let owner = granting(|_, _, _| true);
    let answer = left(&harness, &owner, "full", "null").await;
    assert_eq!(answer, json!([null, null, []]));
    let mut stars = owner.seen();
    stars.retain(|seen| seen.body["spec"]["resourceAttributes"]["verb"] == "*");
    assert_eq!(stars.len(), 1, "everything is asked once");
    harness.finish().await;
}

#[tokio::test]
async fn a_right_the_cluster_did_not_tell_of_is_neither_given_nor_refused() {
    let harness = seeded().await;
    assert_eq!(
        granted(&harness, &silent_about("secrets"), "work", "null").await,
        json!([{ "see": true, "change": true, "secrets": null, "terminal": false }, ["rights"]])
    );
    assert_eq!(
        left(&harness, &silent_about("*"), "work", "[\"shop\"]").await,
        json!([null, true, ["rights"]])
    );

    let fake = Fake::start(office);
    assert_eq!(
        granted(&harness, &fake, "work", &namespaces(21)).await,
        json!([{ "see": true, "change": null, "secrets": null, "terminal": null }, ["rights"]])
    );
    harness.finish().await;
}

fn namespaces(count: usize) -> String {
    let names: Vec<String> = (0..count).map(|number| format!("n{number}")).collect();
    json!(names).to_string()
}

#[tokio::test]
async fn reading_is_asked_of_the_whole_cluster_and_every_namespace_takes_one_question_more() {
    let harness = seeded().await;
    let fake = Fake::start(office);
    assert_eq!(
        granted(&harness, &fake, "work", &namespaces(20)).await,
        json!([{ "see": true, "change": true, "secrets": false, "terminal": false }, []])
    );
    let mut reviews = fake.seen();
    reviews.retain(|seen| seen.path == REVIEWS);
    assert!(reviews.len() <= 200, "{}", reviews.len());
    let places = |verb: &str, resource: &str| {
        let mut places: Vec<Value> = reviews
            .iter()
            .map(|seen| &seen.body["spec"]["resourceAttributes"])
            .filter(|asked| asked["verb"] == verb && asked["resource"] == resource)
            .map(|asked| asked["namespace"].clone())
            .collect();
        places.sort_by_key(Value::to_string);
        places.dedup();
        places
    };
    assert_eq!(places("list", "pods"), [Value::Null]);
    assert_eq!(places("list", "ingresses"), [Value::Null]);
    let patched = places("patch", "deployments");
    assert_eq!((patched.len(), patched.last()), (21, Some(&Value::Null)));
    assert_eq!(places("update", "services"), [json!("n0")]);
    harness.finish().await;
}

#[tokio::test]
async fn what_the_account_may_not_read_differs_from_what_was_not_read() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/api/v1/namespaces/shop/events" => Answer::Json(403, json!({ "message": "no" })),
        "/api/v1/namespaces/blog/events" => Answer::Json(200, json!({ "items": [event(1)] })),
        "/api/v1/nodes" => Answer::Json(500, json!({ "message": "broken" })),
        "/apis/metrics.k8s.io/v1beta1/nodes" => Answer::Json(404, json!({})),
        _ => office(seen),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "[\"shop\"]").await;

    let page = page(&harness).await;
    assert_eq!(page["denied"], json!(["pods", "events"]), "{page}");
    assert_eq!(page["unread"], json!(["nodes"]));
    assert_eq!(page["metrics"], json!("absent"));
    assert_eq!(
        (&page["nodes"], &page["pods"], &page["events"]),
        (&Value::Null, &Value::Null, &json!([]))
    );

    attach(&harness, &fake, "view", "[\"blog\", \"shop\"]").await;
    let partly = self::page(&harness).await;
    assert_eq!(partly["denied"], json!(["pods"]), "{partly}");
    assert_eq!(partly["unread"], json!(["nodes", "events"]));
    assert_eq!(partly["events"][0]["object"]["name"], json!("checkout-1"));
    assert!(!asked(&fake, "/api/v1/pods"));
    assert!(!asked(&fake, "/api/v1/events"));
    harness.finish().await;
}

#[tokio::test]
async fn an_event_about_a_secret_takes_the_switch_and_no_place_of_another() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/api/v1/events" => {
            let mut events: Vec<Value> = (0..12).map(event).collect();
            for about in &mut events[2..] {
                about["involvedObject"]["kind"] = json!("Secret");
            }
            Answer::Json(200, json!({ "items": events }))
        }
        _ => office(seen),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    let told = async || {
        let page = page(&harness).await;
        let events = page["events"].as_array().expect("the events");
        let name = |event: &Value| event["object"]["name"].clone();
        events.iter().map(name).collect::<Vec<_>>()
    };
    assert_eq!(told().await, ["checkout-1", "checkout-0"]);
    execute(&harness, "UPDATE kube_cluster SET secrets = true").await;
    let shown = told().await;
    assert_eq!((shown.len(), &shown[0]), (10, &json!("checkout-11")));
    harness.finish().await;
}

#[tokio::test]
async fn a_running_job_and_a_full_rollout_are_no_problems_and_twenty_problems_are_shown() {
    let harness = seeded().await;
    execute(&harness, "DELETE FROM kube_workload").await;
    workloads(&harness, "Job", "progress", 0, 1).await;
    workloads(&harness, "Deployment", "progress", 3, 1).await;
    assert_eq!(page(&harness).await["problems"], json!([]));

    workloads(&harness, "StatefulSet", "failed", 0, 21).await;
    let page = page(&harness).await;
    let problems = page["problems"].as_array().expect("the problems");
    assert_eq!(problems.len(), 20, "{page}");
    harness.finish().await;
}

#[tokio::test]
async fn the_load_of_an_hour_is_its_means_with_the_gaps_left_empty() {
    let harness = seeded().await;
    let left = 300 - harness.clock().now().timestamp() % 300;
    harness.clock().advance(TimeDelta::seconds(left));
    let now = harness.clock().now();
    let ago = |minutes: i64| (now - TimeDelta::minutes(minutes)).to_rfc3339();
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_cluster_load (cluster_id, at, cpu, cpu_samples, memory, memory_samples)
             VALUES ('{PRODUCTION}', '{}', 0.25, 5, NULL, 0), ('{PRODUCTION}', '{}', 0.75, 5, 0.5, 5)",
            ago(10),
            ago(120)
        ),
    )
    .await;
    let reply = harness
        .call(
            Who::Admin,
            LOAD,
            json!({ "cluster": PRODUCTION, "period": "hour" }),
        )
        .await;
    let load = data(&reply);
    let points = load["points"].as_array().expect("the points");
    assert_eq!(points.len(), 12, "{load}");
    assert_eq!(points[0]["at"], load["from"]);
    assert_eq!(points[11]["at"], load["to"]);
    assert_eq!(points[9]["cpu"], json!(0.25));
    assert_eq!(points[9]["memory"], Value::Null);
    let gaps = points.iter().filter(|point| point["cpu"].is_null());
    assert_eq!(gaps.count(), 11);

    let missing = harness
        .call(
            Who::Admin,
            LOAD,
            json!({ "cluster": CHECKOUT, "period": "month" }),
        )
        .await;
    let error = missing.error().expect("a refusal");
    assert_eq!(error.key, "keel.error.not_found");
    harness.finish().await;
}
