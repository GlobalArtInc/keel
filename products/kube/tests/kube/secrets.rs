use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::system::AuditOutcome;
use keel::types::{ErrorCode, Scope};
use keel_testkit::{Harness, Reply, Who, tokio};
use tracing_subscriber::fmt::MakeWriter;

use crate::fake::{Answer, Fake, Seen, packed};
use crate::object_yaml::key;
use crate::objects::{list, paths, row, rows, table, words};
use crate::support::{
    PRODUCTION, STAGING, attach, booted, data, execute, journal, planted, seeded,
};

pub(crate) const LIST: &str = "kube.secret.list";
pub(crate) const GET: &str = "kube.secret.get";
pub(crate) const REVEAL: &str = "kube.secret.reveal";
const HERE: &str = "[\"shop\"]";
const TABLE: &str = "/api/v1/namespaces/shop/secrets";
const SECRET: &str = "/api/v1/namespaces/shop/secrets/db";
const EVENTS: &str = "/api/v1/namespaces/shop/events";
pub(crate) const VALUE: &str = "words-of-the-owner";
pub(crate) const LARGE: usize = (256 << 10) + 1;
const PAUSE: Duration = Duration::from_millis(500);

#[derive(Clone, Default)]
pub(crate) struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

impl io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'w> MakeWriter<'w> for Captured {
    type Writer = Self;

    fn make_writer(&'w self) -> Self::Writer {
        self.clone()
    }
}

fn secret() -> Value {
    json!({
        "apiVersion": "v1", "kind": "Secret", "type": "Opaque", "immutable": true,
        "metadata": {
            "name": "db", "namespace": "shop", "uid": "u-db",
            "creationTimestamp": "2026-12-25T15:20:00Z",
            "labels": { "kustomize.toolkit.fluxcd.io/name": "apps", "app": "checkout" },
            "annotations": {
                "kubectl.kubernetes.io/last-applied-configuration":
                    json!({ "stringData": { "password": VALUE } }).to_string(),
            },
            "ownerReferences": [{
                "apiVersion": "apps/v1", "kind": "Deployment", "name": "checkout",
                "uid": "o1", "controller": true,
            }],
        },
        "data": {
            "large": packed(&"x".repeat(LARGE)),
            "password": packed(VALUE),
            "store.p12": "AAECAw==",
        },
    })
}

fn vault(seen: &Seen) -> Answer {
    match seen.path.as_str() {
        TABLE => {
            let cells = json!(["db", "Opaque", 3, "3d"]);
            table(
                &["Name", "Type", "Data", "Age"],
                &[row("shop", "db", cells)],
                "",
            )
        }
        SECRET => Answer::Json(200, secret()),
        EVENTS if seen.query.contains("Secret") => Answer::Json(
            200,
            json!({ "items": [{
                "metadata": { "name": "e1", "namespace": "shop" },
                "involvedObject": { "apiVersion": "v1", "kind": "Secret", "name": "db", "uid": "u-db" },
                "type": "Normal", "reason": "Updated", "message": "written again", "count": 2,
                "lastTimestamp": "2026-12-25T16:00:00Z",
            }] }),
        ),
        _ => Answer::Json(404, json!({ "message": "not found" })),
    }
}

async fn open(harness: &Harness, fake: &Fake) {
    attach(harness, fake, "view", HERE).await;
    execute(harness, "UPDATE kube_cluster SET secrets = true").await;
}

fn address(rest: &str) -> String {
    format!("{PRODUCTION}/{rest}")
}

fn shown(key: &str) -> Value {
    json!({ "id": address("secret/shop/db/u-db"), "key": key })
}

async fn page(harness: &Harness, rest: &str) -> Value {
    let params = json!({ "id": address(rest), "cluster": PRODUCTION });
    data(&harness.call(Who::Admin, GET, params).await).clone()
}

pub(crate) fn repeats(text: &str) -> bool {
    text.contains(VALUE) || text.contains(&packed(VALUE))
}

pub(crate) async fn tables_holding(harness: &Harness, value: &str) -> Vec<String> {
    let database = harness.database();
    let tables = database
        .rows(
            "SELECT format('%I.%I', schemaname, tablename) FROM pg_tables
             WHERE schemaname NOT IN ('pg_catalog', 'information_schema')",
        )
        .await;
    assert!(!tables.is_empty());
    let mut holding = Vec::new();
    for table in tables {
        let found =
            format!("SELECT kept::text FROM {table} kept WHERE strpos(kept::text, '{value}') > 0");
        if !database.rows(&found).await.is_empty() {
            holding.push(table);
        }
    }
    holding
}

#[tokio::test]
async fn nothing_is_asked_of_the_cluster_until_secrets_are_allowed() {
    let fake = Fake::start(vault);
    let harness = seeded().await;
    attach(&harness, &fake, "full", "null").await;

    let told = ["title", "text"].map(|part| {
        let key = format!("kube.object.refusal.secrets_off.{part}");
        words(&harness, &key, &json!({}))
    });
    let listed = list(&harness, LIST, json!({})).await;
    let notice = ["title", "text"].map(|part| &listed["notice"][part]);
    assert_eq!((rows(&listed).len(), json!(notice)), (0, json!(told)));
    assert_eq!(
        listed["notice"]["open"]["screen"],
        json!("kube.cluster.edit")
    );
    let closed = page(&harness, "secret/shop/db").await;
    assert_eq!(
        closed["refusal"],
        json!({ "reason": "secrets_off", "title": told[0], "text": told[1] })
    );
    assert_eq!(
        (&closed["keys"], &closed["actions"]["reveal"]["allowed"]),
        (&json!([]), &json!(false))
    );
    let reply = harness.call(Who::Admin, REVEAL, shown("password")).await;
    assert_eq!(key(&reply), "kube.object.refusal.secrets_off.text");
    assert_eq!(paths(&fake), Vec::<String>::new());
    harness.finish().await;
}

#[tokio::test]
async fn secrets_are_listed_from_a_table_and_a_whole_list_is_refused() {
    let fake = Fake::start(vault);
    let harness = seeded().await;
    open(&harness, &fake).await;

    let listed = list(&harness, LIST, json!({})).await;
    assert_eq!(
        listed["data"],
        json!([{
            "id": address("secret/shop/db/u-db"), "object": address("secret/shop/db"),
            "name": "db", "namespace": "shop", "type": "Opaque", "keys": 3,
            "createdAt": "2026-12-25T15:20:00Z",
        }])
    );
    assert_eq!(paths(&fake), [TABLE]);

    let whole =
        Fake::start(|_| Answer::Json(200, json!({ "kind": "SecretList", "items": [secret()] })));
    open(&harness, &whole).await;
    let refused = list(&harness, LIST, json!({})).await;
    assert!(rows(&refused).is_empty());
    let title = words(&harness, "kube.object.refusal.silent.title", &json!({}));
    assert_eq!(refused["notice"]["title"], json!(title));
    assert!(!repeats(&refused.to_string()), "{refused}");
    harness.finish().await;
}

#[tokio::test]
async fn the_page_of_a_secret_has_its_keys_and_their_sizes_and_no_value() {
    let fake = Fake::start(vault);
    let harness = seeded().await;
    open(&harness, &fake).await;

    let found = page(&harness, "secret/shop/db").await;
    assert_eq!(
        found,
        json!({
            "id": address("secret/shop/db/u-db"), "object": address("secret/shop/db"),
            "cluster": { "id": PRODUCTION, "name": "production" },
            "kind": "Secret", "name": "db", "namespace": "shop", "type": "Opaque",
            "immutable": true, "createdAt": "2026-12-25T15:20:00Z", "refusal": null,
            "managed": { "by": "flux", "name": "apps", "namespace": null },
            "owner": { "kind": "Deployment", "name": "checkout", "open": {
                "screen": "kube.workload.get",
                "params": { "id": "00000000000000000000000011" },
            } },
            "keys": [
                { "name": "large", "bytes": LARGE, "binary": false },
                { "name": "password", "bytes": VALUE.len(), "binary": false },
                { "name": "store.p12", "bytes": 4, "binary": true },
            ],
            "labels": [
                { "name": "app", "value": "checkout" },
                { "name": "kustomize.toolkit.fluxcd.io/name", "value": "apps" },
            ],
            "events": [{ "type": "Normal", "reason": "Updated", "message": "written again",
                         "count": 2, "lastAt": "2026-12-25T16:00:00Z" }],
            "denied": [], "unread": [],
            "actions": { "reveal": { "allowed": true, "reason": null } },
        })
    );

    assert_eq!(page(&harness, "secret/shop/db/u-replaced").await, found);

    for (rest, reason) in [
        ("secret/shop/gone", "absent"),
        ("secret/bank/db", "outside"),
        ("secret/bank/db/u-db", "outside"),
    ] {
        let refused = page(&harness, rest).await;
        assert_eq!(refused["refusal"]["reason"], json!(reason), "{rest}");
        assert_eq!(refused["keys"], json!([]), "{rest}");
    }
    let misplaced = "kube.object.error.address";
    for params in [
        json!({ "id": address("secret/shop/db"), "cluster": STAGING }),
        json!({ "id": address("secret/shop/db/u-db"), "cluster": STAGING }),
        json!({ "id": address("secret/shop/db/") }),
        json!({ "id": address("secret/shop/db/u/db") }),
        json!({ "id": address("config_map/shop/settings") }),
        json!({ "id": address("secrets./shop/db") }),
    ] {
        let reply = harness.call(Who::Admin, GET, params.clone()).await;
        assert_eq!(key(&reply), misplaced, "{params}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_functions_of_other_objects_stay_closed_for_an_allowed_secret() {
    let fake = Fake::start(vault);
    let harness = seeded().await;
    open(&harness, &fake).await;
    let object = json!({ "id": address("secret/shop/db") });
    let ids = json!({ "ids": [address("secret/shop/db/u-db")] });
    let (address, kind) = ("kube.object.error.address", "kube.workload.error.kind");
    for (function, params, refusal) in [
        ("kube.object.get", &object, address),
        ("kube.object.yaml", &object, address),
        ("kube.object.delete", &ids, kind),
        ("kube.object.delete.preview", &ids, kind),
    ] {
        let reply = harness.call(Who::Admin, function, params.clone()).await;
        assert_eq!(key(&reply), refusal, "{function}");
    }
    assert_eq!(paths(&fake), Vec::<String>::new());
    harness.finish().await;
}

#[tokio::test]
async fn a_value_is_in_its_answer_and_nowhere_else() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(captured.clone())
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);
    tracing::warn!("the capture of this test is live");
    let fake = Fake::start(vault);
    let harness = planted(booted(Some(&keel_system::audit::MODULE)).await).await;
    open(&harness, &fake).await;

    list(&harness, LIST, json!({})).await;
    page(&harness, "secret/shop/db").await;
    for (name, value, bytes) in [
        ("password", json!(VALUE), VALUE.len()),
        ("store.p12", Value::Null, 4),
    ] {
        let reply = harness.call(Who::Admin, REVEAL, shown(name)).await;
        assert_eq!(
            data(&reply),
            &json!({ "key": name, "value": value, "binary": value.is_null(), "bytes": bytes })
        );
    }
    let stranger = json!({ "id": address("secret/shop/db/u-old"), "key": "password" });
    let gone = json!({ "id": address("secret/shop/gone/u-db"), "key": "password" });
    let outside = json!({ "id": address("secret/bank/db/u-db"), "key": "password" });
    for (params, refusal) in [
        (stranger, "kube.secret.error.replaced"),
        (gone, "kube.object.error.gone"),
        (outside, "kube.object.refusal.outside.text"),
        (shown("large"), "kube.secret.error.too_large"),
        (shown("login"), "kube.secret.error.key"),
        (shown("a/b"), "kube.secret.error.key"),
    ] {
        let reply = harness.call(Who::Admin, REVEAL, params.clone()).await;
        assert_eq!(key(&reply), refusal, "{params}");
        assert!(!repeats(&format!("{:?}", reply.error())), "{params}");
    }

    let log = captured.text();
    assert!(log.contains("the capture of this test is live"));
    assert!(!repeats(&log));

    let admin = harness.principal(Who::Admin).id;
    let trail = format!(
        "SELECT concat_ws(' ', principal_id, subject, params_redacted->>'cluster',
                params_redacted->>'clusterId', params_redacted->>'namespace',
                params_redacted->>'name', params_redacted->>'key',
                (SELECT count(*) FROM jsonb_object_keys(params_redacted)), after::text)
         FROM audit_call WHERE function = '{REVEAL}' ORDER BY params_redacted->>'key'"
    );
    let named = ["password", "store.p12"].map(|name| {
        let object = address("secret/shop/db");
        format!("{admin} {object} production {PRODUCTION} shop db {name} 5")
    });
    assert_eq!(harness.database().rows(&trail).await, named);
    for value in [VALUE.to_owned(), packed(VALUE)] {
        assert_eq!(tables_holding(&harness, &value).await, Vec::<String>::new());
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_values_of_the_namespace_of_keel_are_shown_to_nobody() {
    let own = "secret/keel-access/keel-token";
    let fake = Fake::start(|seen| {
        if seen.path == "/api/v1/namespaces/keel-access/secrets/keel-token" {
            let mut kept = secret();
            kept["metadata"]["name"] = json!("keel-token");
            kept["metadata"]["namespace"] = json!("keel-access");
            return Answer::Json(200, kept);
        }
        Answer::Json(404, json!({ "message": "not found" }))
    });
    let harness = seeded().await;
    let picked = json!({ "id": address(&format!("{own}/u-db")), "key": "password" });
    for (access, secrets) in [("view", true), ("full", true), ("full", false)] {
        attach(&harness, &fake, access, "null").await;
        execute(
            &harness,
            &format!("UPDATE kube_cluster SET secrets = {secrets}"),
        )
        .await;
        let reply = harness.call(Who::Admin, REVEAL, picked.clone()).await;
        let error = reply.error().expect("a refusal");
        assert_eq!(error.code, ErrorCode::Forbidden, "{access} {secrets}");
        assert_eq!(key(&reply), "kube.secret.error.own", "{access} {secrets}");
    }
    assert_eq!(paths(&fake), Vec::<String>::new());

    let subject = address(own);
    let written: Vec<_> = journal()
        .into_iter()
        .filter(|event| {
            event.function == REVEAL && event.subject.as_deref() == Some(subject.as_str())
        })
        .collect();
    assert_eq!(written.len(), 3);
    for event in &written {
        assert!(matches!(event.outcome, AuditOutcome::Failed { .. }));
        assert_eq!(event.params["key"], json!("password"));
    }

    execute(&harness, "UPDATE kube_cluster SET secrets = true").await;
    let found = page(&harness, own).await;
    assert_eq!(found["keys"].as_array().map(Vec::len), Some(3));
    assert_eq!(
        found["actions"]["reveal"],
        json!({ "allowed": false, "reason": "kube.secret.error.own" })
    );
    assert!(!repeats(&found.to_string()), "{found}");
    harness.finish().await;
}

#[tokio::test]
async fn a_list_without_the_right_to_reveal_has_no_way_to_a_value() {
    let fake = Fake::start(vault);
    let harness = seeded().await;
    open(&harness, &fake).await;
    let object = json!({ "id": address("secret/shop/db") });
    let scope = json!({ "scope": { "cluster": PRODUCTION } });
    let mut reader = harness.principal(Who::Admin).clone();
    for (reach, reason) in [
        (
            Scope::Functions(vec![LIST.to_owned(), GET.to_owned()]),
            "right",
        ),
        (Scope::ReadOnly, "read_only"),
    ] {
        reader.scope = reach;
        let listed = harness
            .call_as_principal(&reader, LIST, scope.clone())
            .await;
        assert_eq!(rows(data(&listed)).len(), 1, "{reason}");
        let found = harness
            .call_as_principal(&reader, GET, object.clone())
            .await;
        assert_eq!(
            data(&found)["actions"]["reveal"],
            json!({ "allowed": false, "reason": format!("kube.object.action.{reason}") })
        );
        let asked = fake.seen().len();
        let reply = harness
            .call_as_principal(&reader, REVEAL, shown("password"))
            .await;
        let error = reply.error().expect("a refusal");
        assert_eq!(error.code, ErrorCode::Forbidden, "{reason}");
        assert_eq!(fake.seen().len(), asked, "{reason}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_value_is_not_answered_when_it_cannot_be_recorded_or_was_closed_meanwhile() {
    let slow = Fake::start(|seen| {
        thread::sleep(PAUSE);
        vault(seen)
    });
    let harness = seeded().await;
    open(&harness, &slow).await;

    let reply = harness.call(Who::Admin, REVEAL, shown("password")).await;
    assert_eq!(key(&reply), "kube.secret.error.unrecorded");

    let asked = slow.seen().len();
    let closing = async {
        while slow.seen().len() == asked {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        execute(&harness, "UPDATE kube_cluster SET secrets = false").await;
    };
    let (reply, ()): (Reply, ()) =
        tokio::join!(harness.call(Who::Admin, REVEAL, shown("password")), closing);
    assert_eq!(key(&reply), "kube.object.refusal.secrets_off.text");
    harness.finish().await;
}
