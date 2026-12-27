use std::slice;

use keel::prelude::*;
use keel::types::Scope;
use keel_testkit::{Harness, Who, tokio};

use crate::fake::{Answer, Fake, Seen, packed};
use crate::live::flushed;
use crate::object_create::{
    CHECK, CREATE, START, asked, cluster, is_dry, is_of, map, object, parts, sent, told,
};
use crate::object_yaml::{address, key, writes};
use crate::objects::words;
use crate::secrets::{Captured, VALUE, repeats, tables_holding};
use crate::support::{PRODUCTION, attach, booted, data, execute, planted, seeded};

const HERE: &str = "[\"shop\"]";
const SECRETS: &str = "/api/v1/namespaces/shop/secrets";
const LAST_APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";
const KEY_OF_AN_ACCOUNT: &str = "kubernetes.io/service-account-token";

async fn open(harness: &Harness, fake: &Fake, access: &str, namespaces: &str) {
    attach(harness, fake, access, namespaces).await;
    execute(harness, "UPDATE kube_cluster SET secrets = true").await;
}

fn secret(name: &str, part: &Value) -> String {
    let mut object = json!({
        "apiVersion": "v1", "kind": "Secret", "metadata": { "name": name },
    });
    for (key, value) in part.as_object().expect("the fields") {
        object[key] = value.clone();
    }
    format!("{object}\n")
}

fn holding(name: &str) -> String {
    let applied = json!({ "stringData": { "password": VALUE } }).to_string();
    let part = json!({
        "metadata": { "name": name, "annotations": { LAST_APPLIED: applied, "team": "shop" } },
        "data": { "packed": packed(VALUE) },
        "stringData": { "password": VALUE },
    });
    secret(name, &part)
}

#[tokio::test]
async fn a_secret_is_closed_by_the_level_the_place_and_the_rights_of_the_person() {
    let fake = cluster(&[], |_| None);
    let harness = seeded().await;
    let one = object("v1", "Secret", &json!({ "name": "one" }));
    let placed = |namespace: &str| {
        let metadata = json!({ "name": "one", "namespace": namespace });
        object("v1", "Secret", &metadata)
    };
    for (access, namespaces, text, reason) in [
        ("view", "null", one.clone(), "create_view_only"),
        ("work", "null", one.clone(), "create_full"),
        ("full", "null", placed("keel-access"), "create_own"),
        ("full", HERE, placed("blog"), "outside"),
    ] {
        open(&harness, &fake, access, namespaces).await;
        for function in [CHECK, CREATE] {
            let reply = asked(&harness, function, &text, true).await;
            assert_eq!(parts(&reply, "outcome"), ["closed"], "{function} {reason}");
            let key = format!("kube.object.refusal.{reason}.text");
            assert_eq!(parts(&reply, "error"), [json!(key)], "{function}");
        }
    }

    open(&harness, &fake, "full", HERE).await;
    let mut person = harness.principal(Who::Admin).clone();
    person.scope = Scope::Functions([START, CHECK, CREATE].map(str::to_owned).to_vec());
    let params = json!({ "cluster": PRODUCTION, "kind": "secret" });
    let begun = harness.call_as_principal(&person, START, params).await;
    let refusal = &data(&begun)["refusal"];
    assert_eq!(refusal["reason"], json!("create_unseen"));
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());

    let text = [one, map("beside")].join("---\n");
    for function in [CHECK, CREATE] {
        let params = json!({ "cluster": PRODUCTION, "namespace": "shop", "text": text });
        let reply = harness.call_as_principal(&person, function, params).await;
        assert_eq!(parts(&reply, "outcome"), ["closed", "ready"], "{function}");
        let why = "You may not see Secrets, so you cannot create them either";
        assert_eq!(parts(&reply, "reason")[0], json!(why), "{function}");
    }
    assert!(fake.seen().iter().all(|seen| seen.path != SECRETS));
    assert_eq!(sent(&fake), Vec::<String>::new());
    harness.finish().await;
}

#[tokio::test]
async fn a_value_the_cluster_would_not_take_is_named_by_its_key_and_not_sent() {
    let fake = cluster(&[], |_| None);
    let harness = seeded().await;
    open(&harness, &fake, "full", HERE).await;
    let unpacked = "This value is not base64. Put plain text under stringData";
    let mistyped = "This field takes a value of the type string";
    for (part, path, why) in [
        (json!({ "data": { "key": VALUE } }), "data.key", unpacked),
        (json!({ "data": { "key": 1234 } }), "data.key", mistyped),
        (
            json!({ "stringData": { "key": true } }),
            "stringData.key",
            mistyped,
        ),
    ] {
        let reply = asked(&harness, CREATE, &secret("wrong", &part), false).await;
        assert_eq!(parts(&reply, "outcome"), ["refused"], "{part}");
        let reasons = json!([{ "path": path, "text": why }]);
        assert_eq!(parts(&reply, "reasons"), [reasons], "{part}");
        assert!(!data(&reply).to_string().contains(VALUE), "{part}");
    }
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    harness.finish().await;
}

#[tokio::test]
async fn a_secret_is_created_beside_other_objects_and_opens_its_own_page() {
    let fake = cluster(&[&format!("{SECRETS}/there")], |_| None);
    let harness = seeded().await;
    open(&harness, &fake, "full", HERE).await;
    let page = |name: &str| {
        let params = json!({ "id": address("secret", name), "cluster": PRODUCTION });
        json!({ "screen": "kube.secret.get", "params": params })
    };
    let reply = asked(&harness, CREATE, &holding("there"), false).await;
    assert_eq!(parts(&reply, "outcome"), ["exists"]);
    assert_eq!(parts(&reply, "open"), [page("there")]);

    let deployment = object("apps/v1", "Deployment", &json!({ "name": "till" }));
    let text = [holding("till-key"), deployment].join("---\n");
    let reply = asked(&harness, CREATE, &text, false).await;
    assert_eq!(parts(&reply, "outcome"), ["created"; 2]);
    assert_eq!(parts(&reply, "open")[0], page("till-key"));
    let applied = json!([format!("metadata.annotations[{LAST_APPLIED}]")]);
    assert_eq!(parts(&reply, "leftOut")[0], applied);
    let made = writes(&fake).into_iter().rfind(|seen| seen.path == SECRETS);
    assert_eq!(
        made.expect("a request").body,
        json!({
            "apiVersion": "v1", "kind": "Secret",
            "metadata": {
                "name": "till-key", "namespace": "shop", "annotations": { "team": "shop" },
            },
            "data": { "packed": packed(VALUE) },
            "stringData": { "password": VALUE },
        })
    );

    let part = json!({ "type": KEY_OF_AN_ACCOUNT });
    let text = secret("account-key", &part);
    let before = sent(&fake).len();
    let reply = asked(&harness, CREATE, &text, false).await;
    assert_eq!(key(&reply), "kube.object.create.error.unagreed");
    assert_eq!(sent(&fake).len(), before);
    let reply = asked(&harness, CREATE, &text, true).await;
    assert_eq!(parts(&reply, "outcome"), ["created"]);
    let risks = json!([{ "code": "rights", "container": null }]);
    assert_eq!(parts(&reply, "risks"), [risks]);
    let record = told("account-key").pop().expect("a record");
    assert_eq!(record.params["risks"], json!(["rights"]));
    harness.finish().await;
}

fn telling(seen: &Seen) -> Option<Answer> {
    let said = format!("the values {VALUE} and {} are odd", packed(VALUE));
    if is_of(seen, "lost") && !is_dry(seen) {
        return Some(Answer::Torn);
    }
    if is_of(seen, "odd") {
        let mut kept = seen.body.clone();
        kept["metadata"]["uid"] = json!("u-odd");
        return Some(Answer::Warned(201, kept, vec![said]));
    }
    let status = [("bad", 422), ("barred", 403), ("busy", 503)]
        .into_iter()
        .find_map(|(name, status)| is_of(seen, name).then_some(status))?;
    let causes = json!([{ "field": "data.packed", "message": said }]);
    let body = json!({ "message": said, "details": { "causes": causes } });
    Some(Answer::Json(status, body))
}

#[tokio::test]
async fn a_value_of_a_secret_is_in_no_answer_audit_table_or_log() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(captured.clone())
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);
    tracing::warn!("the capture of this test is live");
    let fake = cluster(&[], telling);
    let harness = planted(booted(Some(&keel_system::audit::MODULE)).await).await;
    open(&harness, &fake, "full", HERE).await;

    let unspoken = "Its words are not shown, because they can repeat a value";
    let forbidden = words(&harness, "kube.cluster.error.forbidden", &json!({}));
    let lost = words(&harness, "kube.object.create.error.lost", &json!({}));
    let refused = |why: &str| json!(format!("The cluster refused: {why}"));
    let unchecked = json!(format!("The cluster did not check this object: {unspoken}"));
    let warned =
        json!(["The cluster gave warnings. They are not shown, because they can repeat a value"]);
    for (name, check, create, reason, warnings) in [
        ("odd", "ready", "created", Value::Null, warned),
        ("bad", "refused", "refused", refused(unspoken), json!([])),
        (
            "barred",
            "refused",
            "refused",
            refused(&forbidden),
            json!([]),
        ),
        ("busy", "unchecked", "unchecked", unchecked, json!([])),
        ("lost", "ready", "lost", json!(lost), json!([])),
    ] {
        for (function, outcome) in [(CHECK, check), (CREATE, create)] {
            let reply = asked(&harness, function, &holding(name), false).await;
            assert_eq!(parts(&reply, "outcome"), [outcome], "{function} {name}");
            let warnings = slice::from_ref(&warnings);
            assert_eq!(parts(&reply, "warnings"), warnings, "{function} {name}");
            if outcome != "ready" {
                let reason = slice::from_ref(&reason);
                assert_eq!(parts(&reply, "reason"), reason, "{function} {name}");
            }
            assert!(!repeats(&data(&reply).to_string()), "{function} {name}");
        }
    }

    flushed(&harness).await;
    let trail = format!(
        "SELECT concat_ws(' ', params_redacted::text) FROM audit_call WHERE function = '{CREATE}'"
    );
    let audited = harness.database().rows(&trail).await;
    assert_eq!(audited.len(), 5, "{audited:?}");
    assert!(audited.iter().all(|row| !row.contains("password")));
    let log = captured.text();
    assert!(log.contains("the capture of this test is live"));
    assert!(!repeats(&log));
    for value in [VALUE.to_owned(), packed(VALUE)] {
        assert_eq!(tables_holding(&harness, &value).await, Vec::<String>::new());
    }
    harness.finish().await;
}
