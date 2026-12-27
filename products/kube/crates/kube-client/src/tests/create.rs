use serde_json::{Value, json};

use super::server::{Cluster, Reply, TOKEN};
use crate::address::{Namespace, ObjectKind};
use crate::catalog::by_id;
use crate::create::{NewObject, SecretFlaw};
use crate::error::{Error, Outcome};
use crate::ownership::Owner;
use crate::yaml::read_many;

const VALUE: &str = "words-of-the-owner";
const UNSAID: &str = "the words of the cluster are left out";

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

fn secret(text: &str) -> Result<(NewObject, Option<Owner>), SecretFlaw> {
    let mut document = read_many(text).unwrap().pop().unwrap();
    document.remove(&["metadata", "uid"]);
    document.remove(&["metadata", "annotations", "applied"]);
    NewObject::secret(document, &Namespace::parse("shop").unwrap())
}

#[tokio::test]
async fn a_secret_is_sent_as_it_was_read_and_its_answer_is_not_repeated() {
    let text = r#"
apiVersion: v1
kind: Secret
metadata:
  name: db
  uid: old
  labels:
    kustomize.toolkit.fluxcd.io/name: apps
  annotations:
    note: 'a "b" \ é'
    applied: words-of-the-owner
type: Opaque
immutable: true
data:
  empty: ''
  password: |
    d29yZHMt
    b2YtdGhlLW93bmVy
stringData:
  greeting: |
    hello
      there
"#;
    let (object, owner) = secret(text).unwrap();
    assert_eq!(owner.unwrap().name, "apps");
    assert_eq!(object.value(), None);
    assert_eq!(format!("{object:?}"), "NewObject(Secret shop/\"db\")");

    let warning = [format!("299 - \"{VALUE} is weak\"")];
    let cluster = Cluster::start(move |seen| {
        let mut made = seen.json();
        made["metadata"]["uid"] = json!("u-db");
        answered(&warning, &made.to_string())
    });
    let taken = cluster.client().create(&object).await.unwrap();
    assert_eq!(
        (taken.uid.as_str(), taken.warnings),
        ("u-db", vec![UNSAID.to_owned()])
    );
    let sent = cluster.seen().pop().unwrap();
    let path = "/api/v1/namespaces/shop/secrets?";
    assert!(sent.target.starts_with(path), "{}", sent.target);
    let expected = json!({
        "apiVersion": "v1",
        "data": { "empty": "", "password": "d29yZHMt\nb2YtdGhlLW93bmVy\n" },
        "immutable": true,
        "kind": "Secret",
        "metadata": {
            "annotations": { "note": r#"a "b" \ é"# },
            "labels": { "kustomize.toolkit.fluxcd.io/name": "apps" },
            "name": "db",
            "namespace": "shop",
        },
        "stringData": { "greeting": "hello\n  there\n" },
        "type": "Opaque",
    });
    assert_eq!(sent.body, expected.to_string());
}

#[test]
fn a_value_that_a_secret_cannot_hold_is_named_by_its_key() {
    let mistyped = |path: &str, wanted| {
        let path = path.to_owned();
        Some(SecretFlaw::Type { path, wanted })
    };
    let unpacked = Some(SecretFlaw::Encoding {
        path: "data.key".to_owned(),
    });
    let paths = ["binaryData", "stringdata"].map(str::to_owned).to_vec();
    let unknown = Some(SecretFlaw::Unknown { paths });
    for (part, flaw) in [
        ("data: { key: 'YQ==' }", None),
        (r#"data: { key: "Y\r\nQ==" }"#, None),
        ("data:", None),
        ("stringData: { key: 'not base64' }", None),
        ("data: { key: 'YQ' }", unpacked.clone()),
        ("data: { key: 'YQ=a' }", unpacked.clone()),
        ("data: { key: 'Y===' }", unpacked.clone()),
        ("data: { key: 'YQ-_' }", unpacked.clone()),
        ("data: { key: 'Y Q=' }", unpacked),
        ("data: { key: 1234 }", mistyped("data.key", "string")),
        ("stringData: { key: }", mistyped("stringData.key", "string")),
        ("stringData: [a]", mistyped("stringData", "object")),
        ("type:\nimmutable: true", None),
        ("type: 7", mistyped("type", "string")),
        ("immutable: 'yes'", mistyped("immutable", "bool")),
        ("stringdata: {}\nbinaryData: {}", unknown),
    ] {
        let head = "apiVersion: v1\nkind: Secret\nmetadata: { name: db }\n";
        assert_eq!(secret(&format!("{head}{part}")).err(), flaw, "{part}");
    }
    for part in ["labels", "annotations"] {
        let own = format!("{part}: {{ team: true }}");
        let text = format!("apiVersion: v1\nkind: Secret\nmetadata: {{ name: db, {own} }}\n");
        let path = format!("metadata.{part}.team");
        assert_eq!(secret(&text).err(), mistyped(&path, "string"), "{part}");
    }
    for head in [
        "apiVersion: v1\nkind: ConfigMap\nmetadata: { name: db }",
        "apiVersion: v2\nkind: Secret\nmetadata: { name: db }",
        "apiVersion: v1\nkind: Secret\nmetadata: { name: '' }",
        "apiVersion: v1\nkind: Secret\nmetadata: { name: db, resourceVersion: '4' }",
    ] {
        assert_eq!(secret(head).err(), Some(SecretFlaw::Body), "{head}");
    }
}

#[tokio::test]
async fn a_refusal_about_a_secret_keeps_its_status_and_none_of_its_words() {
    let causes = json!([{ "field": VALUE, "message": VALUE }]);
    let told = json!({ "message": VALUE, "details": { "causes": causes } });
    let there = json!({ "message": VALUE, "reason": "AlreadyExists" });
    let hook = json!({ "message": "admission webhook \"a\" does not support dry run" });
    let right = format!("User \"{VALUE}\" cannot create resource \"secrets\" in API group");
    let rule = format!("admission webhook \"a\" denied the request: {right}");
    let [right, rule] = [right, rule].map(|text| json!({ "message": text }));
    for (status, body, meaning) in [
        (400, hook, "unrehearsed"),
        (400, told.clone(), ""),
        (403, right, "withheld"),
        (403, rule, ""),
        (403, told.clone(), ""),
        (409, there, ""),
        (422, told.clone(), ""),
        (503, told, ""),
    ] {
        let answer = body.clone();
        let cluster = Cluster::start(move |_| Reply::Json(status, answer.clone()));
        let text = "apiVersion: v1\nkind: Secret\nmetadata: { name: db }\n";
        let (object, _) = secret(text).unwrap();
        let error = cluster.client().create(&object).await.unwrap_err();
        assert_eq!(error.status(), Some(status));
        assert_eq!(matches!(error, Error::Exists { .. }), status == 409);
        assert_eq!(error.is_unrehearsed(), meaning == "unrehearsed", "{body}");
        let is_withheld = error.is_withheld_for(&["create"]);
        assert_eq!(is_withheld, meaning == "withheld", "{body}");
        assert!(!format!("{error:?}").contains(VALUE), "{error:?}");
    }
}
