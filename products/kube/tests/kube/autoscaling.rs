use keel::prelude::*;
use keel_testkit::{Harness, Who, tokio};

use crate::fake::{Answer, Fake, Seen};
use crate::flux::discovered;
use crate::objects::{list, rows, searched};
use crate::reads::{except, reading};
use crate::support::{PRODUCTION, attach, data, names, seeded};

const OVERVIEW: &str = "kube.autoscaling.overview";
const PENDING: &str = "kube.pending_pod.list";
const PODS: &str = "/api/v1/pods";
const HORIZONTAL: &str = "/apis/autoscaling/v2/horizontalpodautoscalers";
const NO_ROOM: &str = "0/3 nodes are available: 3 Insufficient cpu.";

fn pod(namespace: &str, name: &str, day: u32, spec: Value, status: Value) -> Value {
    json!({
        "metadata": {
            "name": name, "namespace": namespace, "uid": format!("u-{name}"),
            "creationTimestamp": format!("2026-12-{day:02}T15:20:00Z"),
            "labels": { "pod-template-hash": "6d9f7c" },
            "ownerReferences": [{
                "apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web-6d9f7c",
                "uid": "o", "controller": true,
            }],
        },
        "spec": spec,
        "status": status,
    })
}

fn office(seen: &Seen) -> Answer {
    let items = |items: Value| Answer::Json(200, json!({ "items": items }));
    match seen.path.as_str() {
        PODS if seen.query.contains("fieldSelector=status.phase%3DPending") => {
            let asks = json!({ "resources": { "requests": { "cpu": "250m", "memory": "128Mi" } } });
            let pulling = json!({ "containerStatuses": [
                { "state": { "waiting": { "reason": "ImagePullBackOff", "message": "Back-off" } } },
            ] });
            let homeless = json!({ "conditions": [{
                "type": "PodScheduled", "status": "False", "reason": "Unschedulable",
                "message": NO_ROOM,
            }] });
            items(json!([
                pod("shop", "young", 25, json!({ "nodeName": "eu-1" }), pulling),
                pod(
                    "shop",
                    "old",
                    20,
                    json!({ "containers": [asks, asks] }),
                    homeless.clone()
                ),
                pod("kube-system", "dns", 22, json!({}), homeless),
            ]))
        }
        HORIZONTAL => items(json!([
            {
                "metadata": { "name": "web", "namespace": "shop", "uid": "h" },
                "spec": { "scaleTargetRef": { "kind": "Deployment", "name": "web" }, "maxReplicas": 5 },
                "status": { "currentReplicas": 5, "conditions": [{
                    "type": "ScalingLimited", "status": "True", "reason": "TooManyReplicas",
                    "message": "the desired replica count is more than the maximum",
                }] },
            },
            { "metadata": { "name": "calm", "namespace": "shop", "uid": "c" },
              "spec": { "maxReplicas": 5 }, "status": { "currentReplicas": 1 } },
        ])),
        _ => Answer::Json(404, json!({ "message": "not found" })),
    }
}

async fn page(harness: &Harness) -> Value {
    let reply = harness
        .call(Who::Admin, OVERVIEW, json!({ "cluster": PRODUCTION }))
        .await;
    data(&reply).clone()
}

#[tokio::test]
async fn the_overview_and_the_list_tell_of_the_same_pods_from_one_reading() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let page = page(&harness).await;
    assert_eq!(
        page["cluster"],
        json!({ "id": PRODUCTION, "name": "production" })
    );
    assert_eq!(page["refusal"], Value::Null, "{page}");
    assert_eq!(
        (&page["denied"], &page["unread"]),
        (&json!([]), &json!([])),
        "{page}"
    );
    let counts = page["counts"].as_array().expect("the counts");
    assert_eq!(counts.len(), 1, "{page}");
    let counted = ["kind", "total", "limited", "broken", "paused"].map(|key| &counts[0][key]);
    assert_eq!(json!(counted), json!(["horizontal", 2, 1, 0, 0]));
    assert_eq!(
        page["attention"],
        json!([{
            "kind": "horizontal", "name": "web", "namespace": "shop",
            "object": format!("{PRODUCTION}/autoscaler/shop/web"), "target": "Deployment web",
            "state": "limited", "text": "the desired replica count is more than the maximum",
            "current": 5, "max": 5,
        }])
    );
    assert_eq!(page["pending"]["total"], json!(3));
    assert_eq!(page["pending"]["unscheduled"], json!(2));
    let pending = page["pending"]["rows"].as_array().expect("the pods");
    assert_eq!(names(pending), ["old", "dns", "young"]);
    assert_eq!(
        pending[0],
        json!({
            "name": "old", "namespace": "shop", "object": format!("{PRODUCTION}/pod/shop/old"),
            "reason": "Unschedulable", "message": NO_ROOM, "cpu": 0.5, "memory": 268_435_456,
            "since": "2026-12-20T15:20:00Z",
        })
    );

    for (chosen, total, waiting, elsewhere) in [("shop", 2, 2, [0, 1]), ("data", 0, 0, [1, 3])] {
        let params = json!({ "cluster": PRODUCTION, "namespaces": chosen });
        let reply = harness.call(Who::Admin, OVERVIEW, params).await;
        let narrow = data(&reply);
        assert_eq!(narrow["counts"][0]["total"], json!(total), "{chosen}");
        assert_eq!(narrow["pending"]["total"], json!(waiting), "{chosen}");
        let told = [&narrow["elsewhere"], &narrow["pending"]["elsewhere"]];
        assert_eq!(json!(told), json!(elsewhere), "{chosen}");
        assert_eq!(narrow["namespaces"]["shown"], json!(1), "{chosen}");
    }

    let listed = list(&harness, PENDING, json!({})).await;
    assert_eq!(names(rows(&listed)), ["old", "young"]);
    for (search, expected) in [("no node yet", "old"), ("imagepullbackoff", "young")] {
        let found = searched(&harness, "en", PENDING, search).await;
        assert_eq!(found, [expected], "{search}");
    }
    let shown = |row: &Value| {
        json!(
            [
                "status", "reason", "message", "cpu", "memory", "owner", "object"
            ]
            .map(|key| row[key].clone())
        )
    };
    assert_eq!(
        shown(&rows(&listed)[0]),
        json!([
            "unscheduled",
            "Unschedulable",
            NO_ROOM,
            "500 m",
            268_435_456,
            "Deployment web",
            format!("{PRODUCTION}/pod/shop/old"),
        ])
    );
    assert_eq!(
        shown(&rows(&listed)[1]),
        json!([
            "image",
            "ImagePullBackOff",
            "Back-off",
            null,
            null,
            "Deployment web",
            format!("{PRODUCTION}/pod/shop/young"),
        ])
    );
    let asked = fake.seen().iter().filter(|seen| seen.path == PODS).count();
    assert_eq!(asked, 1);
    harness.finish().await;
}

#[tokio::test]
async fn what_waits_elsewhere_is_only_what_keel_may_and_does_read() {
    let fake = Fake::start(|seen| {
        let path = seen.path.replace("/namespaces/shop/", "/");
        let is_ours = path != seen.path;
        match office(&Seen {
            path,
            ..seen.clone()
        }) {
            Answer::Json(200, mut body) if is_ours => {
                if let Some(items) = body["items"].as_array_mut() {
                    items.retain(|item| item["metadata"]["namespace"] == json!("shop"));
                }
                Answer::Json(200, body)
            }
            answer => answer,
        }
    });
    let harness = seeded().await;
    let without = except(&["kube-system"]);
    for (rights, reads, chosen, waiting, elsewhere) in [
        ("null", &without, "shop", 2, [0, 0]),
        ("null", &without, "kube-system", 0, [1, 2]),
        ("[\"shop\"]", &Value::Null, "shop", 2, [0, 0]),
        ("[\"shop\"]", &Value::Null, "data", 0, [1, 2]),
    ] {
        attach(&harness, &fake, "view", rights).await;
        reading(&harness, reads).await;
        let params = json!({ "cluster": PRODUCTION, "namespaces": chosen });
        let reply = harness.call(Who::Admin, OVERVIEW, params).await;
        let page = data(&reply);
        assert_eq!(
            page["pending"]["total"],
            json!(waiting),
            "{rights} {chosen}"
        );
        let told = [&page["elsewhere"], &page["pending"]["elsewhere"]];
        assert_eq!(json!(told), json!(elsewhere), "{rights} {chosen}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn refused_pods_leave_the_counts_and_a_refusal_of_everything_closes_the_page() {
    let harness = seeded().await;
    let partly = Fake::start(|seen| match seen.path.as_str() {
        PODS => Answer::Json(403, json!({ "message": "no" })),
        _ => office(seen),
    });
    attach(&harness, &partly, "view", "null").await;
    let part = page(&harness).await;
    assert_eq!(part["refusal"], Value::Null, "{part}");
    assert_eq!(part["denied"], json!(["pods"]));
    assert_eq!(part["counts"][0]["total"], json!(2));
    assert_eq!(
        part["pending"],
        json!({ "total": 0, "unscheduled": 0, "elsewhere": 0, "rows": [] })
    );

    let closed = Fake::start(|_| Answer::Json(403, json!({ "message": "no" })));
    attach(&harness, &closed, "view", "null").await;
    let whole = page(&harness).await;
    assert_eq!(whole["refusal"]["reason"], json!("foreign"), "{whole}");
    assert_eq!(whole["counts"], json!([]));
    harness.finish().await;
}

#[tokio::test]
async fn a_refused_kind_the_cluster_does_not_serve_is_not_named() {
    let harness = seeded().await;
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/apis" => discovered("keda.sh", "scaledobjects", "ScaledObject"),
        path if path.contains("/keda.sh/") || path.contains("/autoscaling.k8s.io/") => {
            Answer::Json(403, json!({ "message": "no" }))
        }
        _ => office(seen),
    });
    attach(&harness, &fake, "view", "null").await;

    let page = page(&harness).await;
    assert_eq!(page["denied"], json!(["scaled_object"]), "{page}");
    assert_eq!(page["unread"], json!([]));
    assert_eq!(page["refusal"], Value::Null);
    let asked = fake
        .seen()
        .iter()
        .filter(|seen| seen.path == "/apis")
        .count();
    assert_eq!(asked, 1);
    harness.finish().await;
}
