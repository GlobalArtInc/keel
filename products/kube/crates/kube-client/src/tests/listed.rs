use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::server::{Cluster, Reply, shop};
use crate::address::{ObjectName, Scope};
use crate::error::Error;
use crate::nodes::NodeStatus::{Cordoned, NotReady, Ready, Unknown};

fn list(items: &Value) -> Reply {
    Reply::Json(200, json!({ "items": items }))
}

#[tokio::test]
async fn an_event_is_dated_by_its_last_sight_then_by_its_series_then_by_itself() {
    let event = |name: &str, times: Value| {
        let mut event = json!({
            "metadata": { "name": name, "namespace": "shop", "uid": name },
            "involvedObject": { "kind": "Pod", "name": "web" },
        });
        for (key, value) in times.as_object().unwrap() {
            event[key.as_str()] = value.clone();
        }
        event
    };
    let [last, series, own] = [
        "2026-12-25T15:20:00Z",
        "2026-12-25T16:20:00Z",
        "2026-12-25T17:20:00Z",
    ];
    let repeated = json!({ "count": 7, "lastObservedTime": series });
    let events = json!([
        event(
            "last",
            json!({ "lastTimestamp": last, "series": repeated, "eventTime": own })
        ),
        event("series", json!({ "series": repeated, "eventTime": own })),
        event("own", json!({ "eventTime": own })),
        event("none", json!({})),
    ]);
    let cluster = Cluster::start(move |_| list(&events));
    let scope = Scope::Named([shop()].into());
    let found = cluster.client().event_list(&scope, 3).await.unwrap();
    assert!(found.cut);
    let dated: Vec<_> = found
        .events
        .iter()
        .map(|event| event.last_at.unwrap())
        .collect();
    assert_eq!(
        dated,
        [last, series, own].map(|at| at.parse::<DateTime<Utc>>().unwrap())
    );
    let target = &cluster.seen()[0].target;
    assert!(
        target.starts_with("/api/v1/namespaces/shop/events"),
        "{target}"
    );
}

#[tokio::test]
async fn an_event_is_one_bounded_line_about_an_object_of_the_catalogue_or_none() {
    let event = |about: Value, text: &str| json!({ "metadata": { "name": "e", "namespace": "shop" }, "message": text, "involvedObject": about });
    let long = "x".repeat(600);
    let events = json!([
        event(
            json!({ "apiVersion": "v1", "kind": "Pod", "name": "web" }),
            "one\n\u{202e}two https://robot:hunter2@example.com/a"
        ),
        event(
            json!({ "kind": "Node", "name": "one", "namespace": "shop" }),
            &long
        ),
        event(
            json!({ "apiVersion": "example.com/v1", "kind": "Pod", "name": "web" }),
            ""
        ),
        event(json!({ "kind": "Secret", "name": "a/b" }), ""),
    ]);
    let cluster = Cluster::start(move |_| list(&events));
    let found = cluster.client().event_list(&Scope::All, 10).await.unwrap();
    let shown: Vec<_> = found
        .events
        .iter()
        .map(|event| {
            (
                event.entry.map(|entry| entry.id),
                event.namespace.as_ref().map(ToString::to_string),
                event.object.is_some(),
                event.is_about_a_secret(),
            )
        })
        .collect();
    let home = || Some("shop".to_owned());
    assert_eq!(
        shown,
        [
            (Some("pod"), home(), true, false),
            (Some("node"), None, true, false),
            (None, home(), true, false),
            (Some("secret"), home(), false, true),
        ]
    );
    assert_eq!(found.events[0].text, "one two https://example.com/a");
    assert_eq!(found.events[1].text, format!("{}…", "x".repeat(511)));
}

#[tokio::test]
async fn a_node_says_how_it_is_and_only_a_ready_one_is_cordoned() {
    let node = |name: &str, ready: Option<&str>, cordoned: bool| {
        let conditions: Vec<Value> = ready
            .map(|status| json!({ "type": "Ready", "status": status }))
            .into_iter()
            .collect();
        json!({
            "metadata": { "name": name, "uid": name, "labels": {
                "node-role.kubernetes.io/worker": "", "node-role.kubernetes.io/": "", "app": "x",
            } },
            "spec": { "unschedulable": cordoned },
            "status": {
                "conditions": conditions,
                "allocatable": { "cpu": "3920m", "memory": "1Gi" },
                "capacity": { "cpu": "4", "memory": "2Gi" },
                "addresses": [
                    { "type": "ExternalIP", "address": "203.0.113.7" },
                    { "type": "InternalIP", "address": "10.0.0.7" },
                ],
                "nodeInfo": { "kubeletVersion": "v1.34.2" },
            },
        })
    };
    let nodes = json!([
        node("a", Some("True"), false),
        node("b", Some("True"), true),
        node("c", Some("False"), true),
        node("d", Some("Unknown"), false),
        node("e", None, false),
        { "metadata": { "name": "bare" } },
    ]);
    let cluster = Cluster::start(move |_| list(&nodes));
    let found = cluster.client().node_list(10).await.unwrap();
    let statuses: Vec<_> = found.nodes.iter().map(|node| node.status).collect();
    assert_eq!(
        statuses,
        [Ready, Cordoned, NotReady, Unknown, Unknown, Unknown]
    );
    let first = &found.nodes[0];
    assert_eq!((first.cpu, first.memory), (Some(3.92), Some(1 << 30)));
    assert_eq!(first.roles, ["worker"]);
    assert_eq!(first.address.as_deref(), Some("10.0.0.7"));
    assert_eq!(first.version, "v1.34.2");
    assert!(!found.cut);
}

#[tokio::test]
async fn the_pods_of_a_node_are_asked_for_by_its_name_and_a_part_of_them_is_not_given() {
    let table = |rows: usize| {
        let row = json!({ "cells": ["web"], "object": { "metadata": { "name": "web", "namespace": "shop" } } });
        json!({
            "kind": "Table",
            "columnDefinitions": [{ "name": "Name" }],
            "rows": vec![row; rows],
        })
    };
    let cluster = Cluster::start(move |_| Reply::Json(200, table(1)));
    let odd = ObjectName::parse("a,b=c").unwrap();
    let found = cluster.client().node_pods(&odd).await.unwrap();
    assert_eq!(found.rows.len(), 1);
    let target = &cluster.seen()[0].target;
    assert!(target.starts_with("/api/v1/pods?"), "{target}");
    assert!(
        target.contains("fieldSelector=spec.nodeName%3Da%5C%2Cb%5C%3Dc"),
        "{target}"
    );

    let crowded = Cluster::start(move |_| Reply::Json(200, table(21)));
    let part = crowded.client().node_pods(&odd).await;
    assert!(matches!(part, Err(Error::TooLarge)), "{part:?}");
}

#[tokio::test]
async fn a_definition_is_named_by_its_stored_version_and_no_word_of_it_is_taken_as_it_is() {
    let definition = |name: &str, spec: Value| json!({ "metadata": { "name": name, "uid": name }, "spec": spec });
    let definitions = json!([
        definition(
            "backups.example.com",
            json!({
                "group": "example.com",
                "names": { "kind": "Backup", "plural": "backups" },
                "scope": "Namespaced",
                "versions": [
                    { "name": "v2", "served": true, "storage": false, "schema": { "a": 1 } },
                    { "name": "v1", "served": false, "storage": true },
                ],
            })
        ),
        definition(
            "a/b",
            json!({
                "group": "g".repeat(300),
                "names": { "kind": "Odd\n\u{202e}Kind", "plural": "x".repeat(100) },
                "scope": "Anywhere",
                "versions": [{ "name": "v1" }],
            })
        ),
        { "metadata": { "name": "bare.example.com" } },
    ]);
    let cluster = Cluster::start(move |_| list(&definitions));
    let found = cluster.client().definitions(10).await.unwrap();
    assert!(!found.cut);
    let [own, odd, bare] = found.definitions.as_slice() else {
        panic!("three definitions were expected, got {found:?}");
    };
    let words = [&own.group, &own.plural, &own.kind, &own.version];
    assert_eq!(words, ["example.com", "backups", "Backup", "v1"]);
    assert_eq!(own.namespaced, Some(true));
    assert!(own.object.is_some());
    assert_eq!((odd.kind.as_str(), odd.version.as_str()), ("Odd Kind", ""));
    assert_eq!(odd.group, "g".repeat(253));
    assert_eq!(odd.plural, "x".repeat(63));
    assert_eq!((odd.namespaced, &odd.object), (None, &None));
    assert_eq!((bare.kind.as_str(), bare.namespaced), ("", None));
    let target = &cluster.seen()[0].target;
    assert!(
        target.starts_with("/apis/apiextensions.k8s.io/v1/customresourcedefinitions?"),
        "{target}"
    );
    assert!(cluster.client().definitions(2).await.unwrap().cut);
}
