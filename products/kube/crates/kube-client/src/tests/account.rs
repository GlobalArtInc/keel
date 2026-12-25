use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::server::{Ca, TOKEN};
use crate::account::{Refusal, read_answer};
use crate::credential::Credential;

fn packed(text: &str) -> Value {
    json!(STANDARD.encode(text))
}

fn answer(ca: &Ca) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "type": "kubernetes.io/service-account-token",
        "metadata": {
            "name": "keel",
            "namespace": "keel-access",
            "uid": "s-1",
            "labels": { "app.kubernetes.io/managed-by": "keelkube" },
        },
        "data": {
            "ca.crt": packed(&ca.pem()),
            "namespace": packed("keel-access"),
            "token": packed(TOKEN),
        },
    })
}

#[test]
fn a_pasted_answer_is_read_from_yaml_and_from_json() {
    let ca = Ca::new();
    let answer = answer(&ca);
    for text in [
        serde_yaml_ng::to_string(&answer).unwrap(),
        serde_json::to_string_pretty(&answer).unwrap(),
    ] {
        let read = read_answer(&text).unwrap();
        assert_eq!(read.authority.pem(), ca.pem().trim());
        assert!(matches!(&read.credential, Credential::Token(token) if token.expose() == TOKEN));
        assert!(!format!("{read:?}").contains(&TOKEN[..8]));
        assert!(read.of_manifest);
    }
    for (pointer, other) in [
        ("/metadata/namespace", json!("default")),
        ("/metadata/name", json!("robot")),
        ("/metadata/labels", Value::Null),
        ("/metadata", Value::Null),
    ] {
        let mut answer = answer.clone();
        *answer.pointer_mut(pointer).unwrap() = other;
        let read = read_answer(&answer.to_string()).unwrap();
        assert!(!read.of_manifest, "{pointer}");
    }
}

#[test]
fn a_pasted_answer_without_a_usable_token_is_refused_by_name() {
    let ca = Ca::new();
    let good = answer(&ca);
    let changed = |pointer: &str, value: Value| {
        let mut answer = good.clone();
        *answer.pointer_mut(pointer).unwrap() = value;
        answer.to_string()
    };
    for (text, expected) in [
        ("x".repeat((256 << 10) + 1), Refusal::TooLarge),
        (
            format!("a: &a \"{}\"\nb: [*a, *a, *a]\n", "x".repeat(500)),
            Refusal::Anchors,
        ),
        (TOKEN.to_owned(), Refusal::Unreadable),
        (changed("/kind", json!("ConfigMap")), Refusal::Kind),
        (changed("/kind", json!("List")), Refusal::Kind),
        (changed("/apiVersion", json!("v2")), Refusal::Kind),
        (changed("/type", json!("Opaque")), Refusal::Type),
        (changed("/data", Value::Null), Refusal::NoToken),
        (changed("/data/token", json!("")), Refusal::NoToken),
        (changed("/data/token", json!("!!")), Refusal::Token),
        (changed("/data/token", packed(" \n")), Refusal::Token),
        (changed("/data/token", packed("two words")), Refusal::Token),
        (changed("/data/ca.crt", json!("")), Refusal::Authority),
        (changed("/data/ca.crt", packed("none")), Refusal::Authority),
    ] {
        assert_eq!(read_answer(&text).unwrap_err(), expected, "{text:.60}");
    }
}
