use std::time::Duration;

use keel::prelude::*;
use keel::sdk::system::AuditOutcome;
use keel::types::{ErrorCode, Scope};
use keel_testkit::{Harness, HttpOptions, PRINCIPAL_HEADER, Who, tokio};

use crate::fake::{Answer, Fake, REVIEWS, Seen};
use crate::object_yaml::key;
use crate::objects::{list, row, rows, table};
use crate::support::{PRODUCTION, STAGING, attach, data, execute, journal, seeded};

const GET: &str = "kube.object.get";
const LOG: &str = "kube.pod.log";
const DELETE: &str = "kube.object.delete";
const PODS: &str = "/api/v1/namespaces/shop/pods";
const APPLICATIONS: &str = "/apis/argoproj.io/v1alpha1/applications";
const CHECKOUT: &str = "00000000000000000000000011";
const VALUE: &str = "words-of-the-owner";
const SOON: Duration = Duration::from_secs(10);

fn head(name: &str, more: Value) -> Value {
    let mut head = json!({
        "name": name, "namespace": "shop", "uid": format!("u-{name}"),
        "creationTimestamp": "2026-12-25T15:20:00Z",
        "annotations": { "kubectl.kubernetes.io/last-applied-configuration": VALUE },
    });
    for (key, value) in more.as_object().expect("the metadata") {
        head[key.as_str()] = value.clone();
    }
    head
}

fn owned_by(version: &str, kind: &str, name: &str) -> Value {
    json!([{ "apiVersion": version, "kind": kind, "name": name, "uid": "o1", "controller": true }])
}

fn pod(name: &str, metadata: Value) -> Value {
    json!({
        "apiVersion": "v1", "kind": "Pod", "metadata": head(name, metadata),
        "spec": {
            "nodeName": "one", "serviceAccountName": "orders",
            "initContainers": [{ "name": "migrate", "image": "shop/migrate:1" }],
            "containers": [{ "name": "app", "image": "shop/checkout:3.8.1",
                             "ports": [{ "containerPort": 8080, "protocol": "TCP", "name": "http" }],
                             "env": [{ "name": "PASSWORD", "value": VALUE }],
                             "resources": { "requests": { "cpu": "100m", "memory": "256Mi" },
                                            "limits": { "memory": "512Mi" } } }],
        },
        "status": {
            "phase": "Running", "podIP": "10.42.0.7", "qosClass": "Burstable",
            "conditions": [{ "type": "Ready", "status": "False", "reason": "ContainersNotReady",
                             "message": "app is\u{202e} not ready\n", "lastTransitionTime": "2026-12-25T15:21:00Z" }],
            "containerStatuses": [{
                "name": "app", "ready": false, "restartCount": 6,
                "state": { "waiting": { "reason": "CrashLoopBackOff" } },
                "lastState": { "terminated": { "reason": "Error", "exitCode": 1, "finishedAt": "2026-12-25T15:22:00Z" } },
            }],
        },
    })
}

fn endpoint(name: &str, ready: bool) -> Value {
    json!({ "conditions": { "ready": ready }, "nodeName": "one",
            "targetRef": { "kind": "Pod", "name": name } })
}

fn printed(cells: &[(&str, &str, &str)]) -> Answer {
    let rows: Vec<Value> = cells
        .iter()
        .map(|(name, ready, status)| row("shop", name, json!([name, ready, status])))
        .collect();
    table(&["Name", "Ready", "Status"], &rows, "")
}

fn shop(seen: &Seen) -> Answer {
    let found = |value: Value| Answer::Json(200, value);
    if seen.path == PODS {
        let rows = ["web-a", "web-c"].map(|name| row("shop", name, json!([name])));
        return table(&["Name"], &rows, "");
    }
    if seen.query.contains("includeObject") {
        let name = seen.path.rsplit('/').next().unwrap_or_default();
        let cells = json!([name, "0/1", "CrashLoopBackOff", "4 (2m ago)"]);
        let columns = ["Name", "Ready", "Status", "Restarts"];
        return table(&columns, &[row("shop", name, cells)], "");
    }
    match seen.path.as_str() {
        "/api/v1/namespaces/shop/pods/checkout-1" => found(pod(
            "checkout-1",
            json!({
                "labels": { "app": "checkout", "pod-template-hash": "7d9f" },
                "ownerReferences": owned_by("apps/v1", "ReplicaSet", "checkout-7d9f"),
            }),
        )),
        "/api/v1/namespaces/shop/pods/import-1" => found(pod(
            "import-1",
            json!({ "ownerReferences": owned_by("batch/v1", "Job", "import") }),
        )),
        "/api/v1/namespaces/shop/services/web" => found(json!({
            "apiVersion": "v1", "kind": "Service",
            "metadata": head("web", json!({ "labels": { "kustomize.toolkit.fluxcd.io/name": "apps" } })),
            "spec": { "type": "NodePort", "clusterIP": "10.43.0.9", "selector": { "app": "web" },
                      "ports": [{ "port": 80, "targetPort": "http", "nodePort": 30080 }] },
        })),
        "/api/v1/namespaces/shop/services/away" => found(json!({
            "apiVersion": "v1", "kind": "Service", "metadata": head("away", json!({})),
            "spec": { "type": "ExternalName", "externalName": "db.example.com" },
        })),
        "/apis/discovery.k8s.io/v1/namespaces/shop/endpointslices" => {
            let slice = |name: &str, service: &str, ends: Value| {
                let labels = json!({ "labels": { "kubernetes.io/service-name": service } });
                json!({ "metadata": head(name, labels), "endpoints": ends })
            };
            let both = json!([endpoint("web-a", true), endpoint("web-b", false)]);
            found(json!({ "items": [
                slice("web-1", "web", both),
                slice("web-2", "web", json!([endpoint("web-a", true)])),
                slice("other-1", "other", json!([endpoint("other-a", true)])),
            ] }))
        }
        "/api/v1/namespaces/shop/configmaps/settings" => found(json!({
            "apiVersion": "v1", "kind": "ConfigMap", "metadata": head("settings", json!({})),
            "data": { "app.ini": VALUE },
        })),
        "/apis/networking.k8s.io/v1/namespaces/shop/ingresses/web" => found(json!({
            "apiVersion": "networking.k8s.io/v1", "kind": "Ingress", "metadata": head("web", json!({})),
            "spec": {
                "ingressClassName": "nginx",
                "rules": [{ "host": "shop.example.com", "http": { "paths": [{
                    "path": "/", "backend": { "service": { "name": "web", "port": { "number": 80 } } },
                }] } }],
                "tls": [{ "hosts": ["shop.example.com"], "secretName": "shop-tls" }],
            },
        })),
        "/api/v1/namespaces/shop/events" if seen.query.contains("ConfigMap") => {
            found(json!({ "items": [{
                "metadata": { "name": "e1", "namespace": "shop" },
                "involvedObject": { "apiVersion": "v1", "kind": "ConfigMap", "name": "settings", "uid": "u-settings" },
                "type": "Warning", "reason": "Odd", "message": "look here", "count": 3,
                "lastTimestamp": "2026-12-25T16:00:00Z",
            }] }))
        }
        "/api/v1/namespaces/shop/events" if seen.query.contains("kind%3DService%2C") => {
            let told = |second: usize| {
                json!({
                    "metadata": { "name": format!("e{second}"), "namespace": "shop" },
                    "involvedObject": { "apiVersion": "v1", "kind": "Service", "name": "web", "uid": "u-web" },
                    "reason": "Synced", "message": format!("turn {second}"),
                    "lastTimestamp": format!("2026-12-25T16:00:{second:02}Z"),
                })
            };
            found(json!({ "items": (0..60).map(told).collect::<Vec<_>>() }))
        }
        "/api/v1/namespaces/shop/events" | "/apis/batch/v1/namespaces/shop/jobs" => {
            Answer::Json(403, json!({ "message": "not for you" }))
        }
        path if path.ends_with("/checkout-1/log") => {
            Answer::Log("2026-12-25T10:00:00Z ready\n".to_owned(), true)
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    }
}

fn address(rest: &str) -> String {
    format!("{PRODUCTION}/{rest}")
}

async fn page(harness: &Harness, rest: &str) -> Value {
    let params = json!({ "id": address(rest), "cluster": PRODUCTION });
    let page = data(&harness.call(Who::Admin, GET, params).await).clone();
    assert!(!page.to_string().contains(VALUE), "{page}");
    page
}

fn fact<'p>(page: &'p Value, key: &str) -> &'p Value {
    page["facts"]
        .as_array()
        .expect("the facts")
        .iter()
        .find(|fact| fact["key"] == json!(format!("kube.object.fact.{key}")))
        .unwrap_or_else(|| panic!("no fact {key}: {page}"))
}

fn reasons(page: &Value) -> [&Value; 4] {
    ["yaml", "edit", "delete", "logs"].map(|action| {
        let offer = &page["actions"][action];
        assert_eq!(offer["allowed"], json!(offer["reason"].is_null()));
        &offer["reason"]
    })
}

#[tokio::test]
async fn the_page_of_a_pod_shows_what_answered_and_names_what_is_closed() {
    let fake = Fake::start(shop);
    let harness = seeded().await;
    attach(&harness, &fake, "work", "null").await;

    let shown = page(&harness, "pod/shop/checkout-1").await;
    assert_eq!(shown["object"], json!(address("pod/shop/checkout-1")));
    assert_eq!(
        shown["id"],
        json!(address("pod/shop/checkout-1/u-checkout-1"))
    );
    assert_eq!(
        shown["cluster"],
        json!({ "id": PRODUCTION, "name": "production" })
    );
    assert_eq!(
        (&shown["kind"], &shown["createdAt"], &shown["refusal"]),
        (&json!("Pod"), &json!("2026-12-25T15:20:00Z"), &Value::Null)
    );
    assert_eq!(
        shown["status"],
        json!({ "key": "crashing", "tone": "danger", "text": null, "code": "CrashLoopBackOff",
                "word": "kube.pod.status.crashing", "count": null })
    );
    assert_eq!(shown["restarts"], json!(4), "as the list prints it");
    assert_eq!(shown["readiness"], json!({ "ready": 0, "total": 1 }));
    let account = fact(&shown, "service_account");
    assert_eq!(account["value"], json!("orders"));
    assert_eq!(
        account["open"]["params"]["id"],
        json!(address("service_account/shop/orders"))
    );
    assert_eq!(fact(&shown, "quality")["value"], json!("Burstable"));
    assert_eq!(
        shown["owner"],
        json!({ "kind": "Deployment", "name": "checkout",
                "open": { "screen": "kube.workload.get", "params": { "id": CHECKOUT } } })
    );
    assert_eq!(fact(&shown, "pod_address")["value"], json!("10.42.0.7"));
    let node = &fact(&shown, "node")["open"];
    assert_eq!(node["screen"], json!(GET));
    assert_eq!(node["params"]["id"], json!(address("node//one")));
    assert_eq!(
        shown["containers"][1],
        json!({ "name": "app", "image": "shop/checkout:3.8.1", "ready": false, "restarts": 6,
                "status": "waiting", "reason": "CrashLoopBackOff", "init": false,
                "state": { "word": "kube.object.view.container.startsAgain", "tone": "danger" },
                "cpuRequest": 0.1, "memoryRequest": 256 << 20, "memoryLimit": 512 << 20,
                "ports": [{ "name": "http", "port": 8080, "protocol": "TCP" }],
                "lastEnd": { "reason": "Error", "word": "kube.pod.status.failed", "code": 1,
                             "at": "2026-12-25T15:22:00Z" } })
    );
    assert_eq!(
        (&shown["ports"], &shown["phase"]),
        (&json!([]), &json!("Running"))
    );
    assert_eq!(shown["conditions"][0]["message"], json!("app is not ready"));
    assert_eq!(
        shown["labels"][0],
        json!({ "name": "app", "value": "checkout" })
    );
    assert_eq!(
        (&shown["events"], &shown["denied"], &shown["unread"]),
        (&json!([]), &json!(["events"]), &json!([]))
    );
    assert_eq!(
        json!(reasons(&shown)),
        json!([null, "kube.object.action.kind", null, null])
    );

    let run = page(&harness, "pod/shop/import-1").await;
    assert_eq!(
        run["owner"],
        json!({ "kind": "Job", "name": "import", "open": null })
    );
    assert_eq!(run["denied"], json!(["events", "owner"]));
    harness.finish().await;
}

#[tokio::test]
async fn a_pod_has_one_state_in_the_list_and_on_its_page() {
    const PODS: [(&str, &str, &str); 9] = [
        ("broken", "0/1", "CreateContainerConfigError"),
        ("done", "0/1", "Completed"),
        ("evicted", "0/1", "Evicted"),
        ("greedy", "0/1", "OOMKilled"),
        ("half", "1/2", "Running"),
        ("leaving", "1/1", "Terminating"),
        ("lost", "1/1", "NodeLost"),
        ("new", "0/1", "Pending"),
        ("web", "1/1", "Running"),
    ];
    let fake = Fake::start(|seen| {
        if seen.path == "/api/v1/pods" {
            return printed(&PODS);
        }
        let name = seen.path.rsplit('/').next().unwrap_or_default();
        let Some(own) = PODS.iter().find(|(own, ..)| *own == name) else {
            return Answer::Json(404, json!({}));
        };
        if seen.query.contains("includeObject") {
            return printed(&[*own]);
        }
        let mut pod = pod(name, json!({}));
        pod["status"] = match name {
            "new" => json!({ "phase": "Pending", "conditions": [{
                "type": "PodScheduled", "status": "False", "reason": "Unschedulable",
                "message": "0/3 nodes are available", "lastTransitionTime": "2026-12-25T15:21:00Z",
            }] }),
            "broken" => json!({ "phase": "Pending", "containerStatuses": [{
                "name": "app", "state": { "waiting": {
                    "reason": "CreateContainerConfigError", "message": "configmap \"db\" not found",
                } },
            }] }),
            _ => json!({ "phase": "Running" }),
        };
        Answer::Json(200, pod)
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let listed = list(&harness, "kube.pod.list", json!({})).await;
    assert_eq!(rows(&listed).len(), PODS.len());
    for row in rows(&listed) {
        let name = row["name"].as_str().expect("a name");
        let status = page(&harness, &format!("pod/shop/{name}")).await["status"].clone();
        assert_eq!(status["key"], row["status"], "{name}");
        let text = match name {
            "new" => json!("0/3 nodes are available"),
            "broken" => json!("configmap \"db\" not found"),
            _ => row["statusText"].clone(),
        };
        assert_eq!(status["text"], text, "{name}");
        let own = PODS.iter().find(|(own, ..)| *own == name);
        assert_eq!(status["code"], json!(own.expect("a pod").2), "{name}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_row_of_a_list_opens_the_page_of_its_object() {
    let harness = seeded().await;
    let http = harness.http().await;
    for entity in ["pod", "service", "config_map", "ingress"] {
        let path = format!("/api/v1/functions/kube.{entity}.list");
        let answer = http.get(Who::Admin, &path).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        let ui = answer.json()["ui"].clone();
        assert_eq!(ui["row_actions"], json!(["open", "delete"]), "{entity}");
        let open = &ui["actions"][0];
        assert_eq!(open["screen"], json!(GET), "{entity}");
        assert_eq!(open["default"], json!(true), "{entity}");
        assert_eq!(
            open["params"],
            json!({ "id": "$object", "cluster": "$screen.params.cluster" })
        );
        let unaddressed = json!({ "eq": ["object", null] });
        assert_eq!(open["hidden_if"], unaddressed);
        let delete = &ui["actions"][1];
        assert_eq!(delete["role"], json!("delete"), "{entity}");
        assert_eq!(delete["function"], json!(DELETE), "{entity}");
        assert_eq!(
            delete["confirm"]["from"],
            json!("kube.object.delete.preview")
        );
        assert_eq!(delete["confirm"]["destructive"], json!(true));
        assert_eq!(delete["hidden_if"], unaddressed);
        assert_eq!(ui["fixed_if"], unaddressed, "{entity}");
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn a_service_a_config_map_and_an_ingress_show_their_own_parts() {
    let fake = Fake::start(shop);
    let harness = seeded().await;
    attach(&harness, &fake, "work", "[\"shop\"]").await;

    let service = page(&harness, "service/shop/web").await;
    assert_eq!(
        service["ports"],
        json!([{ "name": null, "port": 80, "target": "http", "protocol": "TCP", "node": 30080 }])
    );
    assert_eq!(
        service["pods"],
        json!([
            { "name": "web-b", "namespace": "shop", "ready": false, "node": "one", "createdAt": null, "object": address("pod/shop/web-b") },
            { "name": "web-a", "namespace": "shop", "ready": true, "node": "one", "createdAt": "2026-12-25T15:20:00Z", "object": address("pod/shop/web-a") },
        ])
    );
    assert_eq!(fact(&service, "pods_ready")["value"], json!("1 / 2"));
    assert_eq!(service["readiness"], json!({ "ready": 1, "total": 2 }));
    assert_eq!(
        service["status"],
        json!({ "key": "ready", "tone": "success", "text": null, "code": null,
                "word": "kube.object.view.readyPods.one", "count": 1 })
    );
    let events = service["events"].as_array().expect("the events");
    assert_eq!((events.len(), &service["eventsTotal"]), (50, &json!(60)));
    assert_eq!(events[0]["message"], json!("turn 59"));
    let mut slices = fake.seen();
    slices.retain(|seen| seen.path.ends_with("/endpointslices"));
    assert_eq!(slices.len(), 1);
    assert!(
        slices[0].query.contains("service-name%3Dweb"),
        "{}",
        slices[0].query
    );
    let mut listed = fake.seen();
    listed.retain(|seen| seen.path == PODS);
    assert_eq!(listed.len(), 1);
    assert!(
        listed[0].query.contains("labelSelector=app%3Dweb"),
        "{}",
        listed[0].query
    );
    assert_eq!(fact(&service, "selector")["value"], json!("app=web"));
    assert_eq!(
        service["managed"],
        json!({ "by": "flux", "name": "apps", "namespace": null })
    );
    let asked = fake.seen().len();
    let away = page(&harness, "service/shop/away").await;
    assert_eq!(
        fact(&away, "external_name")["value"],
        json!("db.example.com")
    );
    assert_eq!((&away["pods"], &away["unread"]), (&json!([]), &json!([])));
    let empty = ["readiness", "restarts", "status"].map(|key| &away[key]);
    assert_eq!(empty, [&Value::Null; 3]);
    assert_eq!(fake.seen().len(), asked + 5, "its pods are not asked for");

    let map = page(&harness, "config_map/shop/settings").await;
    assert_eq!(
        map["keys"],
        json!([{ "name": "app.ini", "bytes": VALUE.len(), "binary": false }])
    );
    assert_eq!(
        map["events"],
        json!([{ "type": "Warning", "reason": "Odd", "message": "look here", "count": 3,
                 "lastAt": "2026-12-25T16:00:00Z" }])
    );
    assert_eq!(
        json!(reasons(&map)),
        json!([null, null, null, "kube.object.action.kind"])
    );

    let ingress = page(&harness, "ingress/shop/web").await;
    assert_eq!(
        ingress["rules"],
        json!([{ "host": "shop.example.com", "path": "/", "service": "web", "port": "80",
                 "open": { "screen": GET, "params": {
                     "cluster": PRODUCTION, "id": address("service/shop/web") } } }])
    );
    assert_eq!(
        ingress["tls"],
        json!([{ "hosts": ["shop.example.com"], "secret": "shop-tls" }])
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_pods_of_a_service_are_shown_without_ages_when_their_list_is_closed_long_or_late() {
    let harness = seeded().await;
    for name in ["closed", "long", "late"] {
        let fake = Fake::start(move |seen| match (seen.path.as_str(), name) {
            (PODS, "closed") => Answer::Json(403, json!({ "message": "not for you" })),
            (PODS, "long") => {
                let rows: Vec<Value> = (0..499)
                    .map(|number| format!("other-{number}"))
                    .chain(["web-a".to_owned()])
                    .map(|pod| row("shop", &pod, json!([pod])))
                    .collect();
                table(&["Name"], &rows, "more")
            }
            (PODS, _) => Answer::Hold,
            _ => shop(seen),
        });
        attach(&harness, &fake, "work", "[\"shop\"]").await;
        let service = page(&harness, "service/shop/web").await;
        let pods = service["pods"].as_array().expect("the pods");
        let ages: Vec<_> = pods
            .iter()
            .map(|pod| [&pod["name"], &pod["createdAt"]])
            .collect();
        assert_eq!(
            json!(ages),
            json!([["web-b", null], ["web-a", null]]),
            "{name}"
        );
        assert_eq!(service["refusal"], Value::Null, "{name}");
        for part in ["denied", "unread"] {
            let named = service[part].as_array().expect("the parts");
            assert!(!named.contains(&json!("pods")), "{name}, {part}: {named:?}");
        }
        let asked = fake.seen().iter().filter(|seen| seen.path == PODS).count();
        assert_eq!(asked, 1, "{name}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_service_asks_for_no_list_of_pods_without_a_plain_selector_or_pods() {
    let harness = seeded().await;
    let fake = Fake::start(|seen| {
        let service = |name: &str, spec: Value| {
            let metadata = head(name, json!({}));
            let service = json!({ "apiVersion": "v1", "kind": "Service", "metadata": metadata, "spec": spec });
            Answer::Json(200, service)
        };
        match seen.path.as_str() {
            "/api/v1/namespaces/shop/services/bare" => {
                service("bare", json!({ "type": "ClusterIP" }))
            }
            "/api/v1/namespaces/shop/services/idle" => {
                service("idle", json!({ "selector": { "app": "idle" } }))
            }
            "/api/v1/namespaces/shop/services/other" => {
                service("other", json!({ "selector": { "app": "web,tier=front" } }))
            }
            _ => shop(seen),
        }
    });
    attach(&harness, &fake, "work", "[\"shop\"]").await;
    let bare = page(&harness, "service/shop/bare").await;
    assert_eq!([&bare["refusal"], &bare["status"]], [&Value::Null; 2]);
    let idle = page(&harness, "service/shop/idle").await;
    assert_eq!(idle["pods"], json!([]));
    assert_eq!(
        idle["status"],
        json!({ "key": "none", "tone": "warning", "text": null, "code": null,
                "word": "kube.object.view.noReadyPods", "count": 0 })
    );
    let other = page(&harness, "service/shop/other").await;
    assert_eq!(other["pods"][0]["name"], json!("other-a"));
    assert_eq!(other["pods"][0]["createdAt"], Value::Null);
    assert!(fake.seen().iter().all(|seen| seen.path != PODS));
    harness.finish().await;
}

#[tokio::test]
async fn a_node_is_a_link_only_when_the_nodes_are_known_to_be_read() {
    let harness = seeded().await;
    let fake = Fake::start(shop);
    attach(&harness, &fake, "view", "[\"shop\"]").await;
    for (own, nodes, is_open) in [
        ("true", "NULL", true),
        ("false", "4", true),
        ("false", "NULL", false),
    ] {
        let known = format!("UPDATE kube_cluster SET own_account = {own}, nodes = {nodes}");
        execute(&harness, &known).await;
        let pod = page(&harness, "pod/shop/checkout-1").await;
        let node = fact(&pod, "node");
        assert_eq!(node["value"], json!("one"));
        assert_eq!(node["open"].is_object(), is_open, "{known}");
        assert!(fact(&pod, "service_account")["open"].is_object());
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_action_that_is_closed_says_why() {
    let fake = Fake::start(shop);
    let harness = seeded().await;
    let view_only = "kube.workload.error.view_only";
    let namespace = "kube.workload.error.namespace";
    for (access, namespaces, reason) in [
        ("view", "null", view_only),
        ("work", "[\"blog\"]", namespace),
    ] {
        attach(&harness, &fake, access, namespaces).await;
        let shown = page(&harness, "pod/shop/checkout-1").await;
        assert_eq!(
            json!(reasons(&shown)),
            json!([null, "kube.object.action.kind", reason, null]),
            "{access}"
        );
    }

    attach(&harness, &fake, "work", "null").await;
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    let asked = json!({ "id": address("config_map/shop/settings") });
    let reply = harness.call_as_principal(&reader, GET, asked.clone()).await;
    let read_only = "kube.object.action.read_only";
    assert_eq!(
        json!(reasons(data(&reply))),
        json!([null, read_only, read_only, "kube.object.action.kind"])
    );
    reader.scope = Scope::Functions(vec![GET.to_owned()]);
    let reply = harness.call_as_principal(&reader, GET, asked).await;
    let right = "kube.object.action.right";
    assert_eq!(
        json!(reasons(data(&reply))),
        json!([right, right, right, "kube.object.action.kind"])
    );

    let nameless = Fake::start(|seen| match shop(seen) {
        Answer::Json(status, mut object) => {
            object["metadata"]["uid"] = Value::Null;
            Answer::Json(status, object)
        }
        answer => answer,
    });
    attach(&harness, &nameless, "work", "null").await;
    let map = page(&harness, "config_map/shop/settings").await;
    let addressless = "kube.object.error.address";
    assert_eq!(map["id"], json!(address("config_map/shop/settings")));
    assert_eq!(
        json!(reasons(&map)),
        json!([null, null, addressless, "kube.object.action.kind"])
    );
    let ids = json!({ "ids": [map["id"]] });
    let reply = harness.call(Who::Admin, DELETE, ids).await;
    assert_eq!(key(&reply), addressless);
    harness.finish().await;
}

#[tokio::test]
async fn a_terminal_is_offered_only_for_a_pod_and_only_where_the_owner_allowed_it() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/api/v1/namespaces/keel-access/pods/reader" if !seen.query.contains("includeObject") => {
            Answer::Json(200, pod("reader", json!({ "namespace": "keel-access" })))
        }
        _ => shop(seen),
    });
    let harness = seeded().await;
    let pod = "pod/shop/checkout-1";
    let own = json!("kube.object.refusal.terminal_own.text");
    let kind = json!("kube.object.action.kind");
    let off = json!("kube.object.refusal.terminal_off.text");
    let outside = json!("kube.object.refusal.outside.text");
    for (is_on, access, namespaces, rest, reason) in [
        (false, "full", "null", pod, &off),
        (true, "full", "null", pod, &Value::Null),
        (true, "view", "[\"shop\"]", pod, &Value::Null),
        (true, "work", "[\"blog\"]", pod, &outside),
        (true, "full", "null", "config_map/shop/settings", &kind),
        (true, "full", "null", "pod/keel-access/reader", &own),
    ] {
        attach(&harness, &fake, access, namespaces).await;
        let switch = format!("UPDATE kube_cluster SET terminal = {is_on}");
        execute(&harness, &switch).await;
        let offer = page(&harness, rest).await["actions"]["terminal"].clone();
        let expected = json!({ "allowed": reason.is_null(), "reason": reason });
        assert_eq!(offer, expected, "{is_on} {access} {namespaces} {rest}");
    }
    attach(&harness, &fake, "view", "null").await;
    let mut reader = harness.principal(Who::Admin).clone();
    for (scope, reason) in [
        (Scope::ReadOnly, "kube.object.action.read_only"),
        (
            Scope::Functions(vec![GET.to_owned()]),
            "kube.object.action.right",
        ),
    ] {
        reader.scope = scope;
        let asked = json!({ "id": address(pod) });
        let reply = harness.call_as_principal(&reader, GET, asked).await;
        assert_eq!(data(&reply)["actions"]["terminal"]["reason"], json!(reason));
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_action_the_cluster_does_not_allow_is_closed_and_one_it_did_not_tell_of_is_not() {
    let harness = seeded().await;
    let kind = "kube.object.action.kind";
    let waiting = "kube.object.action.waiting";
    let foreign = "kube.object.action.foreign";
    for (own, denied, status, expected) in [
        (true, "update", 201, json!([null, waiting, null, kind])),
        (true, "delete", 201, json!([null, null, waiting, kind])),
        (false, "delete", 201, json!([null, null, foreign, kind])),
        (true, "nothing", 201, json!([null, null, null, kind])),
        (true, "unnamed", 201, json!([null, null, null, kind])),
        (true, "delete", 500, json!([null, null, null, kind])),
    ] {
        let fake = Fake::start(move |seen| {
            if seen.path != REVIEWS {
                return shop(seen);
            }
            let asked = &seen.body["spec"]["resourceAttributes"];
            let is_here = asked["resource"] == "configmaps" && asked["namespace"] == "shop";
            let is_named = denied != "unnamed" || asked["name"] == "settings";
            let allowed = is_here && is_named && asked["verb"] != denied;
            Answer::Json(status, json!({ "status": { "allowed": allowed } }))
        });
        attach(&harness, &fake, "work", "null").await;
        execute(
            &harness,
            &format!("UPDATE kube_cluster SET own_account = {own}"),
        )
        .await;
        let map = page(&harness, "config_map/shop/settings").await;
        assert_eq!(json!(reasons(&map)), expected, "{own} {denied} {status}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_page_tells_the_manager_that_the_deletion_will_find() {
    let application = json!({
        "metadata": { "name": "web", "namespace": "argocd" },
        "spec": { "destination": { "name": "in-cluster" } },
        "status": { "resources": [{ "kind": "ConfigMap", "namespace": "shop", "name": "settings" }] },
    });
    let answer = json!({ "items": [application], "message": "not now" });
    let argo = json!({ "by": "argo", "name": "web", "namespace": "argocd" });
    let (none, part) = (json!([]), json!(["managed"]));
    let source = json!("kube.object.action.source");
    let harness = seeded().await;
    for (status, managed, denied, unread, closed, error) in [
        (
            200,
            &argo,
            &none,
            &none,
            &Value::Null,
            "kube.object.error.managed",
        ),
        (
            403,
            &Value::Null,
            &part,
            &none,
            &source,
            "kube.object.error.source",
        ),
        (
            503,
            &Value::Null,
            &none,
            &part,
            &source,
            "kube.workload.error.not_sent",
        ),
    ] {
        let answer = answer.clone();
        let fake = Fake::start(move |seen| match seen.path.as_str() {
            APPLICATIONS => Answer::Json(status, answer.clone()),
            _ => shop(seen),
        });
        attach(&harness, &fake, "work", "null").await;

        let pod = page(&harness, "pod/shop/checkout-1").await;
        assert_eq!(pod["actions"]["delete"]["allowed"], json!(true), "{status}");
        assert!(!fake.seen().iter().any(|seen| seen.path == APPLICATIONS));

        let map = page(&harness, "config_map/shop/settings").await;
        assert_eq!(&map["managed"], managed, "{status}");
        assert_eq!((&map["denied"], &map["unread"]), (denied, unread));
        assert_eq!([reasons(&map)[1], reasons(&map)[2]], [closed, closed]);

        let ids = json!({ "ids": [map["id"]] });
        let reply = harness.call(Who::Admin, DELETE, ids).await;
        assert_eq!(data(&reply)["results"][0]["error"], json!(error));
        let mut sent = fake.seen();
        sent.retain(|seen| seen.method != "GET" && seen.path != REVIEWS);
        assert!(sent.is_empty(), "{sent:?}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_object_that_is_not_shown_says_why_and_a_secret_is_not_asked_for() {
    let fake = Fake::start(shop);
    let harness = seeded().await;
    attach(&harness, &fake, "full", "null").await;
    for params in [
        json!({ "id": address("secret/shop/key") }),
        json!({ "id": address("secrets./shop/key") }),
        json!({ "id": address("pod/shop") }),
        json!({ "id": address("pod/shop/checkout-1"), "cluster": STAGING }),
    ] {
        let reply = harness.call(Who::Admin, GET, params.clone()).await;
        let code = reply.error().map(|error| error.code);
        assert_eq!(code, Some(ErrorCode::Validation), "{params}");
    }
    attach(&harness, &fake, "view", "[\"blog\"]").await;
    let outside = page(&harness, "pod/shop/checkout-1").await;
    assert_eq!(outside["refusal"]["reason"], json!("outside"));
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());

    attach(&harness, &fake, "view", "null").await;
    let absent = page(&harness, "pod/shop/gone").await;
    assert_eq!(
        absent["refusal"],
        json!({ "reason": "absent", "title": "There is no such object",
                "text": "The cluster has no object with this address. It may have been deleted meanwhile" })
    );
    assert_eq!(
        (&absent["name"], &absent["facts"]),
        (&json!("gone"), &json!([]))
    );
    assert_eq!(
        json!(reasons(&absent)),
        json!(["kube.object.action.unread"; 4].to_vec())
    );

    let closed = Fake::start(|_| Answer::Json(403, json!({ "message": "not for you" })));
    attach(&harness, &closed, "view", "null").await;
    let foreign = page(&harness, "ingress/shop/web").await;
    assert_eq!(foreign["refusal"]["reason"], json!("foreign"));
    execute(&harness, "UPDATE kube_cluster SET own_account = true").await;
    let outdated = page(&harness, "ingress/shop/web").await;
    assert_eq!(outdated["refusal"]["reason"], json!("outdated"));

    let torn = Fake::start(|_| Answer::Torn);
    attach(&harness, &torn, "view", "null").await;
    let silent = page(&harness, "ingress/shop/web").await;
    assert_eq!(silent["refusal"]["reason"], json!("silent"));
    let id = json!({ "id": address("ingress/shop/web") });
    let reseller = harness.call(Who::Reseller, GET, id).await;
    assert_eq!(
        reseller.error().map(|error| error.key.as_str()),
        Some("keel.error.level")
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_page_of_a_receiver_or_a_provider_keeps_its_address_to_itself() {
    let fake = Fake::start(|seen| {
        let found = |value: Value| Answer::Json(200, value);
        let version = "notification.toolkit.fluxcd.io/v1";
        let message = format!("Receiver initialized for path: /hook/{VALUE}");
        match seen.path.as_str() {
            "/apis/notification.toolkit.fluxcd.io/v1/namespaces/shop/receivers/git" => {
                found(json!({
                    "apiVersion": version, "kind": "Receiver", "metadata": head("git", json!({})),
                    "status": {
                        "webhookPath": format!("/hook/{VALUE}"),
                        "conditions": [{ "type": "Ready", "status": "True", "reason": "Succeeded",
                                         "message": message }],
                    },
                }))
            }
            "/apis/notification.toolkit.fluxcd.io/v1/namespaces/shop/providers/chat" => {
                found(json!({
                    "apiVersion": version, "kind": "Provider", "metadata": head("chat", json!({})),
                    "spec": { "type": "slack", "address": format!("https://chat.example.com/{VALUE}") },
                }))
            }
            "/api/v1/namespaces/shop/events" if seen.query.contains("Receiver") => {
                found(json!({ "items": [{
                    "metadata": { "name": "e1", "namespace": "shop" },
                    "involvedObject": { "apiVersion": version, "kind": "Receiver", "name": "git",
                                        "uid": "u-git" },
                    "reason": "Succeeded", "message": message,
                }] }))
            }
            "/api/v1/namespaces/shop/events" => found(json!({ "items": [] })),
            _ => Answer::Json(404, json!({ "message": "not found" })),
        }
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let receiver = page(&harness, "receiver/shop/git").await;
    let condition = &receiver["conditions"][0];
    assert_eq!(
        [&condition["reason"], &condition["message"]],
        [&json!("Succeeded"), &Value::Null]
    );
    let event = &receiver["events"][0];
    assert_eq!(
        [&event["reason"], &event["message"]],
        [&json!("Succeeded"), &json!("")]
    );
    let provider = page(&harness, "provider/shop/chat").await;
    assert_eq!(
        (&provider["kind"], &provider["refusal"]),
        (&json!("Provider"), &Value::Null)
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_object_without_a_namespace_opens_even_when_namespaces_are_chosen() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/apis/scheduling.k8s.io/v1/priorityclasses/urgent" => Answer::Json(
            200,
            json!({
                "apiVersion": "scheduling.k8s.io/v1", "kind": "PriorityClass", "value": 1000,
                "metadata": { "name": "urgent", "uid": "u-urgent", "labels": { "team": "shop" } },
            }),
        ),
        _ => Answer::Json(404, json!({ "message": "not found" })),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "[\"shop\"]").await;

    let shown = page(&harness, "priority_class//urgent").await;
    assert_eq!(
        shown["id"],
        json!(address("priority_class//urgent/u-urgent"))
    );
    assert_eq!(
        [&shown["kind"], &shown["namespace"], &shown["refusal"]],
        [&json!("PriorityClass"), &Value::Null, &Value::Null]
    );
    assert_eq!(shown["labels"][0]["value"], json!("shop"));
    let closed = page(&harness, "volume//disk-1").await;
    assert_eq!(closed["refusal"]["reason"], json!("outside"));
    harness.finish().await;
}

fn log_of(rest: &str) -> String {
    format!("/api/v1/x/kube/pod.log?id={}", address(rest))
}

#[tokio::test]
async fn a_log_is_opened_only_for_a_container_of_a_pod_that_is_seen() {
    let fake = Fake::start(shop);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "[\"shop\"]").await;
    let http = harness.http().await;
    for (rest, status, key) in [
        ("secret/shop/key", 422, "kube.object.error.address"),
        ("service/shop/web", 422, "kube.object.error.no_log"),
        (
            "pod/shop/checkout-1&container=other",
            422,
            "kube.workload.error.container",
        ),
        ("pod/shop/gone", 404, "kube.object.error.gone"),
        ("pod/blog/web-1", 403, "kube.object.refusal.outside.text"),
    ] {
        let answer = http.get(Who::Admin, &log_of(rest)).await;
        assert_eq!(answer.status, status, "{}", answer.body);
        assert!(answer.body.contains(key), "{}", answer.body);
    }
    let map = json!({ "id": address("config_map/blog/settings") });
    let pod = json!({ "ids": [address("pod/blog/web-1/u-web-1")] });
    for (function, params) in [("kube.object.yaml", map), (DELETE, pod)] {
        let reply = harness.call(Who::Admin, function, params).await;
        let code = reply.error().map(|error| error.code);
        assert_eq!(code, Some(ErrorCode::Forbidden), "{function}");
    }
    let reseller = http
        .get(Who::Reseller, &log_of("pod/shop/checkout-1"))
        .await;
    assert_eq!(reseller.status, 403, "{}", reseller.body);
    let seen = fake.seen();
    assert!(
        !seen
            .iter()
            .any(|seen| seen.path.ends_with("/log") || seen.path.contains("/blog/")),
        "{seen:?}"
    );
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn an_open_log_is_named_in_the_audit_and_ends_with_the_access_of_the_cluster() {
    let fake = Fake::start(shop);
    let harness = seeded().await;
    attach(&harness, &fake, "work", "null").await;
    let http = harness
        .http_with(HttpOptions {
            sse_keep_alive: Duration::from_millis(200),
            ..HttpOptions::default()
        })
        .await;
    let admin = [(PRINCIPAL_HEADER, Who::Admin.login())];

    let path = format!("{}&tail=50", log_of("pod/shop/checkout-1"));
    let mut log = http.stream(&path, &admin).await;
    assert_eq!(log.status(), 200);
    assert_eq!(log.next_event().await.json()["text"], json!("ready"));
    let asked = fake
        .seen()
        .into_iter()
        .find(|seen| seen.path.ends_with("/checkout-1/log"))
        .expect("the log was asked for");
    for part in ["container=app", "tailLines=50", "follow=true"] {
        assert!(asked.query.contains(part), "{part}: {}", asked.query);
    }
    let told = journal()
        .into_iter()
        .find(|event| event.function == LOG && event.params["cluster"] == json!("production"))
        .expect("the audit of the log");
    assert!(matches!(told.outcome, AuditOutcome::Committed));
    assert_eq!(
        told.subject.as_deref(),
        Some(address("pod/shop/checkout-1").as_str())
    );
    assert_eq!(
        told.params,
        json!({ "cluster": "production", "clusterId": PRODUCTION, "namespace": "shop",
                "pod": "checkout-1", "container": "app" })
    );

    execute(
        &harness,
        &format!("UPDATE kube_cluster SET access = 'view' WHERE id = '{PRODUCTION}'"),
    )
    .await;
    let end = log.next_event().await.json();
    assert_eq!(
        end["text"],
        json!("The access to the cluster changed, the log is closed")
    );
    assert!(log.closes_within(SOON).await, "the access has changed");

    let path = format!(
        "{}&container=migrate&previous=true&since=2026-12-25T09:00:00Z",
        log_of("pod/shop/checkout-1")
    );
    let mut log = http.stream(&path, &admin).await;
    assert_eq!(log.next_event().await.json()["text"], json!("ready"));
    let last = fake.seen().pop().expect("the last request");
    assert!(last.query.contains("container=migrate"), "{}", last.query);
    for part in ["previous=true", "tailLines=5000", "sinceTime=2026-12-25T09"] {
        assert!(last.query.contains(part), "{part}: {}", last.query);
    }
    assert!(!last.query.contains("follow"), "{}", last.query);
    drop(log);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
