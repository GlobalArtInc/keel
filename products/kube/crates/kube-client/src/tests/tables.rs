use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};

use super::server::{Cluster, Reply, Seen, name, shop};
use crate::address::{Namespace, ObjectKind, ObjectName, Scope};
use crate::client::Client;
use crate::error::{Error, Outcome};
use crate::objects::Object;
use crate::services::ServicePods;
use crate::table::{Cell, Row, Shape, Table, TableQuery};

const PODS: ObjectKind = ObjectKind::new("", "v1", "pods", "Pod", true);
const CONFIG_MAPS: ObjectKind = ObjectKind::new("", "v1", "configmaps", "ConfigMap", true);
const SECRETS: ObjectKind = ObjectKind::new("", "v1", "secrets", "Secret", true);
const NODES: ObjectKind = ObjectKind::new("", "v1", "nodes", "Node", false);
const ROLES: ObjectKind = ObjectKind::new(
    "rbac.authorization.k8s.io",
    "v1",
    "clusterroles",
    "ClusterRole",
    false,
);
const TABLE: &str = "application/json;as=Table;g=meta.k8s.io;v=v1, application/json";
const ONLY_TABLE: &str = "application/json;as=Table;g=meta.k8s.io;v=v1";
const ONLY_NAMES: &str = "application/json;as=PartialObjectMetadataList;g=meta.k8s.io;v=v1";

fn path(seen: &Seen) -> &str {
    seen.target.split('?').next().unwrap()
}

fn row(name: &str, cells: &Value) -> Value {
    json!({ "cells": cells, "object": { "metadata": { "name": name, "namespace": "shop", "uid": "u-1" } } })
}

fn table(rows: &[Value], next: &str) -> Reply {
    Reply::Json(
        200,
        json!({
            "kind": "Table",
            "metadata": { "continue": next },
            "columnDefinitions": [{ "name": "Name", "type": "string" }],
            "rows": rows,
        }),
    )
}

fn named(names: &[&str], next: &str) -> Reply {
    let rows: Vec<Value> = names.iter().map(|name| row(name, &json!([name]))).collect();
    table(&rows, next)
}

fn names(table: &Table) -> Vec<&str> {
    table.rows.iter().map(|row| row.name.as_str()).collect()
}

async fn read(client: &Client, kind: &ObjectKind, rows: usize) -> Result<Table, Error> {
    let query = TableQuery { rows, labels: &[] };
    client.table(kind, &Scope::All, query).await
}

#[tokio::test]
async fn cells_are_found_by_the_name_of_their_column_and_bounded() {
    let long = "x".repeat(600);
    let first = json!({
        "kind": "Table", "metadata": { "continue": "more" },
        "columnDefinitions": [
            { "name": "Name", "type": "string", "priority": 0 },
            { "name": "Ready\u{202e}", "type": "integer", "priority": 0 },
            { "name": "Bound", "type": "boolean", "priority": 1 },
            { "name": "Note", "type": "date", "priority": 0 },
        ],
        "rows": [
            {
                "cells": ["web", 2, true, " a\u{0007}b\u{202e}c oci://robot:hunter2@example.com/a "],
                "object": { "metadata": {
                    "name": "web", "namespace": "shop", "uid": "u-1",
                    "creationTimestamp": "2026-12-25T15:20:00Z",
                    "annotations": { "kubectl.kubernetes.io/last-applied-configuration": "hunter2" },
                    "labels": { "app": "web", "tier": "front" },
                } },
            },
            row("short", &json!(["short"])),
            row("long", &json!(["long", { "a": 1 }, [true], long, "extra", "extra"])),
            { "cells": ["bare"], "object": null },
        ],
    });
    let second = json!({
        "kind": "Table",
        "columnDefinitions": [{ "name": "Ready" }, { "name": "Name" }],
        "rows": [row("moved", &json!([7, "moved"]))],
    });
    let cluster = Cluster::start(move |seen| {
        let page = if seen.target.contains("continue=") {
            &second
        } else {
            &first
        };
        Reply::Json(200, page.clone())
    });
    let scope = Scope::Named([shop()].into());
    let query = TableQuery {
        rows: 20,
        labels: &["app", "absent"],
    };
    let client = cluster.client();
    let found = client.table(&PODS, &scope, query).await.unwrap();
    let seen = &cluster.seen()[0];
    assert_eq!(seen.header("accept"), Some(TABLE));
    assert_eq!(
        seen.target,
        "/api/v1/namespaces/shop/pods?includeObject=Metadata&limit=500"
    );
    let shapes: Vec<_> = found
        .columns
        .iter()
        .map(|column| (column.name.as_str(), column.shape, column.priority))
        .collect();
    assert_eq!(
        shapes,
        [
            ("Name", Shape::Text, 0),
            ("Ready", Shape::Number, 0),
            ("Bound", Shape::Flag, 1),
            ("Note", Shape::Text, 0),
        ]
    );
    let cell = |place: usize, column: &str| found.cell(&found.rows[place], column).cloned();
    assert_eq!(cell(0, "Ready"), Some(Cell::Number(2.0)));
    assert_eq!(cell(0, "Bound"), Some(Cell::Flag(true)));
    assert_eq!(
        cell(0, "Note"),
        Some(Cell::Text("a bc oci://example.com/a".to_owned()))
    );
    assert_eq!(cell(0, "Unknown"), None);
    assert_eq!(cell(1, "Ready"), None);
    assert_eq!((cell(2, "Ready"), cell(2, "Bound")), (None, None));
    assert_eq!(cell(2, "Note"), Some(Cell::Text("x".repeat(512))));
    assert_eq!(found.rows[2].cells.len(), 4);
    assert_eq!((&*found.rows[3].name, &found.rows[3].object), ("", &None));
    assert_eq!(cell(4, "Ready"), Some(Cell::Number(7.0)));
    assert_eq!(cell(4, "Note"), None);
    let web = &found.rows[0];
    assert_eq!(web.created_at, "2026-12-25T15:20:00Z".parse().ok());
    assert_eq!(web.labels.len(), 1);
    assert_eq!(web.labels["app"], "web");
    assert!(!format!("{found:?}").contains("hunter2"));
    assert!(!found.cut);
}

#[tokio::test]
async fn a_table_is_bounded_in_columns_and_in_the_size_of_a_row() {
    let columns: Vec<Value> = (0..40)
        .map(|place| json!({ "name": format!("{place}{}", "n".repeat(80)) }))
        .collect();
    let cells = vec!["\u{444}".repeat(512); 40];
    let answer = json!({ "kind": "Table", "columnDefinitions": columns, "rows": [row("web", &json!(cells))] });
    let cluster = Cluster::start(move |_| Reply::Json(200, answer.clone()));
    let found = read(&cluster.client(), &PODS, 20).await.unwrap();
    assert_eq!(found.columns.len(), 32);
    assert!(
        found
            .columns
            .iter()
            .all(|column| column.name.chars().count() == 64)
    );
    let held: usize = found.rows[0]
        .cells
        .iter()
        .flatten()
        .map(|cell| match cell {
            Cell::Text(text) => text.len(),
            Cell::Number(_) | Cell::Flag(_) => 0,
        })
        .sum();
    assert!((3000..=4096).contains(&held), "{held}");
}

#[tokio::test]
async fn an_answer_that_is_not_a_table_still_gives_names() {
    let item = json!({ "metadata": { "name": "web", "namespace": "shop" }, "data": { "a": "b" } });
    let list = json!({ "kind": "ConfigMapList", "items": [item] });
    let cluster = Cluster::start(move |_| Reply::Json(200, list.clone()));
    let found = read(&cluster.client(), &CONFIG_MAPS, 20).await.unwrap();
    assert_eq!(names(&found), ["web"]);
    assert!(found.columns.is_empty() && found.rows[0].cells.is_empty());

    let nulls = Cluster::start(|_| Reply::Json(200, json!({ "kind": "List", "items": null })));
    let found = read(&nulls.client(), &CONFIG_MAPS, 20).await.unwrap();
    assert!(found.rows.is_empty());

    let foreign = Cluster::start(|_| Reply::Json(200, json!({ "kind": "Status" })));
    assert!(matches!(
        read(&foreign.client(), &CONFIG_MAPS, 20).await,
        Err(Error::Broken { .. })
    ));
}

#[tokio::test]
async fn a_cluster_without_tables_is_asked_for_names_only() {
    for kind in [CONFIG_MAPS, SECRETS] {
        let cluster = Cluster::start(|seen| {
            if seen.header("accept") == Some(ONLY_NAMES) {
                let entry = json!({ "metadata": { "name": "db", "namespace": "shop" } });
                Reply::Json(
                    200,
                    json!({ "kind": "PartialObjectMetadataList", "items": [entry] }),
                )
            } else {
                Reply::Json(406, json!({ "message": "only JSON" }))
            }
        });
        let found = read(&cluster.client(), &kind, 20).await.unwrap();
        assert_eq!(names(&found), ["db"]);
        assert_eq!(cluster.seen().len(), 2);
    }
    let stubborn = Cluster::start(|_| Reply::Json(406, json!({})));
    assert!(matches!(
        read(&stubborn.client(), &CONFIG_MAPS, 20).await,
        Err(Error::Broken {
            status: Some(406),
            ..
        })
    ));
    assert_eq!(stubborn.seen().len(), 2);
}

#[tokio::test]
async fn secrets_are_taken_only_as_a_table_and_never_read_as_objects() {
    let entry = json!({ "metadata": { "name": "db", "namespace": "shop" }, "data": { "password": "aHVudGVyMg==" } });
    let whole = json!({ "kind": "SecretList", "items": [entry] });
    let cluster = Cluster::start(move |_| Reply::Json(200, whole.clone()));
    let client = cluster.client();
    let refused = read(&client, &SECRETS, 20).await.unwrap_err();
    assert!(matches!(refused, Error::Broken { .. }));
    assert!(!format!("{refused:?}").contains("aHVudGVyMg"));
    assert_eq!(cluster.seen()[0].header("accept"), Some(ONLY_TABLE));

    let talkative = Cluster::start(|_| Reply::Json(500, json!({ "message": "hunter2" })));
    for (kind, is_told) in [(SECRETS, false), (CONFIG_MAPS, true)] {
        let refused = read(&talkative.client(), &kind, 20).await.unwrap_err();
        assert_eq!(refused.status(), Some(500));
        assert_eq!(format!("{refused:?}").contains("hunter2"), is_told);
    }

    let (home, db) = (shop(), ObjectName::from(&name("db")));
    let read = client.object(&SECRETS, Some(&home), &db).await.err();
    let deleted = client.delete(&SECRETS, Some(&home), &db, "u-1").await.err();
    let secret = json!({ "apiVersion": "v1", "kind": "Secret", "metadata": { "name": "db", "namespace": "shop" } });
    let taken = Object::of(&SECRETS, secret).err();
    for refused in [read, deleted, taken] {
        assert_eq!(refused.unwrap().outcome(), Outcome::NotSent);
    }
    assert_eq!(cluster.seen().len(), 1);
}

#[tokio::test]
async fn a_table_that_expires_midway_starts_again_once() {
    let calls = AtomicUsize::new(0);
    let cluster = Cluster::start(move |_| match calls.fetch_add(1, Ordering::SeqCst) {
        0 => named(&["old", "gone"], "a+b"),
        1 => Reply::Json(410, json!({ "reason": "Expired" })),
        2 => named(&["web"], "c"),
        _ => named(&["api"], ""),
    });
    let found = read(&cluster.client(), &PODS, 20).await.unwrap();
    assert_eq!(names(&found), ["web", "api"]);
    let marks: Vec<bool> = cluster
        .seen()
        .iter()
        .map(|seen| seen.target.contains("continue="))
        .collect();
    assert_eq!(marks, [false, true, false, true]);

    let hopeless = Cluster::start(|seen| {
        if seen.target.contains("continue=") {
            Reply::Json(410, json!({}))
        } else {
            named(&["web"], "more")
        }
    });
    assert!(matches!(
        read(&hopeless.client(), &PODS, 20).await,
        Err(Error::Broken {
            status: Some(410),
            ..
        })
    ));
    assert_eq!(hopeless.seen().len(), 4);
}

#[tokio::test]
async fn a_page_that_is_too_heavy_is_asked_for_in_smaller_parts() {
    let cluster = Cluster::start(|seen| {
        match (
            seen.target.contains("limit=500"),
            seen.target.contains("continue="),
        ) {
            (true, false) => named(&["web"], "more"),
            (true, true) => Reply::Json(200, json!({ "x": "x".repeat(70 << 10) })),
            (false, _) => named(&["api"], ""),
        }
    });
    let found = read(&cluster.client(), &PODS, 20).await.unwrap();
    assert_eq!(names(&found), ["web", "api"]);
    let last = cluster.seen().pop().unwrap();
    assert!(last.target.ends_with("&limit=50&continue=more"));

    let endless =
        Cluster::start(|_| Reply::Json(200, json!({ "kind": "Table", "x": vec![0; 10_000] })));
    let refused = read(&endless.client(), &PODS, 20).await;
    assert_eq!(refused, Err(Error::TooLarge));
    assert_eq!(endless.seen().len(), 2);
}

#[tokio::test]
async fn a_table_stops_at_the_number_of_rows_and_says_so() {
    let two = || Cluster::start(|_| named(&["a", "b"], ""));
    let data = Namespace::parse("data").unwrap();
    let both = Scope::Named([shop(), data].into());
    for (most, expected, cut) in [(4, 4, false), (3, 3, true), (2, 2, true), (0, 0, true)] {
        let cluster = two();
        let query = TableQuery {
            rows: most,
            labels: &[],
        };
        let found = cluster.client().table(&PODS, &both, query).await.unwrap();
        assert_eq!((found.rows.len(), found.cut), (expected, cut), "{most}");
    }
    let paged = Cluster::start(|_| named(&["a", "b"], "more"));
    let found = read(&paged.client(), &PODS, 2).await.unwrap();
    assert_eq!((found.rows.len(), found.cut), (2, true));
    assert_eq!(paged.seen().len(), 1);
    let hollow = Cluster::start(|_| named(&[], "more"));
    let refused = read(&hollow.client(), &PODS, 20).await;
    assert_eq!(refused, Err(Error::TooLarge));
    assert_eq!(hollow.seen().len(), 8);
}

#[tokio::test]
async fn a_table_past_the_limit_of_bytes_keeps_what_was_read() {
    let cluster = Cluster::start(|_| {
        Reply::Json(
            200,
            json!({
                "kind": "Table", "metadata": { "continue": "more" }, "x": "x".repeat(60 << 10),
                "rows": [row("web", &json!([]))],
            }),
        )
    });
    let found = read(&cluster.client(), &PODS, 20).await.unwrap();
    assert_eq!((found.rows.len(), found.cut), (4, true));
    assert_eq!(cluster.seen().len(), 5);
}

#[tokio::test]
async fn a_mark_of_the_next_page_that_is_too_long_is_refused() {
    for (length, expected) in [(16 << 10, None), ((16 << 10) + 1, Some(1))] {
        let mark = "x".repeat(length);
        let cluster = Cluster::start(move |seen| {
            if seen.target.contains("continue=") {
                named(&["api"], "")
            } else {
                named(&["web"], &mark)
            }
        });
        let found = read(&cluster.client(), &PODS, 20).await;
        match expected {
            None => assert_eq!(names(&found.unwrap()), ["web", "api"]),
            Some(asked) => {
                assert!(matches!(found, Err(Error::Broken { .. })));
                assert_eq!(cluster.seen().len(), asked);
            }
        }
    }
}

#[tokio::test]
async fn columns_of_one_name_keep_their_order() {
    let page = |columns: Value, cells: Value, next: &str| {
        json!({
            "kind": "Table", "metadata": { "continue": next },
            "columnDefinitions": columns, "rows": [row("web", &cells)],
        })
    };
    let twice = json!([{ "name": "Ready" }, { "name": "Ready" }, { "name": "Name" }]);
    let moved = json!([{ "name": "Name" }, { "name": "Ready" }, { "name": "Ready" }]);
    let first = page(twice, json!(["a", "b", "web"]), "more");
    let second = page(moved, json!(["web", "a", "b"]), "");
    let cluster = Cluster::start(move |seen| {
        let page = if seen.target.contains("continue=") {
            &second
        } else {
            &first
        };
        Reply::Json(200, page.clone())
    });
    let found = read(&cluster.client(), &PODS, 20).await.unwrap();
    let expected = ["a", "b", "web"].map(|text| Some(Cell::Text(text.to_owned())));
    for row in &found.rows {
        assert_eq!(row.cells, expected);
    }
    assert_eq!(found.rows.len(), 2);
}

#[tokio::test]
async fn a_column_of_passwords_is_left_out_with_its_cells() {
    let rows = [row("web", &json!(["web", "hunter2", "ready"]))];
    let first = json!({
        "kind": "Table", "metadata": { "continue": "more" },
        "columnDefinitions": [
            { "name": "Name" },
            { "name": "Key", "type": "string", "format": "password" },
            { "name": "State" },
        ],
        "rows": rows,
    });
    let second = json!({ "kind": "Table", "rows": rows });
    let cluster = Cluster::start(move |seen| {
        let page = if seen.target.contains("continue=") {
            &second
        } else {
            &first
        };
        Reply::Json(200, page.clone())
    });
    let found = read(&cluster.client(), &PODS, 20).await.unwrap();
    let columns: Vec<&str> = found.columns.iter().map(|own| own.name.as_str()).collect();
    assert_eq!(columns, ["Name", "State"]);
    let expected = ["web", "ready"].map(|text| Some(Cell::Text(text.to_owned())));
    for row in &found.rows {
        assert_eq!(row.cells, expected);
    }
    assert_eq!(found.rows.len(), 2);
}

#[tokio::test]
async fn a_name_that_cannot_be_addressed_leaves_a_row_without_an_address() {
    let role = |name: &str, namespace: Value| json!({ "cells": [name], "object": { "metadata": { "name": name, "namespace": namespace } } });
    let rows = [
        role("system:node", Value::Null),
        role("..", Value::Null),
        role("a/b", Value::Null),
        role("placed", json!("shop")),
        role("web\u{202e}", Value::Null),
    ];
    let cluster = Cluster::start(move |_| table(&rows, ""));
    let scope = Scope::Named([shop()].into());
    let query = TableQuery {
        rows: 20,
        labels: &[],
    };
    let found = cluster.client().table(&ROLES, &scope, query).await.unwrap();
    assert_eq!(names(&found), ["system:node", "..", "a/b", "placed", "web"]);
    let addressed: Vec<_> = found.rows.iter().map(|row| row.object.is_some()).collect();
    assert_eq!(addressed, [true, false, false, false, false]);
    assert_eq!(
        path(&cluster.seen()[0]),
        "/apis/rbac.authorization.k8s.io/v1/clusterroles"
    );
    for text in ["", ".", "..", "a/b", "a%2fb", "a\nb", "a\u{0085}b"] {
        assert!(ObjectName::parse(text).is_err(), "{text:?}");
    }
    assert!(ObjectName::parse(&"a".repeat(253)).is_ok());
    assert!(ObjectName::parse(&"a".repeat(254)).is_err());
}

#[test]
fn a_kind_from_a_cluster_is_checked_before_it_becomes_an_address() {
    let known = ObjectKind::parse("example.com", "v1beta1", "widgets", "Widget", true).unwrap();
    assert_eq!((known.group(), known.plural()), ("example.com", "widgets"));
    for (group, version, plural, kind) in [
        ("a/b", "v1", "widgets", "Widget"),
        ("example.com", "..", "widgets", "Widget"),
        ("example.com", "v1", "widgets/status", "Widget"),
        ("example.com", "v1", "widgets", "Widget,x=y"),
        ("example.com", "v1", "", "Widget"),
        ("example.com", "v1", "watch", "Widget"),
        ("", "v1", "widgets", "Widget"),
    ] {
        assert!(ObjectKind::parse(group, version, plural, kind, true).is_err());
    }
    assert!(ObjectKind::new("", "v1", "secrets", "Other", true).is_secret());
    assert!(ObjectKind::new("", "v1", "others", "Secret", true).is_secret());
    assert!(!ObjectKind::new("example.com", "v1", "secrets", "Secret", true).is_secret());
}

#[tokio::test]
async fn an_object_of_any_kind_is_read_written_and_deleted_by_its_own_uid() {
    let role = json!({
        "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRole",
        "metadata": { "name": "system:node", "uid": "r-1", "resourceVersion": "7" },
        "status": { "seen": true },
    });
    let answer = role.clone();
    let cluster = Cluster::start(move |seen| match seen.method.as_str() {
        "GET" => Reply::Json(200, answer.clone()),
        "PUT" => Reply::Json(200, seen.json()),
        _ if seen.json()["preconditions"]["uid"] == "r-1" => Reply::Json(200, json!({})),
        _ => Reply::Json(
            409,
            json!({ "message": "the UID in the precondition differs" }),
        ),
    });
    let client = cluster.client();
    let node = ObjectName::parse("system:node").unwrap();
    let object = client.object(&ROLES, None, &node).await.unwrap();
    assert_eq!(object.uid(), Some("r-1"));
    assert_eq!(object.status(), Some(&json!({ "seen": true })));
    assert_eq!(object.value().get("status"), None);
    client.dry_run(&object).await.unwrap();
    client.delete(&ROLES, None, &node, "r-1").await.unwrap();
    let recreated = client.delete(&ROLES, None, &node, "r-0").await;
    assert!(matches!(recreated, Err(Error::Conflict { .. })));
    assert_eq!(
        cluster.seen()[2].json(),
        json!({
            "apiVersion": "v1", "kind": "DeleteOptions", "propagationPolicy": "Background",
            "preconditions": { "uid": "r-1" },
        })
    );
    let place = "/apis/rbac.authorization.k8s.io/v1/clusterroles/system:node";
    let sent: Vec<_> = cluster
        .seen()
        .iter()
        .map(|seen| (seen.method.clone(), path(seen).to_owned()))
        .collect();
    let expected = ["GET", "PUT", "DELETE", "DELETE"];
    assert_eq!(
        sent,
        expected.map(|method| (method.to_owned(), place.to_owned()))
    );

    let other = ObjectName::parse("system:other").unwrap();
    let swapped = client.object(&ROLES, None, &other).await;
    assert!(matches!(swapped, Err(Error::Broken { .. })));
    let asked = cluster.seen().len();
    let home = shop();
    for refused in [
        client.object(&ROLES, Some(&home), &node).await.err(),
        client.object(&CONFIG_MAPS, None, &node).await.err(),
        client.delete(&ROLES, None, &node, "").await.err(),
    ] {
        assert_eq!(refused.unwrap().outcome(), Outcome::NotSent);
    }
    assert_eq!(cluster.seen().len(), asked);
    let mut placed = role.clone();
    placed["metadata"]["namespace"] = json!("shop");
    let mut listed = role.clone();
    listed["kind"] = json!("List");
    let mut older = role;
    older["apiVersion"] = json!("rbac.authorization.k8s.io/v1beta1");
    for value in [placed, listed, older] {
        assert!(matches!(
            Object::of(&ROLES, value),
            Err(Error::Invalid { .. })
        ));
    }
}

#[tokio::test]
async fn events_of_an_object_are_asked_for_without_widening_the_question() {
    let event = |kind: &str, name: &str| json!({ "metadata": { "name": "e" }, "involvedObject": { "kind": kind, "name": name } });
    let events = json!([event("Node", "a,b=c"), event("Secret", "db")]);
    let cluster = Cluster::start(move |_| Reply::Json(200, json!({ "items": events })));
    let client = cluster.client();
    let odd = ObjectName::parse("a,b=c").unwrap();
    let found = client.object_events(&NODES, None, &odd, None).await;
    assert_eq!(found.unwrap().len(), 1);
    let home = shop();
    client
        .object_events(&CONFIG_MAPS, Some(&home), &odd, None)
        .await
        .unwrap();
    for refused in [
        client.object_events(&NODES, Some(&home), &odd, None).await,
        client.object_events(&CONFIG_MAPS, None, &odd, None).await,
    ] {
        assert_eq!(refused.unwrap_err().outcome(), Outcome::NotSent);
    }
    let seen = cluster.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[0].target,
        "/api/v1/namespaces/default/events?fieldSelector=involvedObject.kind%3DNode%2CinvolvedObject.name%3Da%5C%2Cb%5C%3Dc&limit=500"
    );
    assert_eq!(path(&seen[1]), "/api/v1/namespaces/shop/events");
}

#[tokio::test]
async fn events_of_a_namesake_or_a_predecessor_are_left_out() {
    let event = |reason: &str, about: Value| json!({ "metadata": { "name": "e" }, "reason": reason, "involvedObject": about });
    let about = |api: &str, uid: &str| json!({ "apiVersion": api, "kind": "Pod", "name": "web", "uid": uid });
    let events = json!([
        event("own", about("v1", "u-2")),
        event("earlier", about("v1", "u-1")),
        event("foreign", about("example.com/v1", "u-2")),
        event("bare", json!({ "kind": "Pod", "name": "web" })),
        event("named", about("", "web")),
    ]);
    let cluster = Cluster::start(move |_| Reply::Json(200, json!({ "items": events })));
    let client = cluster.client();
    let (home, web) = (shop(), ObjectName::from(&name("web")));
    for (uid, expected) in [
        (Some("u-2"), vec!["own", "bare", "named"]),
        (None, vec!["own", "earlier", "bare", "named"]),
    ] {
        let found = client.object_events(&PODS, Some(&home), &web, uid).await;
        let found = found.unwrap();
        let reasons: Vec<_> = found.iter().map(|event| event.reason.as_str()).collect();
        assert_eq!(reasons, expected);
    }
}

fn owned(name: &str, api: &str, kind: &str, owner: &str, uid: &str, hash: &str) -> Value {
    json!({ "cells": [name], "object": { "metadata": {
        "name": name, "namespace": "shop", "labels": { "pod-template-hash": hash },
        "ownerReferences": [
            { "apiVersion": "v1", "kind": "Node", "name": "one", "uid": "n-1" },
            { "apiVersion": api, "kind": kind, "name": owner, "uid": uid, "controller": true },
        ],
    } } })
}

async fn pods(client: &Client) -> Vec<Row> {
    let query = TableQuery {
        rows: 20,
        labels: &[],
    };
    let found = client.table(&PODS, &Scope::All, query).await;
    found.unwrap().rows
}

#[tokio::test]
async fn the_owner_of_a_pod_is_the_workload_a_person_knows() {
    let rows = [
        owned("a", "apps/v1", "ReplicaSet", "web-6d9f7c", "r-1", "6d9f7c"),
        owned("b", "apps/v1", "ReplicaSet", "web-6d9f7c", "r-1", "other"),
        owned("c", "example.com/v1", "ReplicaSet", "web-1", "x-1", "1"),
        owned("d", "apps/v1", "StatefulSet", "db", "s-1", ""),
        owned("e", "batch/v1", "Job", "backup-29", "j-1", ""),
        owned("f", "batch/v1", "Job", "import-30", "j-2", ""),
        row("g", &json!(["g"])),
    ];
    let run = |uid: &str, kind: &str| {
        json!({ "metadata": { "name": uid, "uid": uid, "ownerReferences": [
            { "apiVersion": "batch/v1", "kind": kind, "name": "backup", "uid": "c-1", "controller": true },
        ] } })
    };
    let runs = json!({ "kind": "PartialObjectMetadataList", "items": [run("j-1", "CronJob"), run("j-2", "Other")] });
    let hidden = rows.clone();
    let cluster = Cluster::start(move |seen| match path(seen) {
        "/api/v1/pods" => table(&rows, ""),
        _ => Reply::Json(200, runs.clone()),
    });
    let client = cluster.client();
    let listed = pods(&client).await;
    let found = client.pod_owners(&Scope::All, &listed).await;
    assert_eq!(found.unread, None);
    let shown: Vec<_> = found
        .owners
        .iter()
        .map(|owner| {
            let owner = owner.as_ref()?;
            Some((owner.kind.as_str(), owner.name.as_str()))
        })
        .collect();
    assert_eq!(
        shown,
        [
            Some(("Deployment", "web")),
            Some(("ReplicaSet", "web-6d9f7c")),
            Some(("ReplicaSet", "web-1")),
            Some(("StatefulSet", "db")),
            Some(("CronJob", "backup")),
            Some(("Job", "import-30")),
            None,
        ]
    );
    let jobs = &cluster.seen()[1];
    assert_eq!(path(jobs), "/apis/batch/v1/jobs");
    assert_eq!(jobs.header("accept"), Some(ONLY_NAMES));
    client.pod_owners(&Scope::All, &listed[..4]).await;
    assert_eq!(cluster.seen().len(), 2);

    let closed = Cluster::start(move |seen| match path(seen) {
        "/api/v1/pods" => table(&hidden, ""),
        _ => Reply::Json(403, json!({})),
    });
    let client = closed.client();
    let found = client.pod_owners(&Scope::All, &pods(&client).await).await;
    assert!(matches!(found.unread, Some(Error::Forbidden { .. })));
    assert_eq!(found.owners[4].as_ref().unwrap().kind, "Job");
}

#[tokio::test]
async fn an_object_is_printed_alone_and_only_under_its_own_uid() {
    let own = ObjectName::parse("web").unwrap();
    let cluster = Cluster::start(|seen| {
        if seen.target.contains("includeObject=Metadata") {
            return table(&[row("web", &json!(["web"]))], "");
        }
        let uid = if path(seen).contains("pods") {
            "u-1"
        } else {
            "u-0"
        };
        let kind = if path(seen).contains("pods") {
            "Pod"
        } else {
            "ConfigMap"
        };
        let metadata = json!({ "name": "web", "namespace": "shop", "uid": uid });
        Reply::Json(
            200,
            json!({ "apiVersion": "v1", "kind": kind, "metadata": metadata }),
        )
    });
    let client = cluster.client();
    let pod = client.object(&PODS, Some(&shop()), &own).await.unwrap();
    assert_eq!(names(&client.table_of(&pod).await.unwrap()), ["web"]);
    let printed = &cluster.seen()[1];
    assert_eq!(path(printed), "/api/v1/namespaces/shop/pods/web");
    assert_eq!(printed.header("accept"), Some(ONLY_TABLE));
    let map = client.object(&CONFIG_MAPS, Some(&shop()), &own).await;
    let map = map.unwrap();
    assert!(matches!(
        client.table_of(&map).await,
        Err(Error::Broken { .. })
    ));
    assert!(matches!(client.pod(&map), Err(Error::Invalid { .. })));
    let pods = client.service_pods(&map).await;
    assert!(matches!(pods, Err(Error::Invalid { .. })));
}

#[tokio::test]
async fn services_show_their_ports_and_count_a_pod_once() {
    let service = |name: &str, spec: Value| json!({ "metadata": { "name": name, "namespace": "shop", "uid": name }, "spec": spec });
    let port = |port: i64, target: Value| json!({ "name": "http", "protocol": "TCP", "port": port, "targetPort": target, "nodePort": 30080 });
    let mut web = service(
        "web",
        json!({
            "type": "LoadBalancer", "clusterIP": "10.0.0.7", "clusterIPs": ["10.0.0.7", "fd00::7"],
            "externalIPs": ["192.0.2.1"], "selector": { "app": "web" },
            "ports": [port(80, json!("http")), port(443, json!(8443)), port(70_000, json!(1))],
        }),
    );
    web["status"] = json!({ "loadBalancer": { "ingress": [{ "ip": "192.0.2.9" }, { "hostname": "lb.example.com" }] } });
    let services = json!([
        web,
        service(
            "idle",
            json!({ "type": "ClusterIP", "clusterIP": "None", "selector": { "app": "idle" } })
        ),
        service(
            "manual",
            json!({ "type": "ClusterIP", "clusterIP": "10.0.0.8" })
        ),
        service(
            "away",
            json!({ "type": "ExternalName", "externalName": "db.example.com", "selector": { "a": "b" } })
        ),
    ]);
    let end = |pod: &str, ready: Value| json!({ "conditions": { "ready": ready }, "targetRef": { "kind": "Pod", "name": pod } });
    let slice_of = |service: &str, ends: Value| json!({ "metadata": { "name": "s", "namespace": "shop", "labels": { "kubernetes.io/service-name": service } }, "endpoints": ends });
    let slice = |ends: Value| slice_of("web", ends);
    let bare = json!({ "addresses": ["192.0.2.3"] });
    let slices = json!([
        slice(json!([
            end("web-1", json!(true)),
            end("web-2", json!(false)),
            bare
        ])),
        slice(json!([
            end("web-1", json!(true)),
            end("web-3", Value::Null)
        ])),
        slice(Value::Null),
        slice_of(
            "manual",
            json!([
                { "addresses": ["192.0.2.4"] },
                { "addresses": ["192.0.2.4"], "conditions": { "ready": false } },
                { "addresses": ["192.0.2.5"], "conditions": { "ready": false } },
            ])
        ),
    ]);
    let cluster = Cluster::start(move |seen| match path(seen) {
        "/api/v1/services" => Reply::Json(200, json!({ "items": services })),
        "/apis/discovery.k8s.io/v1/endpointslices" => Reply::Json(200, json!({ "items": slices })),
        _ => Reply::Json(404, json!({})),
    });
    let client = cluster.client();
    let found = client.services(&Scope::All, 20).await.unwrap();
    let endpoints = client.endpoints(&Scope::All).await.unwrap();
    assert!(
        cluster.seen()[1]
            .target
            .contains("labelSelector=kubernetes.io%2Fservice-name&")
    );
    let [web, idle, manual, away] = &found.services[..] else {
        panic!("four services were sent: {found:?}");
    };
    assert_eq!(web.inside, ["10.0.0.7", "fd00::7"]);
    assert_eq!(web.outside, ["192.0.2.9", "lb.example.com", "192.0.2.1"]);
    let ports: Vec<_> = web
        .ports
        .iter()
        .map(|port| (port.port, port.target.as_deref(), port.node_port))
        .collect();
    assert_eq!(
        ports,
        [
            (80, Some("http"), Some(30080)),
            (443, Some("8443"), Some(30080)),
        ]
    );
    assert!(web.cut && !idle.cut);
    assert!(idle.headless && idle.inside.is_empty());
    assert_eq!(away.external_name.as_deref(), Some("db.example.com"));
    let counts = [web, idle, manual, away].map(|service| endpoints.pods(service));
    assert_eq!(
        counts,
        [
            Some(ServicePods { ready: 2, total: 3 }),
            Some(ServicePods::default()),
            None,
            None,
        ]
    );
    let counts = [web, idle, manual, away].map(|service| endpoints.addresses(service));
    let two = ServicePods { ready: 1, total: 2 };
    assert_eq!(counts, [None, None, Some(two), None]);
    let ports: Vec<Value> = (1..=33).map(|port| json!({ "port": port })).collect();
    let addresses: Vec<String> = (1..=33).map(|last| format!("192.0.2.{last}")).collect();
    let many = json!([
        { "metadata": { "name": "ports" }, "spec": { "ports": ports } },
        { "metadata": { "name": "addresses" }, "spec": { "externalIPs": addresses } },
    ]);
    let wide = Cluster::start(move |_| Reply::Json(200, json!({ "items": many })));
    let bounded = wide.client().services(&Scope::All, 20).await.unwrap();
    let [ports, addresses] = &bounded.services[..] else {
        panic!("two services were sent: {bounded:?}");
    };
    assert_eq!((ports.ports.len(), ports.cut), (32, true));
    assert_eq!((addresses.outside.len(), addresses.cut), (32, true));
    let first = client.services(&Scope::All, 1).await.unwrap();
    assert_eq!((first.services.len(), first.cut), (1, true));
}
