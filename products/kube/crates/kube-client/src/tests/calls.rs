use std::collections::BTreeMap;
use std::time::Duration;

use futures::{StreamExt, TryStreamExt};
use serde_json::{Value, json};

use super::server::{Cluster, Reply, Seen, TOKEN, name, shop};
use crate::address::{Name, Namespace, Scope};
use crate::client::Access;
use crate::create::NewObject;
use crate::error::Error;
use crate::logs::LogQuery;
use crate::model::Kind;
use crate::objects::{Object, owners};
use crate::ownership::{Owner, Tool};
use crate::source::Source;
use crate::status::{Trouble, trouble};

fn path(seen: &Seen) -> &str {
    seen.target.split('?').next().unwrap()
}

fn missing() -> Reply {
    Reply::Json(404, json!({ "message": "not found" }))
}

fn list(items: &Value) -> Reply {
    Reply::Json(200, json!({ "items": items }))
}

fn deployment() -> Value {
    json!({
        "apiVersion": "apps/v1",
        "kind": "Deployment",
        "metadata": {
            "name": "checkout", "namespace": "shop", "uid": "u-1", "resourceVersion": "41",
            "labels": { "kustomize.toolkit.fluxcd.io/name": "apps", "kustomize.toolkit.fluxcd.io/namespace": "flux-system" },
            "managedFields": [{ "manager": "kustomize-controller", "time": "2026-12-25T16:58:00Z", "fieldsV1": {} }],
        },
        "spec": {
            "replicas": 3,
            "selector": {
                "matchLabels": { "app": "checkout" },
                "matchExpressions": [{ "key": "tier", "operator": "In", "values": ["web", "api"] }],
            },
            "template": { "spec": { "containers": [{ "name": "checkout", "image": "shop/checkout:3.8.1" }] } },
        },
        "status": { "replicas": 3 },
    })
}

#[test]
fn names_that_would_leave_their_place_in_the_address_are_refused() {
    for text in [
        "", ".", "..", "a/b", "a%2fb", "A", "-a", "a-", "a..b", "a?b", "a b", "\u{e9}",
    ] {
        assert!(Name::parse(text).is_err(), "{text:?}");
        assert!(Namespace::parse(text).is_err(), "{text:?}");
    }
    assert!(Name::parse("storage.example.com").is_ok());
    assert!(Namespace::parse("storage.example.com").is_err());
    assert!(Namespace::parse(&"a".repeat(63)).is_ok());
    assert!(Namespace::parse(&"a".repeat(64)).is_err());
    assert!(Name::parse(&"a".repeat(254)).is_err());
}

#[tokio::test]
async fn rights_are_answered_in_the_order_they_were_asked() {
    let cluster = Cluster::start(|seen| {
        let asked = &seen.json()["spec"]["resourceAttributes"];
        let allowed = asked["verb"] == "list" && asked["namespace"] == "shop";
        Reply::Json(201, json!({ "status": { "allowed": allowed } }))
    });
    let accesses = [
        Access::new("patch", "apps", "deployments").within(&shop()),
        Access::new("list", "", "pods").within(&shop()),
        Access::new("list", "", "pods"),
        Access::new("get", "", "pods")
            .subresource("log")
            .within(&shop()),
    ];
    assert_eq!(
        cluster.client().can_i(&accesses).await,
        Ok(vec![false, true, false, false])
    );
    let silent = Cluster::start(|_| Reply::Json(201, json!({ "status": {} })));
    assert!(silent.client().can_i(&accesses[..1]).await.is_err());
}

#[tokio::test]
async fn missing_metrics_are_none_and_forbidden_ones_an_error() {
    for (status, expected) in [(404, Some(None)), (503, Some(None)), (403, None)] {
        let cluster = Cluster::start(move |_| Reply::Json(status, json!({ "message": "no" })));
        assert_eq!(cluster.client().node_usage().await.ok(), expected);
    }
    let cluster = Cluster::start(|_| {
        list(
            &json!([{ "metadata": { "name": "checkout-1", "namespace": "shop" }, "containers": [
            { "usage": { "cpu": "250m", "memory": "100Mi" } }, { "usage": { "cpu": "500000000n", "memory": "28Mi" } },
        ] }]),
        )
    });
    let usage = cluster
        .client()
        .pod_usage(&Scope::All)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((usage.pods[0].cpu, usage.pods[0].memory), (0.75, 128 << 20));
}

#[tokio::test]
async fn running_pods_are_counted_by_node_and_a_lost_node_says_since_when() {
    let pods = json!({
        "kind": "Table",
        "columnDefinitions": [{ "name": "Name" }, { "name": "Status" }, { "name": "Node", "priority": 1 }],
        "rows": [
            { "cells": ["a", "Running", "one"], "object": { "metadata": { "namespace": "shop" } } },
            { "cells": ["b", "CrashLoopBackOff", "two"], "object": { "metadata": { "namespace": "shop" } } },
            { "cells": ["c", "Terminating", "one"] },
        ],
    });
    let node = |name: &str, ready: &str| {
        json!({ "metadata": { "name": name }, "status": { "conditions": [
            { "type": "Ready", "status": ready, "lastTransitionTime": "2026-12-25T15:20:00Z" },
        ] } })
    };
    let nodes = json!([node("one", "True"), node("two", "Unknown")]);
    let cluster = Cluster::start(move |seen| match path(seen) {
        "/api/v1/pods" => Reply::Json(200, pods.clone()),
        "/api/v1/nodes" => list(&nodes),
        _ => missing(),
    });
    let client = cluster.client();
    let found = client.running_pods().await.unwrap();
    assert_eq!(found.total, 3);
    assert_eq!(
        found.by_node,
        BTreeMap::from([("one".to_owned(), 2), ("two".to_owned(), 1)])
    );
    assert_eq!(found.by_namespace, BTreeMap::from([(shop(), 2)]));
    assert_eq!(
        cluster.seen()[0].target,
        "/api/v1/pods?includeObject=Metadata&fieldSelector=status.phase%3DRunning&limit=500"
    );
    let whole = Cluster::start(|_| list(&json!([{ "metadata": { "name": "a" } }])));
    let unread = whole.client().running_pods().await;
    assert!(matches!(unread, Err(Error::Broken { .. })), "{unread:?}");
    let lost: chrono::DateTime<chrono::Utc> = "2026-12-25T15:20:00Z".parse().unwrap();
    let since: Vec<_> = client
        .nodes()
        .await
        .unwrap()
        .into_iter()
        .map(|node| node.unready_since)
        .collect();
    assert_eq!(since, [None, Some(lost)]);
}

#[tokio::test]
async fn recent_events_come_newest_first_and_name_the_namespace_of_their_object() {
    let event = |name: &str, namespace: &str, at: &str| {
        json!({
            "metadata": { "name": name, "namespace": "default" },
            "involvedObject": { "kind": "Pod", "name": name, "namespace": namespace },
            "lastTimestamp": at,
        })
    };
    let events = json!([
        event("old", "shop", "2026-12-25T15:20:00Z"),
        event("new", "", "2026-12-25T17:36:00Z"),
    ]);
    let cluster = Cluster::start(move |_| list(&events));
    let scope = Scope::Named([shop()].into());
    let found = cluster
        .client()
        .recent_events(&scope, &Scope::All)
        .await
        .unwrap();
    let shown: Vec<_> = found
        .iter()
        .map(|event| (event.name.as_str(), event.namespace.as_deref()))
        .collect();
    assert_eq!(shown, [("new", None), ("old", Some("shop"))]);
    assert_eq!(path(&cluster.seen()[0]), "/api/v1/namespaces/shop/events");
}

#[tokio::test]
async fn the_words_of_an_event_that_may_hold_a_key_are_left_out() {
    let event = |kind: &str, version: Value| {
        json!({
            "metadata": { "name": "e" },
            "involvedObject": { "apiVersion": version, "kind": kind, "name": "git" },
            "reason": "Succeeded",
            "message": "Receiver initialized for path: /hook/hunter2",
        })
    };
    for (kind, version, expected) in [
        ("Receiver", json!("notification.toolkit.fluxcd.io/v1"), ""),
        ("Alert", json!("notification.toolkit.fluxcd.io/v1beta3"), ""),
        ("Provider", Value::Null, ""),
        (
            "Receiver",
            json!("example.com/v1"),
            "Receiver initialized for path: /hook/hunter2",
        ),
    ] {
        let events = json!([event(kind, version.clone())]);
        let cluster = Cluster::start(move |_| list(&events));
        let found = cluster
            .client()
            .recent_events(&Scope::All, &Scope::All)
            .await
            .unwrap();
        assert_eq!(found[0].reason, "Succeeded");
        assert_eq!(found[0].text, expected, "{kind} {version}");
    }
}

#[tokio::test]
async fn pods_are_found_by_the_selector_and_never_by_guessing() {
    let message =
        format!("secret \"db\" not found\nat https://robot:hunter2@example.com/a\n{TOKEN}");
    let state =
        json!({ "waiting": { "reason": "CreateContainerConfigError", "message": message } });
    let made = |name: &str, owner: &str| {
        json!({
            "metadata": { "name": name, "ownerReferences": [{ "uid": owner, "controller": true }] },
            "status": { "containerStatuses": [{ "name": "checkout", "state": state }] },
        })
    };
    let found = json!([
        made("found", "r-1"),
        made("run", "j-1"),
        made("stranger", "r-9")
    ]);
    let set = |uid: &str, owner: &str| {
        json!({ "metadata": { "name": uid, "uid": uid,
                              "ownerReferences": [{ "uid": owner, "controller": true }] } })
    };
    let sets = json!({ "kind": "PartialObjectMetadataList",
                       "items": [set("r-1", "u-1"), set("r-9", "u-9")] });
    let cluster = Cluster::start(move |seen| match path(seen) {
        "/apis/apps/v1/namespaces/shop/deployments/checkout" => Reply::Json(200, deployment()),
        "/apis/apps/v1/namespaces/shop/deployments/blank" => Reply::Json(
            200,
            json!({ "metadata": { "name": "blank" }, "spec": { "selector": {} } }),
        ),
        "/apis/batch/v1/namespaces/shop/cronjobs/backup" => Reply::Json(
            200,
            json!({ "metadata": { "name": "backup", "uid": "c-1" } }),
        ),
        "/apis/batch/v1/namespaces/shop/jobs" => list(&json!([
            { "metadata": { "name": "backup-1", "uid": "j-1", "ownerReferences": [{ "uid": "c-1", "controller": true }] } },
            { "metadata": { "name": "other-1", "ownerReferences": [{ "uid": "c-2", "controller": true }] } },
        ])),
        "/api/v1/namespaces/shop/pods" => list(&found),
        "/apis/apps/v1/namespaces/shop/replicasets" => Reply::Json(200, sets.clone()),
        _ => missing(),
    });
    let client = cluster.client();
    let pods = async |kind, workload| client.pods(kind, &shop(), &name(workload)).await;
    let checkout = pods(Kind::Deployment, "checkout").await.unwrap();
    assert_eq!(checkout.len(), 1);
    assert_eq!(checkout[0].name, "found");
    match trouble(&checkout[0], chrono::Utc::now()) {
        Some(Trouble::ContainerConfig { container, text }) => {
            assert_eq!(container, "checkout");
            let told = "secret \"db\" not found at https://example.com/a ";
            assert!(text.starts_with(told), "{text}");
            assert!(!text.contains(&TOKEN[..8]), "{text}");
        }
        other => panic!("the broken container was not named: {other:?}"),
    }
    assert_eq!(pods(Kind::CronJob, "backup").await.unwrap().len(), 1);
    assert!(matches!(
        pods(Kind::Deployment, "blank").await,
        Err(Error::Broken { .. })
    ));
    let asked: Vec<String> = cluster
        .seen()
        .into_iter()
        .filter(|seen| path(seen) == "/api/v1/namespaces/shop/pods")
        .map(|seen| seen.target.split_once('?').unwrap().1.to_owned())
        .collect();
    assert_eq!(
        asked,
        [
            "labelSelector=app%3Dcheckout%2Ctier+in+%28web%2Capi%29&limit=500",
            "labelSelector=job-name+in+%28backup-1%29&limit=500",
        ]
    );
}

#[tokio::test]
async fn a_pod_tells_whether_it_is_of_the_newest_version() {
    let selector = json!({ "matchLabels": { "app": "checkout" } });
    let workload = move |mark: Value, revision: &str| {
        json!({
            "metadata": { "name": "checkout", "uid": "u-1", "annotations": mark },
            "spec": { "selector": selector }, "status": { "updateRevision": revision },
        })
    };
    let set = |uid: &str, owner: &str, number: &str| {
        json!({ "metadata": {
            "name": uid, "uid": uid, "annotations": { "deployment.kubernetes.io/revision": number },
            "ownerReferences": [{ "uid": owner, "controller": true }],
        } })
    };
    let sets = json!([
        set("r-1", "u-1", "1"),
        set("r-9", "u-9", "2"),
        set("r-2", "u-1", "2")
    ]);
    let sets = json!({ "kind": "PartialObjectMetadataList", "items": sets });
    let pod = |name: &str, set: &str, revision: &str, generation: &str| {
        json!({ "metadata": {
            "name": name, "ownerReferences": [{ "uid": set, "controller": true }],
            "labels": { "controller-revision-hash": revision, "pod-template-generation": generation },
        } })
    };
    let pods = json!([
        pod("new", "r-2", "checkout-2", "7"),
        pod("old", "r-1", "checkout-1", "6"),
        pod("new-0", "u-1", "checkout-2", "7"),
        pod("old-0", "u-1", "checkout-1", "6")
    ]);
    let hidden = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hide = hidden.clone();
    let cluster = Cluster::start(move |seen| match path(seen).rsplit('/').nth(1) {
        Some("deployments") => {
            let mark = json!({ "deployment.kubernetes.io/revision": "2" });
            Reply::Json(200, workload(mark, ""))
        }
        Some("statefulsets") => Reply::Json(200, workload(json!({}), "checkout-2")),
        Some("daemonsets") => {
            let mark = json!({ "deprecated.daemonset.template.generation": "7" });
            Reply::Json(200, workload(mark, ""))
        }
        _ if path(seen).ends_with("/pods") => list(&pods),
        _ if hidden.load(std::sync::atomic::Ordering::SeqCst) => Reply::Json(403, json!({})),
        _ => Reply::Json(200, sets.clone()),
    });
    let client = cluster.client();
    let current = async |kind| {
        let pods = client.pods(kind, &shop(), &name("checkout")).await.unwrap();
        pods.iter().map(|pod| pod.current).collect::<Vec<_>>()
    };
    for kind in [Kind::Deployment, Kind::StatefulSet, Kind::DaemonSet] {
        assert_eq!(current(kind).await, [true, false], "{kind:?}");
    }
    hide.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(matches!(
        client
            .pods(Kind::Deployment, &shop(), &name("checkout"))
            .await,
        Err(Error::Forbidden { .. })
    ));
}

#[tokio::test]
async fn an_edit_replaces_the_version_that_was_read_and_a_new_object_has_none() {
    let cluster = Cluster::start(|seen| match seen.method.as_str() {
        "GET" => Reply::Json(200, deployment()),
        _ => Reply::Json(200, seen.json()),
    });
    let client = cluster.client();
    let object = client
        .get(Kind::Deployment, &shop(), &name("checkout"))
        .await
        .unwrap();
    assert_eq!(object.resource_version(), Some("41"));
    client.dry_run(&object).await.unwrap();
    client.apply(&object).await.unwrap();
    let mut unread = object.into_value();
    let fresh = |value: &Value| NewObject::of(&Kind::Deployment.into(), value.clone());
    assert!(matches!(fresh(&unread), Err(Error::Invalid { .. })));
    unread["metadata"]["resourceVersion"] = json!("");
    let fresh = fresh(&unread).unwrap();
    let unread = Object::new(unread).unwrap();
    for refused in [client.dry_run(&unread).await, client.apply(&unread).await] {
        assert!(matches!(refused, Err(Error::Invalid { .. })));
    }
    client.dry_run_create(&fresh).await.unwrap();
    client.create(&fresh).await.unwrap();

    let place = "/apis/apps/v1/namespaces/shop/deployments";
    let query = "fieldManager=keel&fieldValidation=Strict";
    let expected = [
        ("PUT", format!("{place}/checkout?{query}&dryRun=All"), "41"),
        ("PUT", format!("{place}/checkout?{query}"), "41"),
        ("POST", format!("{place}?{query}&dryRun=All"), ""),
        ("POST", format!("{place}?{query}"), ""),
    ];
    let seen = cluster.seen();
    assert_eq!(seen.len(), 1 + expected.len());
    for (write, (method, target, version)) in seen[1..].iter().zip(expected) {
        assert_eq!((write.method.as_str(), &write.target), (method, &target));
        assert_eq!(write.header("content-type"), Some("application/json"));
        let sent = write.json();
        assert_eq!(sent["metadata"]["resourceVersion"], version);
        assert_eq!(sent.pointer("/metadata/managedFields"), None);
        assert_eq!(sent.get("status"), None);
    }
}

#[test]
fn the_owner_of_a_field_is_found_by_its_place() {
    let mut value = deployment();
    value["spec"]["template"]["spec"]["containers"][0]["command"] = json!(["serve", "--fast"]);
    value["spec"]["template"]["spec"]["containers"][0]["ports"] = json!([{ "containerPort": 80 }]);
    value["metadata"]["finalizers"] = json!(["example.com/a", "example.com/b"]);
    value["metadata"]["managedFields"] = json!([
        {
            "manager": "kustomize-controller", "operation": "Apply", "time": "2026-12-25T16:58:00Z",
            "fieldsType": "FieldsV1",
            "fieldsV1": {
                "f:metadata": {
                    "f:labels": { "f:kustomize.toolkit.fluxcd.io/name": {} },
                    "f:finalizers": { "v:\"example.com/a\"": {} },
                },
                "f:spec": { "f:template": { "f:spec": { "f:containers": {
                    "k:{\"name\":\"checkout\"}": {
                        ".": {}, "f:name": {}, "f:image": {}, "f:command": {},
                        "f:ports": { "k:{\"containerPort\":80,\"protocol\":\"TCP\"}": { ".": {} } },
                    },
                    "k:{\"name\":\"sidecar\"}": { ".": {}, "f:env": {} },
                } } } },
            },
        },
        {
            "manager": "kube-controller-manager", "operation": "Update", "subresource": "scale",
            "fieldsV1": { "f:spec": { "f:replicas": {} } },
        },
        { "manager": "kubectl-edit", "operation": "Update", "fieldsV1": { "f:spec": { "f:replicas": {} } } },
        { "manager": "broken" },
    ]);
    let object = Object::new(value).unwrap();
    let (flux, scaler) = ("kustomize-controller", "kube-controller-manager");
    for (place, expected) in [
        ("/spec/replicas", vec![scaler, "kubectl-edit"]),
        ("/spec", vec![flux, scaler, "kubectl-edit"]),
        (
            "/metadata/labels/kustomize.toolkit.fluxcd.io~1name",
            vec![flux],
        ),
        ("/metadata/labels/app", vec![]),
        ("/metadata/finalizers/0", vec![flux]),
        ("/metadata/finalizers/1", vec![]),
        ("/spec/template/spec/containers/0/image", vec![flux]),
        ("/spec/template/spec/containers/0/command/1", vec![flux]),
        ("/spec/template/spec/containers/0/ports/0", vec![flux]),
        ("/spec/template/spec/containers/0/env", vec![]),
        ("/spec/template/spec/containers/1/image", vec![]),
        ("/spec/paused", vec![]),
    ] {
        let found = owners(&object, place);
        let names: Vec<_> = found.iter().map(|owner| owner.name.as_str()).collect();
        assert_eq!(names, expected, "{place}");
    }
    assert_eq!(
        owners(&object, "/spec/replicas")[0].subresource.as_deref(),
        Some("scale")
    );
}

#[tokio::test]
async fn an_object_outside_the_known_kinds_or_another_one_is_refused() {
    for (field, value) in [
        ("/kind", "Secret"),
        ("/apiVersion", "apps/v1beta1"),
        ("/metadata/namespace", "../kube-system"),
        ("/metadata/name", "a/b"),
    ] {
        let mut object = deployment();
        *object.pointer_mut(field).unwrap() = json!(value);
        assert!(
            matches!(Object::new(object), Err(Error::Invalid { .. })),
            "{field}"
        );
    }
    let cluster = Cluster::start(|_| Reply::Json(200, deployment()));
    let other = cluster
        .client()
        .get(Kind::Deployment, &shop(), &name("payments"))
        .await;
    assert!(matches!(other, Err(Error::Broken { .. })));
}

#[tokio::test]
async fn a_rollback_sends_only_the_pod_template_of_an_own_version() {
    let version = |name: &str, uid: &str, number: &str, image: &str| {
        json!({
            "metadata": {
                "name": name, "annotations": { "deployment.kubernetes.io/revision": number },
                "ownerReferences": [{ "uid": uid, "controller": true }],
            },
            "spec": { "replicas": 0, "template": {
                "metadata": { "labels": { "app": "checkout", "pod-template-hash": "6d9f7c" } },
                "spec": { "containers": [{ "name": "checkout", "image": image }] },
            } },
        })
    };
    let kept = json!([
        version("checkout-a", "u-1", "1", "shop/checkout:3.8.0"),
        version("checkout-b", "u-1", "2", "shop/checkout:3.8.1"),
        version("stranger", "u-9", "3", "evil/image"),
    ]);
    let cluster = Cluster::start(move |seen| match (seen.method.as_str(), path(seen)) {
        ("GET", "/apis/apps/v1/namespaces/shop/replicasets") => list(&kept),
        _ => Reply::Json(200, deployment()),
    });
    let client = cluster.client();
    let (kind, checkout) = (Kind::Deployment, name("checkout"));
    let history = client.history(kind, &shop(), &checkout).await.unwrap();
    let shown: Vec<_> = history
        .iter()
        .map(|kept| (kept.number, kept.current, kept.images[0].as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            (2, true, "shop/checkout:3.8.1"),
            (1, false, "shop/checkout:3.8.0")
        ]
    );
    let strange = client.rollback(kind, &shop(), &checkout, 3).await;
    assert!(matches!(
        strange.unwrap_err().cause(),
        Error::NotFound { .. }
    ));
    client.rollback(kind, &shop(), &checkout, 1).await.unwrap();
    let sent = cluster.seen().pop().unwrap();
    assert_eq!(sent.method, "PATCH");
    assert_eq!(
        sent.json(),
        json!({
            "metadata": { "uid": "u-1" },
            "spec": { "template": {
                "metadata": { "labels": { "app": "checkout" } },
                "spec": { "containers": [{ "name": "checkout", "image": "shop/checkout:3.8.0" }] },
                "$patch": "replace",
            } },
        })
    );
}

#[tokio::test]
async fn secrets_are_listed_without_values_and_read_one_by_one() {
    let entry = json!({ "metadata": {
        "name": "db", "namespace": "shop",
        "annotations": { "kubectl.kubernetes.io/last-applied-configuration": "aHVudGVyMg==" },
        "labels": { "owner": "helm", "name": "redis", "version": "4", "status": "deployed" },
    } });
    let secret = |kind: &str| {
        json!({
            "apiVersion": "v1", "kind": "Secret", "metadata": entry["metadata"], "type": kind,
            "data": { "password": "aHVudGVyMg==", "release": "SDRzSUFBQUE=" },
        })
    };
    let (opaque, release) = (secret("Opaque"), secret("helm.sh/release.v1"));
    let metadata = json!({ "kind": "PartialObjectMetadataList", "items": [entry] });
    let whole = json!({ "kind": "SecretList", "items": [opaque] });
    let cluster = Cluster::start(move |seen| match path(seen) {
        "/api/v1/namespaces/shop/secrets/db" => Reply::Json(200, opaque.clone()),
        "/api/v1/namespaces/shop/secrets/redis" => Reply::Json(200, release.clone()),
        "/api/v1/namespaces/data/secrets" => Reply::Json(200, whole.clone()),
        _ => Reply::Json(200, metadata.clone()),
    });
    let client = cluster.client();
    let listed = client.secrets(&shop()).await.unwrap();
    assert_eq!(listed[0].name, "db");
    assert!(!format!("{listed:?}").contains("aHVudGVyMg"));
    assert_eq!(
        cluster.seen()[0].header("accept"),
        Some("application/json;as=PartialObjectMetadataList;g=meta.k8s.io;v=v1")
    );
    let data = Namespace::parse("data").unwrap();
    assert!(matches!(
        client.secrets(&data).await,
        Err(Error::Broken { .. })
    ));
    let secret = client.secret(&shop(), &name("db")).await.unwrap();
    assert_eq!(secret.data["password"].expose(), b"hunter2");
    assert!(!format!("{secret:?} {:?}", secret.data).contains("hunter2"));

    let releases = client.releases(&Scope::All).await.unwrap();
    assert_eq!(
        (releases[0].name.as_str(), releases[0].revision),
        ("redis", 4)
    );
    let raw = client.release(&shop(), &name("redis")).await.unwrap();
    assert_eq!(raw.expose(), b"SDRzSUFBQUE=");
    assert!(matches!(
        client.release(&shop(), &name("db")).await,
        Err(Error::NotFound { .. })
    ));
}

#[tokio::test]
async fn a_secret_is_the_one_that_was_asked_for_and_its_errors_repeat_nothing() {
    let answer = |own: &str, kind: &str, password: &str| {
        let head = json!({
            "name": own, "namespace": "shop", "uid": "u-1",
            "creationTimestamp": "2026-12-25T15:20:00Z",
            "labels": { "app": "checkout" },
            "annotations": {
                "argocd.argoproj.io/tracking-id": "web:/Secret:shop/db",
                "kubectl.kubernetes.io/last-applied-configuration": "aHVudGVyMg==",
            },
            "ownerReferences": [{
                "apiVersion": "apps/v1", "kind": "Deployment", "name": "checkout",
                "uid": "o-1", "controller": true,
            }],
        });
        let data = json!({ "password": password, "empty": null });
        Reply::Json(
            200,
            json!({
                "apiVersion": "v1", "kind": kind, "metadata": head, "type": "Opaque",
                "immutable": true, "data": data,
            }),
        )
    };
    let cluster = Cluster::start(move |seen| match path(seen).rsplit('/').next() {
        Some("db" | "other") => answer("db", "Secret", "aHVudGVyMg=="),
        Some("map") => answer("map", "ConfigMap", "aHVudGVyMg=="),
        Some("torn") => answer("torn", "Secret", "aHVudGVyMg!"),
        Some("refused") => Reply::Json(403, json!({ "message": "hunter2" })),
        Some("invalid") => {
            let causes = json!([{ "field": "hunter2", "message": "hunter2" }]);
            Reply::Json(
                422,
                json!({ "message": "hunter2", "details": { "causes": causes } }),
            )
        }
        _ => Reply::Json(500, json!({ "message": "hunter2" })),
    });
    let client = cluster.client();
    let secret = client.secret(&shop(), &name("db")).await.unwrap();
    assert_eq!(
        (secret.uid.as_str(), secret.kind.as_str(), secret.immutable),
        ("u-1", "Opaque", true)
    );
    assert!(secret.created_at.is_some());
    assert_eq!(secret.labels["app"], "checkout");
    assert_eq!(secret.owner.unwrap().kind, "Deployment");
    let manager = Owner {
        tool: Tool::ArgoApplication,
        name: "web".to_owned(),
        namespace: None,
    };
    assert_eq!(secret.marked, Some(manager));
    assert_eq!(secret.data["empty"].expose(), b"");

    for (asked, status) in [
        ("other", None),
        ("map", None),
        ("torn", None),
        ("refused", Some(403)),
        ("invalid", Some(422)),
        ("busy", Some(500)),
    ] {
        let error = client.secret(&shop(), &name(asked)).await.unwrap_err();
        assert_eq!(error.status(), status, "{asked}");
        let said = format!("{error} {error:?}");
        assert!(!said.contains("hunter2"), "{said}");
        assert!(!said.contains("aHVudGVyMg"), "{said}");
    }
}

#[tokio::test]
async fn a_log_arrives_by_line_and_ends_with_silence_or_a_refusal() {
    let cluster = Cluster::start(|seen| {
        let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
        match path(seen) {
            "/api/v1/namespaces/shop/pods/quiet/log" => {
                Reply::Hold(format!("{head}6\r\none\ntw\r\n2\r\no\n\r\n").into_bytes())
            }
            "/api/v1/namespaces/shop/pods/done/log" => {
                Reply::Raw(format!("{head}4\r\none\n\r\n0\r\n\r\n").into_bytes())
            }
            "/api/v1/namespaces/shop/pods/torn/log" => {
                Reply::Raw(format!("{head}4\r\none\n\r\n").into_bytes())
            }
            _ => Reply::Json(403, json!({ "message": TOKEN })),
        }
    });
    let client = cluster.hasty_client();
    let query = LogQuery {
        follow: true,
        tail: Some(50),
        ..LogQuery::default()
    };
    let logs = |pod| client.logs(&shop(), &name(pod), &name("checkout"), &query);
    let mut quiet = Box::pin(logs("quiet"));
    assert_eq!(quiet.next().await.unwrap().unwrap().text, "one");
    assert_eq!(quiet.next().await.unwrap().unwrap().text, "two");
    assert_eq!(quiet.next().await, Some(Err(Error::Timeout { sent: true })));
    assert_eq!(quiet.next().await, None);
    let done: Vec<_> = logs("done").try_collect().await.unwrap();
    assert_eq!(done.len(), 1);
    let torn: Vec<_> = logs("torn").collect().await;
    assert!(matches!(
        torn[..],
        [Ok(_), Err(Error::Unreachable { sent: true, .. })]
    ));
    let refused: Vec<_> = logs("secret").collect().await;
    assert!(matches!(refused[..], [Err(Error::Forbidden { .. })]));
    assert_eq!(
        cluster.seen()[0].target,
        "/api/v1/namespaces/shop/pods/quiet/log?container=checkout&follow=true&tailLines=50"
    );
}

#[tokio::test]
async fn the_applications_of_argo_cd_are_read_or_absent() {
    let cluster = Cluster::start(|seen| match path(seen) {
        "/apis/argoproj.io/v1alpha1/namespaces/argocd/applications" => {
            list(&json!([{ "metadata": { "name": "web", "namespace": "argocd" } }]))
        }
        "/apis/argoproj.io/v1alpha1/applications" => Reply::Json(403, json!({})),
        "/apis/argoproj.io/v1alpha1/namespaces/down/applications" => Reply::Json(503, json!({})),
        _ => missing(),
    });
    let client = cluster.client();
    let argocd = Namespace::parse("argocd").unwrap();
    let found = client.applications(&Scope::Named([argocd].into())).await;
    assert_eq!(found.unwrap().unwrap()[0].name, "web");
    assert!(matches!(
        client.applications(&Scope::All).await,
        Err(Error::Forbidden { .. })
    ));
    let down = Scope::Named([Namespace::parse("down").unwrap()].into());
    assert!(client.applications(&down).await.is_err());
    let elsewhere = client.applications(&Scope::Named([shop()].into())).await;
    assert_eq!(elsewhere, Ok(None));
}

#[tokio::test]
async fn the_source_of_a_managed_object_is_read_or_absent() {
    let cluster = Cluster::start(|seen| match path(seen) {
        "/apis/kustomize.toolkit.fluxcd.io/v1/namespaces/flux-system/kustomizations/apps" => {
            Reply::Json(
                200,
                json!({
                    "spec": { "interval": "10m0s", "path": "./apps", "sourceRef": { "kind": "GitRepository", "name": "clusters" } },
                    "status": {
                        "lastAppliedRevision": "main@sha1:ab12",
                        "conditions": [{ "type": "Ready", "status": "True" }],
                        "history": [{ "lastReconciled": "2026-12-25T17:34:00Z" }, { "lastReconciled": "2026-12-25T16:00:00Z" }],
                    },
                }),
            )
        }
        "/apis/source.toolkit.fluxcd.io/v1/namespaces/flux-system/gitrepositories/clusters" => {
            Reply::Json(
                200,
                json!({ "spec": { "url": "https://robot:hunter2@git.example.com/clusters", "ref": { "branch": "main" } } }),
            )
        }
        "/apis/helm.toolkit.fluxcd.io/v2/namespaces/data/helmreleases/redis" => Reply::Json(
            200,
            json!({
                "spec": { "interval": "1h", "chartRef": { "kind": "OCIRepository", "name": "redis", "namespace": "flux-system" } },
                "status": { "history": [{ "chartVersion": "21.0.1" }], "lastAttemptedRevision": "21.0.2" },
            }),
        ),
        "/apis/source.toolkit.fluxcd.io/v1beta2/namespaces/flux-system/ocirepositories/redis" => {
            Reply::Json(
                200,
                json!({ "spec": { "url": "oci://registry.example.com/redis", "ref": { "tag": "21" } } }),
            )
        }
        "/apis/argoproj.io/v1alpha1/namespaces/argocd/applications/storefront" => Reply::Json(
            200,
            json!({
                "spec": { "source": { "repoURL": "git@git.example.com:shop/web.git", "path": "deploy", "targetRevision": "v5" } },
                "status": { "sync": { "status": "OutOfSync", "revision": "cd34" }, "reconciledAt": "2026-12-25T12:06:00Z" },
            }),
        ),
        "/apis/argoproj.io/v1alpha1/namespaces/argocd/applications/hidden" => {
            Reply::Json(403, json!({ "message": "forbidden" }))
        }
        _ => missing(),
    });
    let client = cluster.client();
    let within = async |reads: &Scope, tool, owner: &str, namespace: Option<&str>| {
        let owner = Owner {
            tool,
            name: owner.to_owned(),
            namespace: namespace.map(str::to_owned),
        };
        client.managed_by(&owner, reads).await.unwrap()
    };
    let source = async |tool, owner: &str, namespace: Option<&str>| {
        within(&Scope::All, tool, owner, namespace).await
    };
    let text = |text: &str| Some(text.to_owned());
    assert_eq!(
        source(Tool::FluxKustomization, "apps", Some("flux-system")).await,
        Some(Source {
            address: text("https://git.example.com/clusters"),
            path: text("./apps"),
            reference: text("main"),
            revision: text("main@sha1:ab12"),
            interval: Some(Duration::from_secs(600)),
            checked_at: Some("2026-12-25T17:34:00Z".parse().unwrap()),
            ready: Some(true),
            outside: None,
        })
    );
    assert_eq!(
        source(Tool::FluxRelease, "redis", Some("data")).await,
        Some(Source {
            address: text("oci://registry.example.com/redis"),
            reference: text("21"),
            revision: text("21.0.1"),
            interval: Some(Duration::from_secs(3600)),
            ..Source::default()
        })
    );
    assert_eq!(
        source(Tool::ArgoApplication, "storefront", None).await,
        Some(Source {
            address: text("ssh://git.example.com/shop/web.git"),
            path: text("deploy"),
            reference: text("v5"),
            revision: text("cd34"),
            checked_at: Some("2026-12-25T12:06:00Z".parse().unwrap()),
            ready: Some(false),
            ..Source::default()
        })
    );
    let asked = cluster.seen().len();
    for (tool, owner, namespace) in [
        (Tool::ArgoApplication, "hidden", None),
        (Tool::FluxKustomization, "gone", Some("flux-system")),
        (Tool::FluxKustomization, "apps", None),
        (Tool::FluxKustomization, "../../secrets/x", Some("shop")),
    ] {
        assert_eq!(source(tool, owner, namespace).await, None, "{owner}");
    }
    assert_eq!(cluster.seen().len(), asked + 2);

    let hidden = Namespace::parse("flux-system").unwrap();
    let reads = Scope::Except([hidden.clone()].into());
    assert_eq!(
        within(&reads, Tool::FluxRelease, "redis", Some("data")).await,
        Some(Source {
            revision: text("21.0.1"),
            interval: Some(Duration::from_secs(3600)),
            outside: Some(hidden.clone()),
            ..Source::default()
        })
    );
    assert_eq!(
        within(&reads, Tool::FluxKustomization, "apps", Some("flux-system")).await,
        Some(Source {
            outside: Some(hidden),
            ..Source::default()
        })
    );
    assert_eq!(cluster.seen().len(), asked + 3);
}
