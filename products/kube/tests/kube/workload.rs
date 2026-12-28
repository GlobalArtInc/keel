use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::system::{AuditEvent, AuditOutcome};
use keel::types::Scope;
use keel_testkit::{Harness, HttpOptions, PRINCIPAL_HEADER, TestHttp, Who, tokio};

use crate::fake::{Answer, Fake, Seen};
use crate::objects::{Quick, list, row, table};
use crate::support::{PRODUCTION, attach, data, execute, journal, seeded};

const GET: &str = "kube.workload.get";
const SCALE: &str = "kube.workload.scale";
const RESTART: &str = "kube.workload.restart";
const DELETE_POD: &str = "kube.workload.pod.delete";
const ROLLBACK: &str = "kube.workload.rollback";
const CHECKOUT: &str = "00000000000000000000000011";
const JOB: &str = "00000000000000000000000014";
const PROXY: &str = "00000000000000000000000013";
const DEPLOYMENT: &str = "/apis/apps/v1/namespaces/shop/deployments/checkout";
const POD: &str = "/api/v1/namespaces/shop/pods/checkout-1";
const PODS: &str = "/api/v1/pods";
const HERE: &str = "[\"shop\", \"kube-system\"]";
const PAUSE: Duration = Duration::from_millis(20);
const SOON: Duration = Duration::from_secs(10);

struct Shop {
    flux: bool,
    replicas: AtomicU64,
}

impl Shop {
    fn new(flux: bool) -> Self {
        Self {
            flux,
            replicas: AtomicU64::new(3),
        }
    }

    fn answer(&self, seen: &Seen) -> Answer {
        let list = |items: Value| {
            Answer::Json(
                200,
                json!({ "kind": "PartialObjectMetadataList", "items": items }),
            )
        };
        match (seen.method.as_str(), seen.path.as_str()) {
            ("GET", DEPLOYMENT) => Answer::Json(200, self.deployment()),
            ("GET", "/api/v1/namespaces/shop/pods") => {
                list(json!([pod("checkout-1", "r3"), pod("stranger-1", "r9")]))
            }
            ("GET", "/apis/apps/v1/namespaces/shop/replicasets") => {
                list(json!([version(3, "3.8.1"), version(2, "3.8.0")]))
            }
            ("GET", "/api/v1/namespaces/shop/events") => {
                Answer::Json(403, json!({ "message": "events are not for you" }))
            }
            ("PATCH", path) if path.ends_with("/checkout/scale") => {
                let asked = seen.body["spec"]["replicas"].as_u64().expect("a number");
                self.replicas.store(asked, Ordering::SeqCst);
                Answer::Json(200, json!({}))
            }
            ("PATCH", DEPLOYMENT) | ("DELETE", POD) => Answer::Json(200, json!({})),
            ("GET", path) if path.ends_with("/checkout-1/log") => Answer::Log(
                format!(
                    "2026-12-25T10:00:00Z ready\u{1b}[2J\n2026-12-25T10:00:01Z {}\n",
                    "x".repeat(20_000)
                ),
                true,
            ),
            _ => Answer::Json(404, json!({ "message": "not found" })),
        }
    }

    fn deployment(&self) -> Value {
        let replicas = self.replicas.load(Ordering::SeqCst);
        let labels = if self.flux {
            json!({ "kustomize.toolkit.fluxcd.io/name": "apps",
                    "kustomize.toolkit.fluxcd.io/namespace": "flux-system" })
        } else {
            json!({})
        };
        json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {
                "name": "checkout", "namespace": "shop", "uid": "u1", "generation": 1, "labels": labels,
                "annotations": { "deployment.kubernetes.io/revision": "3" },
            },
            "spec": {
                "replicas": replicas,
                "selector": { "matchLabels": { "app": "checkout" } },
                "strategy": { "type": "RollingUpdate" },
                "template": template("3.8.1"),
            },
            "status": { "observedGeneration": 1, "replicas": replicas, "readyReplicas": 2,
                        "updatedReplicas": replicas },
        })
    }
}

fn template(version: &str) -> Value {
    json!({ "spec": { "containers": [{
        "name": "app",
        "image": format!("registry.example.com/shop/checkout:{version}"),
        "env": [{ "name": "PASSWORD", "value": "words-of-the-owner" }],
        "resources": { "limits": { "memory": "256Mi" } },
    }] } })
}

fn version(number: i64, tag: &str) -> Value {
    json!({
        "metadata": {
            "name": format!("checkout-{number}"), "namespace": "shop", "uid": format!("r{number}"),
            "annotations": { "deployment.kubernetes.io/revision": number.to_string() },
            "ownerReferences": [{ "uid": "u1", "controller": true }],
        },
        "spec": { "template": template(tag) },
    })
}

fn pod(name: &str, owner: &str) -> Value {
    json!({
        "metadata": { "name": name, "namespace": "shop", "uid": "p1",
                      "ownerReferences": [{ "uid": owner, "controller": true }] },
        "spec": { "nodeName": "one\u{202e}" },
        "status": {
            "phase": "Running",
            "containerStatuses": [{
                "name": "app", "ready": false, "started": false, "restartCount": 6,
                "state": { "waiting": { "reason": "CrashLoopBackOff" } },
                "lastState": { "terminated": { "reason": "OOMKilled", "exitCode": 137 } },
            }],
        },
    })
}

fn shop(flux: bool) -> Fake {
    let shop = Shop::new(flux);
    Fake::start(move |seen| shop.answer(seen))
}

fn changes(fake: &Fake) -> Vec<Seen> {
    fake.seen()
        .into_iter()
        .filter(|seen| seen.method != "GET")
        .collect()
}

async fn working(fake: &Fake) -> Harness {
    let harness = seeded().await;
    attach(&harness, fake, "work", HERE).await;
    harness
}

async fn refused(harness: &Harness, function: &str, params: Value) -> String {
    let reply = harness.call(Who::Admin, function, params).await;
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("{function} answered {:?}", reply.data()));
    match error.fields.first() {
        Some(field) => field.key.clone().unwrap_or_default(),
        None => error.key.clone(),
    }
}

fn audited(function: &str, matches: impl Fn(&AuditEvent) -> bool) -> AuditEvent {
    journal()
        .into_iter()
        .find(|event| event.function == function && matches(event))
        .unwrap_or_else(|| panic!("there is no audit of {function}"))
}

#[tokio::test]
async fn the_page_shows_what_answered_and_says_what_did_not() {
    let fake = shop(true);
    let harness = working(&fake).await;

    let reply = harness
        .call(Who::Admin, GET, json!({ "id": CHECKOUT }))
        .await;
    let page = data(&reply);
    assert_eq!(page["live"], json!(true), "{page}");
    assert_eq!(page["cluster"], json!("production"));
    assert_eq!(page["replicas"], json!(3));
    assert_eq!(page["troubles"][0]["key"], json!("out_of_memory"), "{page}");
    assert_eq!(page["troubles"][0]["container"], json!("app"));
    assert_eq!(page["podsTotal"], json!(1), "{page}");
    assert!(!page.to_string().contains("words-of-the-owner"), "{page}");
    assert_eq!(page["pods"][0]["node"], json!("one"));
    assert_eq!(page["pods"][0]["restarts"], json!(6));
    assert_eq!(page["events"], json!([]));
    assert_eq!(
        page["eventsReason"],
        json!("kube.cluster.error.forbidden"),
        "{page}"
    );
    assert_eq!(page["usageReason"], json!("kube.cluster.error.metrics"));
    assert_eq!(page["versions"][0]["current"], json!(true), "{page}");
    assert_eq!(page["versions"][1]["images"][0]["version"], json!("3.8.0"));
    assert_eq!(page["resources"][0]["memoryLimit"], json!("256Mi"));
    assert_eq!(page["strategy"]["way"], json!("RollingUpdate"));
    assert_eq!(page["manager"]["tool"], json!("flux"));
    assert_eq!(
        page["actions"],
        json!(["restart", "scale", "delete_pod", "rollback"])
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_silent_cluster_leaves_the_last_known_state_and_the_time_it_was_seen() {
    let fake = shop(true);
    let harness = working(&fake).await;
    execute(
        &harness,
        "UPDATE kube_cluster SET server = 'https://127.0.0.1:1'",
    )
    .await;

    let reply = harness
        .call(Who::Admin, GET, json!({ "id": CHECKOUT }))
        .await;
    let page = data(&reply);
    assert_eq!(page["live"], json!(false), "{page}");
    assert_eq!(page["reason"], json!("kube.cluster.error.unreachable"));
    assert_eq!(page["status"], json!("progress"));
    assert_eq!((&page["ready"], &page["wanted"]), (&json!(2), &json!(3)));
    assert_eq!(page["images"][0]["version"], json!("3.8.1"));
    assert!(page["seenAt"].is_string(), "{page}");

    let key = refused(&harness, RESTART, json!({ "id": CHECKOUT })).await;
    assert_eq!(key, "kube.workload.error.not_sent");
    harness.finish().await;
}

#[tokio::test]
async fn a_level_that_only_looks_and_a_foreign_namespace_are_refused_before_the_cluster_is_asked() {
    let fake = shop(false);
    let harness = working(&fake).await;
    let asked = json!({ "id": CHECKOUT });

    attach(&harness, &fake, "view", HERE).await;
    let key = refused(&harness, RESTART, asked.clone()).await;
    assert_eq!(key, "kube.workload.error.view_only");
    attach(&harness, &fake, "full", "[\"blog\"]").await;
    let key = refused(&harness, RESTART, asked.clone()).await;
    assert_eq!(key, "kube.workload.error.namespace");
    attach(&harness, &fake, "view", "[\"blog\"]").await;
    let page = harness.call(Who::Admin, GET, asked).await;
    assert_eq!(data(&page)["live"], json!(false));
    assert_eq!(
        data(&page)["reason"],
        json!("kube.workload.error.namespace")
    );
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());

    let told = audited(
        RESTART,
        |event| matches!(&event.outcome, AuditOutcome::Failed { error } if error.key == "kube.workload.error.view_only"),
    );
    assert_eq!(told.params["namespace"], json!("shop"));
    harness.finish().await;
}

#[tokio::test]
async fn a_managed_workload_is_changed_only_when_asked_so_and_the_row_follows_at_once() {
    let fake = shop(true);
    let harness = working(&fake).await;
    execute(&harness, "UPDATE kube_workload SET manager = NULL").await;

    let mut asked = json!({ "id": CHECKOUT, "replicas": 7 });
    let key = refused(&harness, SCALE, asked.clone()).await;
    assert_eq!(key, "kube.workload.error.managed");
    assert!(changes(&fake).is_empty());

    asked["managed"] = json!(true);
    let done = harness.call(Who::Admin, SCALE, asked).await;
    assert_eq!(data(&done)["wanted"], json!(7));
    let sent = changes(&fake);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].body["spec"]["replicas"], json!(7));
    let row = format!("SELECT wanted::text FROM kube_workload WHERE id = '{CHECKOUT}'");
    assert_eq!(harness.database().rows(&row).await, ["7"]);

    let told = audited(SCALE, |event| {
        event.params["to"] == json!(7) && event.outcome.is_committed()
    });
    assert_eq!(told.principal.login, Who::Admin.login());
    assert_eq!(told.subject.as_deref(), Some(CHECKOUT));
    assert_eq!(told.params["from"], json!(3));
    assert_eq!(told.params["cluster"], json!("production"));
    assert_eq!(told.params["kind"], json!("Deployment"));
    assert_eq!(told.params["name"], json!("checkout"));
    assert_eq!(told.params["managed"], json!("Flux"));
    harness.finish().await;
}

#[tokio::test]
async fn a_source_that_may_not_be_read_is_said_and_stops_what_it_would_undo() {
    let shop = Shop::new(false);
    let fake = Fake::start(move |seen| match seen.path.as_str() {
        "/apis/argoproj.io/v1alpha1/applications" => {
            Answer::Json(403, json!({ "message": "not for you" }))
        }
        _ => shop.answer(seen),
    });
    let harness = working(&fake).await;
    let page = harness
        .call(Who::Admin, GET, json!({ "id": CHECKOUT }))
        .await;
    assert_eq!(data(&page)["manager"], Value::Null);
    assert_eq!(
        data(&page)["managerReason"],
        json!("kube.workload.source.partial")
    );
    let asked = json!({ "id": CHECKOUT, "replicas": 4, "managed": true });
    let key = refused(&harness, SCALE, asked).await;
    assert_eq!(key, "kube.workload.error.source");
    assert!(changes(&fake).is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_read_only_key_does_none_of_the_actions_and_the_cluster_is_not_asked() {
    let fake = shop(false);
    let harness = working(&fake).await;
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    for (function, params) in [
        (RESTART, json!({ "id": CHECKOUT })),
        (SCALE, json!({ "id": CHECKOUT, "replicas": 1 })),
        (
            DELETE_POD,
            json!({ "id": CHECKOUT, "pod": "checkout-1", "uid": "p1" }),
        ),
        (ROLLBACK, json!({ "id": CHECKOUT, "number": 2 })),
    ] {
        let reply = harness.call_as_principal(&reader, function, params).await;
        let error = reply.error().expect("a refusal");
        assert_eq!(error.key, "keel.error.token_read_only", "{function}");
        let told = audited(
            function,
            |event| matches!(&event.outcome, AuditOutcome::Failed { error } if error.key == "keel.error.token_read_only"),
        );
        assert_eq!(told.params["name"], json!("checkout"));
        let asked = match function {
            SCALE => told.params["to"] == json!(1),
            ROLLBACK => told.params["to"] == json!(2),
            DELETE_POD => told.params["pod"] == json!("checkout-1"),
            _ => true,
        };
        assert!(asked, "{function}: {}", told.params);
    }
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    harness.finish().await;
}

#[tokio::test]
async fn a_kind_without_a_number_of_pods_and_a_number_out_of_bounds_are_not_sent() {
    let fake = shop(false);
    let harness = working(&fake).await;
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_workload (id, cluster_id, namespace, kind, name, uid, ready, wanted, status,
                                        image, system, seen_at)
             VALUES ('{JOB}', '{PRODUCTION}', 'shop', 'Job', 'import', 'u4', 0, 1, 'progress', 'import:1',
                     false, now())"
        ),
    )
    .await;
    let key = refused(&harness, SCALE, json!({ "id": PROXY, "replicas": 2 })).await;
    assert_eq!(key, "kube.workload.error.kind");
    let key = refused(&harness, RESTART, json!({ "id": JOB })).await;
    assert_eq!(key, "kube.workload.error.kind");
    let key = refused(&harness, SCALE, json!({ "id": CHECKOUT, "replicas": 1001 })).await;
    assert_eq!(key, "keel.schema.maximum");
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    harness.finish().await;
}

#[tokio::test]
async fn a_lost_answer_is_told_and_the_request_is_not_sent_again() {
    let shop = Shop::new(false);
    let fake = Fake::start(move |seen| match seen.method.as_str() {
        "PATCH" => Answer::Torn,
        _ => shop.answer(seen),
    });
    let harness = working(&fake).await;
    let key = refused(&harness, SCALE, json!({ "id": CHECKOUT, "replicas": 5 })).await;
    assert_eq!(key, "kube.workload.error.lost");
    assert_eq!(changes(&fake).len(), 1);
    let told = audited(
        SCALE,
        |event| matches!(&event.outcome, AuditOutcome::Failed { error } if error.key == "kube.workload.error.lost"),
    );
    assert_eq!(
        (&told.params["from"], &told.params["to"]),
        (&json!(3), &json!(5))
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_second_action_on_a_workload_waits_for_no_one_and_is_refused_until_the_first_ends() {
    let shop = Shop::new(false);
    let gate = Arc::new(AtomicBool::new(false));
    let opened = Arc::clone(&gate);
    let fake = Fake::start(move |seen| {
        while seen.method == "PATCH" && !opened.load(Ordering::SeqCst) {
            thread::sleep(PAUSE);
        }
        shop.answer(seen)
    });
    let harness = working(&fake).await;
    let asked = json!({ "id": CHECKOUT });
    let (first, second) = tokio::join!(harness.call(Who::Admin, RESTART, asked.clone()), async {
        while changes(&fake).is_empty() {
            tokio::time::sleep(PAUSE).await;
        }
        let key = refused(&harness, RESTART, asked.clone()).await;
        gate.store(true, Ordering::SeqCst);
        key
    });
    assert_eq!(second, "kube.workload.error.busy");
    data(&first);
    data(&harness.call(Who::Admin, RESTART, asked).await);
    let marks: Vec<Value> = changes(&fake)
        .iter()
        .map(|seen| seen.body["spec"]["template"]["metadata"]["annotations"].clone())
        .collect();
    assert_eq!(marks.len(), 2, "{marks:?}");
    assert_ne!(marks[0], marks[1], "each restart changes the workload");
    harness.finish().await;
}

#[tokio::test]
async fn a_right_the_cluster_has_not_given_yet_is_told_and_other_refusals_keep_their_words() {
    let shop = Shop::new(false);
    let fake = Fake::start(move |seen| {
        let text = match (seen.method.as_str(), seen.path.as_str()) {
            ("GET", _) => return shop.answer(seen),
            (_, path) if path.ends_with("/scale") => "exceeded quota: small",
            _ => "User \"keel\" cannot patch resource \"deployments\" in API group \"apps\"",
        };
        Answer::Json(403, json!({ "message": text }))
    });
    let harness = working(&fake).await;
    let refusal = "kube.workload.error.refused";
    for (own, expected) in [(false, refusal), (true, "kube.object.action.waiting")] {
        execute(
            &harness,
            &format!("UPDATE kube_cluster SET own_account = {own}"),
        )
        .await;
        for (function, params, expected) in [
            (RESTART, json!({ "id": CHECKOUT }), expected),
            (ROLLBACK, json!({ "id": CHECKOUT, "number": 2 }), expected),
            (SCALE, json!({ "id": CHECKOUT, "replicas": 5 }), refusal),
        ] {
            let key = refused(&harness, function, params).await;
            assert_eq!(key, expected, "{function} {own}");
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_pod_that_is_gone_when_it_is_deleted_is_named_and_not_the_workload() {
    let shop = Shop::new(false);
    let fake = Fake::start(move |seen| match seen.method.as_str() {
        "DELETE" => Answer::Json(404, json!({ "message": "not found" })),
        _ => shop.answer(seen),
    });
    let harness = working(&fake).await;
    let asked = json!({ "id": CHECKOUT, "pod": "checkout-1", "uid": "p1" });
    let key = refused(&harness, DELETE_POD, asked).await;
    assert_eq!(key, "kube.workload.error.pod");
    harness.finish().await;
}

async fn listings(harness: &Harness, fake: &Fake) -> usize {
    list(harness, "kube.pod.list", json!({})).await;
    let seen = fake.seen();
    seen.iter().filter(|seen| seen.path == PODS).count()
}

#[tokio::test]
async fn the_list_of_the_pods_is_read_anew_after_every_way_to_delete_a_pod() {
    let shop = Shop::new(false);
    let fake = Fake::start(
        move |seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("GET", PODS) => {
                let cells = json!(["checkout-1", "1/1", "Running"]);
                let rows = [row("shop", "checkout-1", cells)];
                table(&["Name", "Ready", "Status"], &rows, "")
            }
            ("GET", POD) => {
                let mut pod = pod("checkout-1", "r3");
                pod["apiVersion"] = json!("v1");
                pod["kind"] = json!("Pod");
                Answer::Json(200, pod)
            }
            _ => shop.answer(seen),
        },
    );
    let harness = working(&fake).await;
    let quick = Quick::now();
    assert_eq!(listings(&harness, &fake).await, 1);
    let read = listings(&harness, &fake).await;
    if !quick.is_over() {
        assert_eq!(read, 1, "one snapshot serves");
    }

    let asked = json!({ "id": CHECKOUT, "pod": "checkout-1", "uid": "p1" });
    data(&harness.call(Who::Admin, DELETE_POD, asked).await);
    assert_eq!(listings(&harness, &fake).await, read + 1);

    let asked = json!({ "ids": [format!("{PRODUCTION}/pod/shop/checkout-1/p1")] });
    let answer = harness.call(Who::Admin, "kube.object.delete", asked).await;
    assert_eq!(data(&answer)["deleted"], json!(1));
    assert_eq!(listings(&harness, &fake).await, read + 2);
    harness.finish().await;
}

#[tokio::test]
async fn only_the_pod_that_was_seen_is_deleted_and_only_an_earlier_version_comes_back() {
    let fake = shop(true);
    let harness = working(&fake).await;
    let pod = |uid: &str| json!({ "id": CHECKOUT, "pod": "checkout-1", "uid": uid });
    let number = |number: i64| json!({ "id": CHECKOUT, "number": number });
    let managed = |number: i64| json!({ "id": CHECKOUT, "number": number, "managed": true });

    let key = refused(&harness, DELETE_POD, pod("p0")).await;
    assert_eq!(key, "kube.workload.error.pod_changed");
    let key = refused(&harness, ROLLBACK, managed(3)).await;
    assert_eq!(key, "kube.workload.error.version_current");
    let key = refused(&harness, ROLLBACK, managed(1)).await;
    assert_eq!(key, "kube.workload.error.version");
    assert!(changes(&fake).is_empty());

    data(&harness.call(Who::Admin, DELETE_POD, pod("p1")).await);
    data(
        &harness
            .call(Who::Admin, RESTART, json!({ "id": CHECKOUT }))
            .await,
    );
    let key = refused(&harness, ROLLBACK, number(2)).await;
    assert_eq!(key, "kube.workload.error.managed");
    data(&harness.call(Who::Admin, ROLLBACK, managed(2)).await);
    let sent = changes(&fake);
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[0].path, POD);
    assert_eq!(sent[0].body["preconditions"]["uid"], json!("p1"));
    assert_eq!(sent[1].path, DEPLOYMENT);
    assert_eq!(sent[1].query, "fieldManager=keel");
    let image = &sent[2].body["spec"]["template"]["spec"]["containers"][0]["image"];
    assert_eq!(*image, json!("registry.example.com/shop/checkout:3.8.0"));
    let told = audited(ROLLBACK, |event| {
        event.params["to"] == json!(2) && event.outcome.is_committed()
    });
    assert_eq!(told.params["from"], json!(3));
    harness.finish().await;
}

async fn served(harness: &Harness) -> TestHttp {
    harness
        .http_with(HttpOptions {
            sse_keep_alive: Duration::from_millis(200),
            ..HttpOptions::default()
        })
        .await
}

fn log_of(pod: &str, container: &str) -> String {
    format!("/api/v1/x/kube/workload.log?id={CHECKOUT}&pod={pod}&container={container}&tail=50")
}

#[tokio::test]
async fn the_log_of_a_foreign_pod_and_of_a_foreign_container_is_not_asked_for() {
    let fake = shop(false);
    let harness = working(&fake).await;
    let http = served(&harness).await;
    for (pod, container, key) in [
        ("stranger-1", "app", "kube.workload.error.pod"),
        ("checkout-1", "other", "kube.workload.error.container"),
    ] {
        let answer = http.get(Who::Admin, &log_of(pod, container)).await;
        assert_eq!(answer.status, 422, "{}", answer.body);
        assert!(answer.body.contains(key), "{}", answer.body);
    }
    assert!(!fake.seen().iter().any(|seen| seen.path.ends_with("/log")));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn an_open_log_ends_with_the_right_of_its_reader_and_with_the_access_of_the_cluster() {
    let fake = shop(false);
    let harness = working(&fake).await;
    let http = served(&harness).await;
    let admin = [(PRINCIPAL_HEADER, Who::Admin.login())];

    let mut log = http.stream(&log_of("checkout-1", "app"), &admin).await;
    assert_eq!(log.status(), 200);
    let first = log.next_event().await.json();
    assert_eq!(first["text"], json!("ready\u{1b}[2J"));
    assert_eq!(first["level"], json!("info"));
    let long = log.next_event().await.json();
    let length = long["text"].as_str().map_or(0, str::len);
    assert!((16_000..=16 << 10).contains(&length), "{length}");
    let mark = log.next_event().await.json();
    assert_eq!(mark["level"], json!("warn"));
    let asked = fake
        .seen()
        .into_iter()
        .find(|seen| seen.path.ends_with("/checkout-1/log"))
        .expect("the log was asked for");
    assert!(asked.query.contains("tailLines=50"), "{}", asked.query);
    let told = audited("kube.workload.log", |event| {
        event.params["cluster"] == json!("production")
    });
    assert_eq!(told.params["namespace"], json!("shop"));
    assert_eq!(told.params["name"], json!("checkout"));
    assert_eq!(told.params["pod"], json!("checkout-1"));

    execute(
        &harness,
        &format!("UPDATE kube_cluster SET access = 'view' WHERE id = '{PRODUCTION}'"),
    )
    .await;
    let end = log.next_event().await.json();
    assert_eq!(end["level"], json!("error"));
    assert_eq!(
        end["text"],
        json!("The access to the cluster changed, the log is closed")
    );
    assert!(log.closes_within(SOON).await, "the access has changed");

    let mut log = http.stream(&log_of("checkout-1", "app"), &admin).await;
    for _ in 0..3 {
        log.next_event().await;
    }
    execute(&harness, "ALTER TABLE kube_cluster RENAME TO kube_away").await;
    let end = log.next_event().await.json();
    execute(&harness, "ALTER TABLE kube_away RENAME TO kube_cluster").await;
    assert_eq!(
        end["text"],
        json!("The access to the cluster could not be checked again, the log is closed")
    );
    assert!(log.closes_within(SOON).await, "the access is not known");

    let mut log = http.stream(&log_of("checkout-1", "app"), &admin).await;
    assert_eq!(log.status(), 200);
    log.next_event().await;
    execute(
        &harness,
        "UPDATE keel_principal SET level = 'user' WHERE login = 'admin'",
    )
    .await;
    assert!(log.closes_within(SOON).await, "the right is taken away");
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
