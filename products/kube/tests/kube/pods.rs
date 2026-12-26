use keel::prelude::*;
use keel_testkit::{Who, tokio};

use crate::fake::{Answer, Fake, Seen};
use crate::objects::{list, paths, row, rows, searched, table, words};
use crate::support::{PRODUCTION, attach, names, seeded};

const PODS: &str = "kube.pod.list";
const LISTED: &str = "/api/v1/pods";
const JOBS: &str = "/apis/batch/v1/jobs";
const USAGE: &str = "/apis/metrics.k8s.io/v1beta1/pods";

fn pod(name: &str, ready: &str, status: &str, restarts: Value, node: &str) -> Value {
    let cells = json!([name, ready, status, restarts, "3d", "10.0.0.9", node]);
    row("shop", name, cells)
}

fn owned(mut pod: Value, api: &str, kind: &str, owner: &str) -> Value {
    let metadata = &mut pod["object"]["metadata"];
    metadata["labels"] = json!({ "pod-template-hash": "6d9f7c" });
    metadata["ownerReferences"] = json!([
        { "apiVersion": api, "kind": kind, "name": owner, "uid": format!("o-{owner}"), "controller": true },
    ]);
    pod
}

fn office(seen: &Seen) -> Answer {
    let columns = ["Name", "Ready", "Status", "Restarts", "Age", "IP", "Node"];
    match seen.path.as_str() {
        LISTED => {
            let web = pod("web", "1/1", "Running", json!("12 (5m ago)"), "one");
            let nightly = pod("nightly", "0/1", "Completed", json!(0), "two");
            let mut system = pod("dns", "0/1", "Pending", json!(0), "one");
            system["object"]["metadata"]["namespace"] = json!("kube-system");
            let pods = [
                owned(web, "apps/v1", "ReplicaSet", "web-6d9f7c"),
                owned(nightly, "batch/v1", "Job", "nightly-29"),
                pod("half", "1/2", "Running", json!("0"), "two"),
                pod("new", "0/1", "ContainerCreating", json!("0"), "<none>"),
                pod("greedy", "0/1", "OOMKilled", json!("6"), "one"),
                pod("leaving", "1/1", "Terminating", json!("0"), "one"),
                pod("lost", "1/1", "NodeLost", json!("0"), "three"),
                pod("odd", "0/1", "Evicted\u{202e}", json!("x"), "one"),
                system,
            ];
            table(&columns, &pods, "")
        }
        JOBS => {
            let owner = json!({ "apiVersion": "batch/v1", "kind": "CronJob", "name": "nightly", "uid": "c", "controller": true });
            let job = json!({ "metadata": { "name": "nightly-29", "uid": "o-nightly-29", "ownerReferences": [owner] } });
            Answer::Json(
                200,
                json!({ "kind": "PartialObjectMetadataList", "items": [job] }),
            )
        }
        USAGE => {
            let used = |namespace: &str, name: &str, cpu: &str| {
                let usage = json!({ "cpu": cpu, "memory": "10Mi" });
                json!({ "metadata": { "name": name, "namespace": namespace }, "containers": [{ "usage": usage }, { "usage": usage }] })
            };
            let items = json!([
                used("shop", "web", "9m"),
                used("shop", "half", "1"),
                used("bank", "greedy", "1")
            ]);
            Answer::Json(200, json!({ "items": items }))
        }
        _ => Answer::Json(404, json!({})),
    }
}

fn shown(page: &Value, keys: &[&str]) -> Value {
    rows(page)
        .iter()
        .map(|row| keys.iter().map(|key| row[*key].clone()).collect::<Value>())
        .collect()
}

#[tokio::test]
async fn pods_show_their_state_owner_and_load() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let page = list(&harness, PODS, json!({})).await;
    let keys = [
        "name",
        "status",
        "statusText",
        "owner",
        "node",
        "restarts",
        "cpu",
        "memory",
    ];
    assert_eq!(
        shown(&page, &keys),
        json!([
            ["greedy", "out_of_memory", null, null, "one", 6, null, null],
            [
                "half",
                "not_ready",
                null,
                null,
                "two",
                0,
                "2000 m",
                20_971_520
            ],
            ["leaving", "stopping", null, null, "one", 0, null, null],
            ["lost", "unknown", "NodeLost", null, "three", 0, null, null],
            ["new", "starting", null, null, null, 0, null, null],
            [
                "nightly",
                "finished",
                null,
                "CronJob nightly",
                "two",
                0,
                null,
                null
            ],
            ["odd", "failed", "Evicted", null, "one", null, null, null],
            [
                "web",
                "running",
                null,
                "Deployment web",
                "one",
                12,
                "18 m",
                20_971_520
            ],
        ])
    );
    let unready = words(&harness, "kube.pod.not_ready", &json!({ "count": 5 }));
    let hidden = words(&harness, "kube.object.system", &json!({ "count": 1 }));
    assert_eq!(page["footer"], json!(format!("{unready}. {hidden}")));
    assert_eq!(
        rows(&page)[7]["object"],
        json!(format!("{PRODUCTION}/pod/shop/web"))
    );

    let state = |value: Value| json!({ "filters": [{ "key": "status", "value": value }] });
    let done = list(&harness, PODS, state(json!(["running", "finished"]))).await;
    assert_eq!(names(rows(&done)), ["nightly", "web"]);
    assert_eq!(done["footer"], Value::Null);
    let load = json!({ "sort": { "key": "cpu", "dir": "desc" } });
    let load = list(&harness, PODS, load).await;
    assert_eq!(names(&rows(&load)[..2]), ["half", "web"]);
    assert!(rows(&page).iter().all(|row| row.get("code").is_none()));
    for (lang, search, expected) in [
        ("en", "cronjob", "nightly"),
        ("en", "oomkilled", "greedy"),
        ("en", "ContainerCreating", "new"),
        ("en", "evict", "odd"),
        ("en", "out of memory", "greedy"),
        ("ru", "завершён", "nightly"),
        ("ru", "завершен", "nightly"),
    ] {
        let found = searched(&harness, lang, PODS, search).await;
        assert_eq!(found, [expected], "{lang} {search}");
    }
    assert_eq!(paths(&fake), [LISTED, JOBS, USAGE]);
    harness.finish().await;
}

#[tokio::test]
async fn pods_are_listed_without_the_load_and_the_owners_that_could_not_be_read() {
    let harness = seeded().await;
    for status in [403, 404] {
        let fake = Fake::start(move |seen| match seen.path.as_str() {
            LISTED => office(seen),
            _ => Answer::Json(status, json!({})),
        });
        attach(&harness, &fake, "view", "null").await;

        let page = list(&harness, PODS, json!({})).await;
        assert_eq!(page["notes"], Value::Null, "{status}");
        assert_eq!(
            shown(&page, &["name", "owner", "cpu", "memory"]),
            json!([
                ["greedy", null, null, null],
                ["half", null, null, null],
                ["leaving", null, null, null],
                ["lost", null, null, null],
                ["new", null, null, null],
                ["nightly", "Job nightly-29", null, null],
                ["odd", null, null, null],
                ["web", "Deployment web", null, null],
            ]),
            "{status}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_pod_whose_state_was_not_printed_has_none_and_is_not_counted() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        LISTED => {
            let metadata = json!({ "name": "web", "namespace": "shop", "uid": "u-web" });
            let items = json!([{ "metadata": metadata }]);
            Answer::Json(200, json!({ "kind": "PodList", "items": items }))
        }
        _ => Answer::Json(404, json!({})),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let page = list(&harness, PODS, json!({})).await;
    let keys = ["name", "status", "statusText"];
    assert_eq!(shown(&page, &keys), json!([["web", null, null]]));
    assert_eq!(page["footer"], Value::Null);

    let blank = Fake::start(|seen| match seen.path.as_str() {
        LISTED => {
            let pods = [row("shop", "web", json!(["web", "1/1", ""]))];
            table(&["Name", "Ready", "Status"], &pods, "")
        }
        _ => Answer::Json(404, json!({})),
    });
    attach(&harness, &blank, "view", "null").await;
    let page = list(&harness, PODS, json!({})).await;
    assert_eq!(shown(&page, &keys), json!([["web", "unknown", null]]));
    let unready = words(&harness, "kube.pod.not_ready", &json!({ "count": 1 }));
    assert_eq!(page["footer"], json!(unready));
    harness.finish().await;
}

#[tokio::test]
async fn the_columns_of_the_pods_stand_in_their_order() {
    let harness = seeded().await;
    let http = harness.http().await;

    let list = http
        .get(Who::Admin, &format!("/api/v1/functions/{PODS}"))
        .await;

    assert_eq!(list.status, 200, "{}", list.body);
    let ui = list.json()["ui"].clone();
    let columns = ui["columns"].as_array().expect("the columns");
    let keys: Vec<&Value> = columns.iter().map(|column| &column["key"]).collect();
    let expected = [
        "name",
        "status",
        "namespace",
        "owner",
        "node",
        "restarts",
        "cpu",
        "memory",
        "createdAt",
    ];
    assert_eq!(keys, expected);
    assert_eq!(columns[1]["text_from"], json!("statusText"));
    let options = columns[1]["filter"]["options"].as_array();
    assert_eq!(options.map(Vec::len), Some(10));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
