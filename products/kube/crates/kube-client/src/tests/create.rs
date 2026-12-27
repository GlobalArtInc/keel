use serde_json::{Value, json};

use super::server::{Cluster, Reply, TOKEN};
use crate::address::ObjectKind;
use crate::catalog::by_id;
use crate::create::NewObject;
use crate::error::{Error, Outcome};

fn settings() -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "ConfigMap",
        "metadata": { "name": "settings", "namespace": "shop", "uid": "u-7" },
        "data": { "greeting": "hello" },
    })
}

fn config_map(value: Value) -> Result<NewObject, Error> {
    let kind = ObjectKind::of(by_id("config_map").unwrap(), "v1")?;
    NewObject::of(&kind, value)
}

fn answered(warnings: &[String], body: &str) -> Reply {
    let warnings: String = warnings
        .iter()
        .map(|warning| format!("Warning: {warning}\r\n"))
        .collect();
    let length = format!("Content-Length: {}\r\nConnection: close\r\n", body.len());
    let head = format!("HTTP/1.1 201 Created\r\n{warnings}{length}\r\n");
    Reply::Raw(format!("{head}{body}").into_bytes())
}

#[test]
fn a_new_object_takes_its_kind_from_the_catalog_and_shows_no_body() {
    let entry = by_id("autoscaler").unwrap();
    let kind = ObjectKind::of(entry, "v1").unwrap();
    assert_eq!(kind.api_version(), "autoscaling/v1");
    assert_eq!((kind.plural(), kind.kind()), (entry.plural, entry.kind));
    for version in ["", "v1/pods", "..", "V1"] {
        assert!(ObjectKind::of(entry, version).is_err(), "{version:?}");
    }

    let shown = format!("{:?}", config_map(settings()).unwrap());
    assert_eq!(shown, "NewObject(ConfigMap shop/\"settings\")");
    for (place, value) in [
        ("/kind", json!("Secret")),
        ("/apiVersion", json!("v2")),
        ("/metadata/name", json!("")),
        ("/metadata/namespace", json!("")),
    ] {
        let mut object = settings();
        *object.pointer_mut(place).unwrap() = value;
        let refused = config_map(object).unwrap_err();
        assert_eq!(refused.outcome(), Outcome::NotSent, "{place}");
    }
    let secret = ObjectKind::of(by_id("secret").unwrap(), "v1").unwrap();
    let mut object = settings();
    object["kind"] = json!("Secret");
    assert!(NewObject::of(&secret, object).is_err());
}

#[tokio::test]
async fn warnings_of_the_cluster_are_read_and_cleaned() {
    let key = TOKEN.replace('.', "\\.");
    let mut sent = vec![
        r#"299 - "unknown \"replicaz\" \\ kept", 299 host:443 "one, two" "Sun, 27 Dec 2026 10:00:00 GMT""#.to_owned(),
        r#"199 - "of a cache", 299 - "after it""#.to_owned(),
        format!("299 - \"the key {key}\""),
        format!("299 - \"split {}\u{200b}{}\"", &TOKEN[..9], &TOKEN[9..]),
        "299 - \"tab\there\u{202e}\"".to_owned(),
        "299 - bare words".to_owned(),
        "299 - \"without an end".to_owned(),
        format!("299 - \"{}\"", "x".repeat(400)),
    ];
    sent.extend((0..9).map(|_| "299 - \"more\"".to_owned()));
    let cluster = Cluster::start(move |_| answered(&sent, &settings().to_string()));
    let object = config_map(settings()).unwrap();
    let taken = cluster.client().create(&object).await.unwrap();
    assert_eq!(taken.uid, "u-7");
    let long = "x".repeat(300);
    assert_eq!(
        taken.warnings,
        [
            "unknown \"replicaz\" \\ kept",
            "one, two",
            "after it",
            "the key ***",
            "split ***",
            "tab here",
            long.as_str(),
            "more",
            "more",
            "more",
        ]
    );
}

#[tokio::test]
async fn an_object_that_is_there_already_differs_from_another_conflict() {
    for (reason, is_there) in [("AlreadyExists", true), ("Conflict", false), ("", false)] {
        let body = json!({ "reason": reason, "message": format!("no {TOKEN}") });
        let cluster = Cluster::start(move |_| Reply::Json(409, body.clone()));
        let object = config_map(settings()).unwrap();
        let error = cluster.client().create(&object).await.unwrap_err();
        let text = "no ***".to_owned();
        let expected = if is_there {
            Error::Exists { text }
        } else {
            Error::Conflict { text }
        };
        assert_eq!(error, expected);
        assert_eq!(error.outcome(), Outcome::Refused);
        assert_eq!(error.status(), Some(409));
    }
}

#[tokio::test]
async fn an_answer_that_is_lost_or_about_another_object_is_not_a_refusal() {
    let another = |place: &str, text: &str| {
        let mut object = settings();
        *object.pointer_mut(place).unwrap() = json!(text);
        object.to_string()
    };
    for body in [
        another("/metadata/name", "other"),
        another("/metadata/namespace", "data"),
        another("/kind", "Service"),
        "{}".to_owned(),
    ] {
        let cluster = Cluster::start(move |_| answered(&[], &body));
        let object = config_map(settings()).unwrap();
        let client = cluster.client();
        for error in [
            client.dry_run_create(&object).await.unwrap_err(),
            client.create(&object).await.unwrap_err(),
        ] {
            assert!(matches!(error, Error::Broken { status: None, .. }));
            assert_eq!(error.outcome(), Outcome::Lost);
        }
    }
    let torn = b"HTTP/1.1 201 Created\r\nContent-Length: 400\r\n\r\n{".to_vec();
    for bytes in [Vec::new(), torn] {
        let cluster = Cluster::start(move |_| Reply::Raw(bytes.clone()));
        let object = config_map(settings()).unwrap();
        let error = cluster.client().create(&object).await.unwrap_err();
        assert_eq!(error.outcome(), Outcome::Lost, "{error:?}");
        assert_eq!(cluster.seen().len(), 1);
    }
}
