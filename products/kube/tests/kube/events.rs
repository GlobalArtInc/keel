use keel::prelude::*;
use keel_testkit::{Who, tokio};

use crate::fake::{Answer, Fake, Seen};
use crate::objects::{list, paths, rows, words};
use crate::reads::{except, only, reading};
use crate::support::{PRODUCTION, attach, data, execute, seeded};

const EVENTS: &str = "kube.event.list";
const LISTED: &str = "/api/v1/events";

fn event(reason: &str, kind: &str, name: &str, minute: usize) -> Value {
    json!({
        "metadata": { "name": format!("e-{reason}"), "namespace": "shop", "uid": format!("u-{reason}") },
        "involvedObject": { "apiVersion": "v1", "kind": kind, "name": name, "namespace": "shop" },
        "type": "Normal", "reason": reason, "message": "it\nhappened", "count": 3,
        "lastTimestamp": format!("2026-12-25T16:{minute:02}:00Z"),
    })
}

fn office(seen: &Seen) -> Answer {
    let mut events = vec![
        event("Pulled", "Pod", "checkout-1", 10),
        event("Rotated", "Secret", "key", 40),
        event("Synced", "Bucket", "static", 30),
    ];
    let mut failed = event("BackOff", "Pod", "checkout-1", 20);
    failed["type"] = json!("Warning");
    events.push(failed);
    match seen.path.as_str() {
        LISTED | "/api/v1/namespaces/shop/events" => Answer::Json(200, json!({ "items": events })),
        _ => Answer::Json(404, json!({ "message": "not found" })),
    }
}

fn reasons(page: &Value) -> Vec<&str> {
    rows(page)
        .iter()
        .map(|row| row["reason"].as_str().expect("a reason"))
        .collect()
}

#[tokio::test]
async fn events_come_newest_first_and_lead_to_objects_of_the_catalogue() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let found = list(&harness, EVENTS, json!({})).await;
    assert_eq!(reasons(&found), ["Synced", "BackOff", "Pulled"]);
    let target = format!("{PRODUCTION}/pod/shop/checkout-1");
    assert_eq!(
        rows(&found)[1],
        json!({
            "id": format!("{target}/u-BackOff"), "status": "warning", "reason": "BackOff",
            "object": "Pod checkout-1", "namespace": "shop", "message": "it happened", "count": 3,
            "lastAt": "2026-12-25T16:20:00Z", "target": target,
        })
    );
    assert_eq!(rows(&found)[0]["object"], json!("Bucket static"));
    assert_eq!(rows(&found)[0]["target"], Value::Null);

    for (params, expected) in [
        (json!({ "search": "bucket" }), vec!["Synced"]),
        (json!({ "search": "warning" }), vec!["BackOff"]),
        (
            json!({ "filters": [{ "key": "status", "value": "warning" }] }),
            vec!["BackOff"],
        ),
        (
            json!({ "sort": { "key": "reason", "dir": "asc" } }),
            vec!["BackOff", "Pulled", "Synced"],
        ),
    ] {
        let found = list(&harness, EVENTS, params.clone()).await;
        assert_eq!(reasons(&found), expected, "{params}");
    }
    assert_eq!(paths(&fake), [LISTED]);
    harness.finish().await;
}

#[tokio::test]
async fn events_about_secrets_follow_the_switch_and_lead_nowhere() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    let hidden = list(&harness, EVENTS, json!({ "search": "key" })).await;
    assert_eq!(hidden["total"], json!(0));

    execute(&harness, "UPDATE kube_cluster SET secrets = true").await;
    let shown = list(&harness, EVENTS, json!({ "search": "key" })).await;
    assert_eq!(rows(&shown)[0]["object"], json!("Secret key"));
    assert_eq!(rows(&shown)[0]["target"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn events_are_read_only_in_the_chosen_namespaces() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "[\"shop\"]").await;
    let found = list(&harness, EVENTS, json!({})).await;
    assert_eq!(found["total"], json!(3));
    let elsewhere = json!({ "filters": [{ "key": "namespace", "value": "bank" }] });
    let refused = list(&harness, EVENTS, elsewhere).await;
    let title = words(&harness, "kube.object.refusal.outside.title", &json!({}));
    assert_eq!(refused["notice"]["title"], json!(title));
    assert_eq!(paths(&fake), ["/api/v1/namespaces/shop/events"]);
    harness.finish().await;
}

#[tokio::test]
async fn an_event_leads_to_an_object_without_a_namespace_only_where_keel_sees_it() {
    let fake = Fake::start(|_| {
        let events = [
            event("Bound", "PersistentVolume", "disk", 20),
            event("Ready", "Node", "worker-1", 10),
        ];
        Answer::Json(200, json!({ "items": events }))
    });
    let harness = seeded().await;
    let node = json!(format!("{PRODUCTION}/node//worker-1"));
    let volume = json!(format!("{PRODUCTION}/volume//disk"));
    for (namespaces, volume) in [("[\"shop\"]", Value::Null), ("null", volume.clone())] {
        attach(&harness, &fake, "view", namespaces).await;
        let found = list(&harness, EVENTS, json!({})).await;
        assert_eq!(rows(&found)[0]["object"], json!("PersistentVolume disk"));
        let targets = [0, 1].map(|place| &rows(&found)[place]["target"]);
        assert_eq!(targets, [&volume, &node], "{namespaces}");
    }
    reading(&harness, &except(&["bank"])).await;
    let found = list(&harness, EVENTS, json!({})).await;
    assert_eq!(rows(&found)[0]["target"], volume);
    harness.finish().await;
}

#[tokio::test]
async fn an_event_about_a_namespace_left_out_does_not_name_it() {
    let fake = Fake::start(|_| {
        let events = [
            event("Kept", "Namespace", "shop", 20),
            event("Gone", "Namespace", "bank", 10),
        ];
        Answer::Json(200, json!({ "items": events }))
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    for (chosen, expected) in [
        (Value::Null, vec!["Kept", "Gone"]),
        (except(&["bank"]), vec!["Kept"]),
        (only(&["shop"]), vec!["Kept"]),
    ] {
        reading(&harness, &chosen).await;
        let found = list(&harness, EVENTS, json!({})).await;
        assert_eq!(reasons(&found), expected, "{chosen}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_event_about_a_namespace_is_shown_with_the_one_it_lies_in() {
    let fake = Fake::start(|_| {
        let events = [("Kept", "shop", 20), ("Gone", "bank", 10)].map(|(reason, name, minute)| {
            let mut event = event(reason, "Namespace", name, minute);
            event["metadata"]["namespace"] = json!("default");
            event["involvedObject"]["namespace"] = Value::Null;
            event
        });
        Answer::Json(200, json!({ "items": events }))
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    reading(&harness, &except(&["bank"])).await;
    for chosen in ["default", "*", "default"] {
        let scope = json!({ "cluster": PRODUCTION, "namespaces": chosen });
        let found = harness
            .call(Who::Admin, EVENTS, json!({ "scope": scope }))
            .await;
        assert_eq!(reasons(data(&found)), ["Kept"], "{chosen}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn more_events_than_a_list_holds_are_told_of() {
    let fake = Fake::start(|_| {
        let events: Vec<Value> = (0..20_001)
            .map(|number| event("Pulled", "Pod", "web", number % 60))
            .collect();
        Answer::Json(200, json!({ "items": events }))
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    let found = list(&harness, EVENTS, json!({})).await;
    let said = words(&harness, "kube.event.cut", &json!({ "limit": 20_000 }));
    assert_eq!(
        (&found["total"], &found["footer"]),
        (&json!(20_000), &json!(said))
    );
    harness.finish().await;
}
