use keel::prelude::*;
use keel_testkit::{Harness, Who, tokio};

use crate::fake::{Answer, Fake, Seen};
use crate::objects::{Quick, list, paths, row, rows, searched, table, words};
use crate::reads::{only, reading};
use crate::support::{PRODUCTION, attach, data, execute, names, seeded};

const NODES: &str = "kube.node.list";
const LISTED: &str = "/api/v1/nodes";
const PODS: &str = "/api/v1/pods";
const USAGE: &str = "/apis/metrics.k8s.io/v1beta1/nodes";

fn node(name: &str, ready: &str, cordoned: bool) -> Value {
    json!({
        "apiVersion": "v1", "kind": "Node",
        "metadata": { "name": name, "uid": format!("u-{name}"), "creationTimestamp": "2026-12-25T15:20:00Z",
                      "labels": { "node-role.kubernetes.io/worker": "" } },
        "spec": { "unschedulable": cordoned,
                  "taints": [{ "key": "gpu", "value": "yes", "effect": "NoSchedule" }, { "key": "edge" }] },
        "status": {
            "conditions": [{ "type": "Ready", "status": ready }],
            "allocatable": { "cpu": "3920m", "memory": "8Gi" },
            "capacity": { "cpu": "4", "memory": "16Gi", "pods": "110" },
            "addresses": [{ "type": "InternalIP", "address": "10.0.0.7" }],
            "nodeInfo": { "kubeletVersion": "v1.34.2", "osImage": "Debian 12", "kernelVersion": "6.1.0",
                          "containerRuntimeVersion": "containerd://2.0", "architecture": "arm64" },
        },
    })
}

fn pod(namespace: &str, name: &str, status: &str, node: &str) -> Value {
    row(namespace, name, json!([name, "1/1", status, node]))
}

fn office(seen: &Seen) -> Answer {
    match seen.path.as_str() {
        LISTED => Answer::Json(
            200,
            json!({ "items": [
                node("one", "True", false),
                node("two", "True", true),
                node("three", "False", false),
                node("four", "Unknown", true),
            ] }),
        ),
        "/api/v1/nodes/one" => Answer::Json(200, node("one", "True", true)),
        PODS => {
            let mut pods = vec![
                pod("shop", "web", "Running", "one"),
                pod("kube-system", "dns", "CrashLoopBackOff", "one"),
                pod("shop", "nightly", "Completed", "one"),
            ];
            if !seen.query.contains("fieldSelector") {
                pods.push(pod("shop", "half", "Running", "two"));
            }
            table(&["Name", "Ready", "Status", "Node"], &pods, "")
        }
        USAGE => {
            let used = |name: &str, cpu: &str| json!({ "metadata": { "name": name }, "usage": { "cpu": cpu, "memory": "2Gi" } });
            Answer::Json(
                200,
                json!({ "items": [used("one", "250m"), used("two", "2")] }),
            )
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    }
}

async fn page(harness: &Harness) -> Value {
    let id = format!("{PRODUCTION}/node//one");
    let params = json!({ "id": id, "cluster": PRODUCTION });
    data(&harness.call(Who::Admin, "kube.object.get", params).await).clone()
}

#[tokio::test]
async fn nodes_show_their_state_load_and_pods_from_the_list_of_the_pods() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let quick = Quick::now();
    let found = list(&harness, NODES, json!({})).await;
    assert_eq!(names(rows(&found)), ["four", "one", "three", "two"]);
    let object = format!("{PRODUCTION}/node//one");
    assert_eq!(
        rows(&found)[1],
        json!({
            "id": format!("{object}/u-one"), "object": object, "name": "one", "namespace": null,
            "status": "ready", "roles": "worker", "version": "v1.34.2", "address": "10.0.0.7",
            "cpu": "250 / 3920 m", "memory": "2.0 / 8.0 GiB", "pods": 2,
            "createdAt": "2026-12-25T15:20:00Z",
        })
    );
    let told: Vec<[&Value; 3]> = rows(&found)
        .iter()
        .map(|row| [&row["status"], &row["cpu"], &row["pods"]])
        .collect();
    assert_eq!(
        json!(told),
        json!([
            ["unknown", null, 0],
            ["ready", "250 / 3920 m", 2],
            ["not_ready", null, 0],
            ["cordoned", "2000 / 3920 m", 1],
        ])
    );
    let unready = words(&harness, "kube.node.not_ready", &json!({ "count": 2 }));
    assert_eq!(found["footer"], json!(unready));

    let sorted = json!({ "sort": { "key": "pods", "dir": "desc" } });
    let sorted = list(&harness, NODES, sorted).await;
    assert_eq!(names(&rows(&sorted)[..2]), ["one", "two"]);
    let cordoned = searched(&harness, "en", NODES, "takes no new").await;
    assert_eq!(cordoned, ["two"]);
    list(&harness, "kube.pod.list", json!({})).await;
    let read = paths(&fake).into_iter().filter(|path| path == PODS).count();
    if !quick.is_over() {
        assert_eq!(read, 1, "one snapshot of the pods serves both lists");
    }
    harness.finish().await;
}

#[tokio::test]
async fn nodes_are_listed_without_the_metrics_and_without_the_pods() {
    let harness = seeded().await;
    let silent = Fake::start(|seen| match seen.path.as_str() {
        PODS | USAGE => Answer::Json(500, json!({ "message": "broken" })),
        _ => office(seen),
    });
    attach(&harness, &silent, "view", "null").await;
    let found = list(&harness, NODES, json!({})).await;
    assert_eq!(rows(&found).len(), 4);
    let one = &rows(&found)[1];
    let empty = ["cpu", "memory", "pods"].map(|key| &one[key]);
    assert_eq!(empty, [&Value::Null; 3]);

    let whole = Fake::start(office);
    attach(&harness, &whole, "view", "null").await;
    reading(&harness, &only(&["shop"])).await;
    let found = list(&harness, NODES, json!({})).await;
    let counted: Vec<&Value> = rows(&found).iter().map(|row| &row["pods"]).collect();
    assert_eq!(json!(counted), json!([0, 2, 0, 1]), "{found}");
    execute(&harness, "UPDATE kube_cluster SET reads = NULL").await;

    let narrow = Fake::start(office);
    attach(&harness, &narrow, "view", "[\"shop\"]").await;
    let found = list(&harness, NODES, json!({})).await;
    assert_eq!(rows(&found).len(), 4);
    assert_eq!(rows(&found)[1]["pods"], Value::Null);
    let asked = paths(&narrow);
    assert!(!asked.iter().any(|path| path.contains("pods")), "{asked:?}");

    let closed = Fake::start(|_| Answer::Json(403, json!({})));
    attach(&harness, &closed, "view", "[\"shop\"]").await;
    let refused = list(&harness, NODES, json!({})).await;
    let right = json!({ "verb": "list", "resource": "nodes", "group": "\"\"" });
    let title = words(&harness, "kube.object.refusal.foreign.title", &right);
    assert_eq!(refused["notice"]["title"], json!(title));
    harness.finish().await;
}

#[tokio::test]
async fn the_page_of_a_node_shows_what_it_is_and_the_pods_on_it() {
    let harness = seeded().await;
    let fake = Fake::start(office);
    attach(&harness, &fake, "view", "null").await;
    let shown = page(&harness).await;
    let facts: Vec<[&Value; 2]> = shown["facts"]
        .as_array()
        .expect("the facts")
        .iter()
        .map(|fact| [&fact["key"], &fact["value"]])
        .collect();
    let status = words(&harness, "kube.node.status.cordoned", &json!({}));
    assert_eq!(
        json!(facts),
        json!([
            ["kube.node.fact.status", status],
            ["kube.node.fact.os", "Debian 12"],
            ["kube.node.fact.kernel", "6.1.0"],
            ["kube.node.fact.runtime", "containerd://2.0"],
            ["kube.node.fact.architecture", "arm64"],
            ["kube.node.fact.cpu", "3.92 cores"],
            ["kube.node.fact.memory", "8.0 GiB"],
            ["kube.node.fact.pods", "110"],
            ["kube.node.fact.taints", "gpu=yes:NoSchedule, edge"],
            ["kube.object.fact.pods_ready", "1 / 2"],
        ])
    );
    let object = |rest: &str| format!("{PRODUCTION}/pod/{rest}");
    assert_eq!(
        shown["pods"],
        json!([
            { "name": "dns", "namespace": "kube-system", "ready": false, "node": "one", "createdAt": "2026-12-25T15:20:00Z", "object": object("kube-system/dns") },
            { "name": "web", "namespace": "shop", "ready": true, "node": "one", "createdAt": "2026-12-25T15:20:00Z", "object": object("shop/web") },
        ])
    );
    let asked = fake.seen().into_iter().find(|seen| seen.path == PODS);
    let query = asked.expect("the pods were asked for").query;
    assert!(query.contains("spec.nodeName%3Done"), "{query}");

    reading(&harness, &only(&["shop"])).await;
    let shown = page(&harness).await;
    assert_eq!(names(shown["pods"].as_array().expect("the pods")), ["web"]);
    let left_out = shown["facts"]
        .as_array()
        .expect("the facts")
        .iter()
        .find(|fact| fact["key"] == "kube.object.fact.pods_left_out");
    assert_eq!(left_out.map(|fact| &fact["value"]), Some(&json!("1")));
    assert_eq!(shown["leftOut"], json!(["events"]));
    let events = json!("events");
    let denied = shown["denied"].as_array().expect("the denied parts");
    assert!(!denied.contains(&events), "{denied:?}");
    let home = json!({ "key": "kube.object.fact.events_left_out", "value": "default" });
    let is_said = |fact: &Value| ["key", "value"].iter().all(|part| fact[part] == home[part]);
    let facts = shown["facts"].as_array().expect("the facts");
    assert!(facts.iter().any(is_said), "{facts:?}");
    execute(&harness, "UPDATE kube_cluster SET reads = NULL").await;

    let narrow = Fake::start(office);
    attach(&harness, &narrow, "view", "[\"shop\"]").await;
    let shown = page(&harness).await;
    assert_eq!(shown["pods"], json!([]));
    let denied = shown["denied"].as_array().expect("the denied parts");
    assert!(denied.contains(&json!("pods")), "{denied:?}");
    assert!(denied.contains(&events), "{denied:?}");
    assert_eq!(shown["leftOut"], json!([]));
    assert!(!paths(&narrow).iter().any(|path| path == PODS));
    harness.finish().await;
}
