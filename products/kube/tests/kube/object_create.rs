use std::collections::BTreeSet;
use std::slice;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::system::{AuditEvent, AuditOutcome};
use keel::types::Scope;
use keel_testkit::{Harness, Reply, Who, tokio};
use tokio::time::{sleep, timeout};

use crate::custom::discovery;
use crate::fake::{Answer, Fake, REVIEWS, Seen, added, well};
use crate::live::flushed;
use crate::object_yaml::{address, announced, key, refusal, writes};
use crate::secrets::{Captured, VALUE, tables_holding};
use crate::support::{PRODUCTION, attach, booted, data, execute, journal, planted, seeded};

pub(crate) const START: &str = "kube.object.create.start";
pub(crate) const CHECK: &str = "kube.object.create.check";
pub(crate) const CREATE: &str = "kube.object.create";
const HERE: &str = "[\"shop\"]";
const MAPS: &str = "/api/v1/namespaces/shop/configmaps";
const RBAC: &str = "rbac.authorization.k8s.io/v1";
const PAUSE: Duration = Duration::from_secs(1);
const PATIENCE: Duration = Duration::from_secs(20);

pub(crate) fn cluster(
    kept: &[&str],
    instead: impl Fn(&Seen) -> Option<Answer> + Send + Sync + 'static,
) -> Fake {
    let kept: BTreeSet<String> = kept.iter().map(|path| (*path).to_owned()).collect();
    let kept = Mutex::new(kept);
    Fake::start(move |seen| {
        if let Some(answer) = instead(seen) {
            return answer;
        }
        match (seen.method.as_str(), seen.path.as_str()) {
            ("GET", "/apis") => discovery(),
            ("POST", path) if path != REVIEWS => {
                let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
                added(seen, &mut kept)
            }
            _ => well(seen),
        }
    })
}

pub(crate) fn is_dry(seen: &Seen) -> bool {
    seen.query.contains("dryRun=All")
}

pub(crate) fn is_of(seen: &Seen, name: &str) -> bool {
    seen.method == "POST" && seen.body["metadata"]["name"] == json!(name)
}

pub(crate) fn sent(fake: &Fake) -> Vec<String> {
    writes(fake)
        .iter()
        .filter(|seen| !is_dry(seen))
        .map(|seen| {
            let name = seen.body["metadata"]["name"].as_str().unwrap_or_default();
            format!("{}/{name}", seen.path)
        })
        .collect()
}

pub(crate) fn object(api: &str, kind: &str, metadata: &Value) -> String {
    let object = json!({ "apiVersion": api, "kind": kind, "metadata": metadata });
    format!("{object}\n")
}

pub(crate) fn map(name: &str) -> String {
    object("v1", "ConfigMap", &json!({ "name": name }))
}

fn running(kind: &str, name: &str, pod: &Value) -> String {
    let template = json!({ "template": { "spec": pod } });
    let (api, spec) = match kind {
        "CronJob" => (
            "batch/v1",
            json!({ "schedule": "0 3 * * *", "jobTemplate": { "spec": template } }),
        ),
        _ => ("apps/v1", template),
    };
    let metadata = json!({ "name": name });
    let object = json!({ "apiVersion": api, "kind": kind, "metadata": metadata, "spec": spec });
    format!("{object}\n")
}

pub(crate) async fn asked(harness: &Harness, function: &str, text: &str, agreed: bool) -> Reply {
    let mut params = json!({ "cluster": PRODUCTION, "namespace": "shop", "text": text });
    if function == CREATE {
        params["agreed"] = json!(agreed);
    }
    harness.call(Who::Admin, function, params).await
}

pub(crate) fn parts(reply: &Reply, part: &str) -> Vec<Value> {
    let objects = data(reply)["objects"].as_array().expect("the objects");
    objects.iter().map(|object| object[part].clone()).collect()
}

pub(crate) fn told(name: &str) -> Vec<AuditEvent> {
    journal()
        .into_iter()
        .filter(|event| event.function == CREATE && event.params["name"] == json!(name))
        .collect()
}

fn told_of_none(harness: &Harness) -> Vec<String> {
    let person = harness.principal(Who::Admin).id;
    journal()
        .iter()
        .filter(|event| event.function == CREATE && event.principal.id == person)
        .filter(|event| event.subject.as_deref() == Some(PRODUCTION))
        .map(|event| failure(event).to_owned())
        .collect()
}

fn failure(event: &AuditEvent) -> &str {
    match &event.outcome {
        AuditOutcome::Failed { error } => &error.key,
        AuditOutcome::Committed => "",
    }
}

#[tokio::test]
async fn one_object_that_does_not_pass_keeps_all_of_them_from_being_created() {
    let fake = cluster(&[], |seen| {
        let causes = json!([{ "field": "spec.ports[0].port", "message": "Required value" }]);
        let body = json!({ "message": "invalid", "details": { "causes": causes } });
        is_of(seen, "web").then_some(Answer::Json(422, body))
    });
    let harness = seeded().await;
    attach(&harness, &fake, "work", HERE).await;
    let web = object("v1", "Service", &json!({ "name": "web" }));
    let text = [map("one"), web, map("two")].join("---\n");
    for function in [CHECK, CREATE] {
        let reply = asked(&harness, function, &text, false).await;
        assert_eq!(data(&reply)["created"], json!(0), "{function}");
        assert_eq!(parts(&reply, "outcome"), ["ready", "refused", "ready"]);
        assert_eq!(parts(&reply, "line"), [1, 3, 5]);
        assert_eq!(
            parts(&reply, "reasons")[1],
            json!([{ "path": "spec.ports[0].port", "text": "Required value" }])
        );
    }
    assert_eq!(sent(&fake), Vec::<String>::new());
    assert!(announced(&harness).await.is_empty());
    let refused = "kube.workload.error.refused";
    assert_eq!(told_of_none(&harness), [refused], "a check is not told");
    harness.finish().await;
}

#[tokio::test]
async fn a_refusal_or_a_lost_answer_stops_the_rest_and_what_is_created_stays() {
    let harness = seeded().await;
    for (fate, reason, stopped, news) in [
        (
            "refused",
            "kube.workload.error.refused",
            "kube.object.create.error.stopped",
            1,
        ),
        (
            "lost",
            "kube.object.create.error.lost",
            "kube.object.create.error.stopped_lost",
            2,
        ),
    ] {
        let [first, second, third] =
            ["first", "second", "third"].map(|name| format!("{fate}-{name}"));
        let (own, is_lost) = (second.clone(), fate == "lost");
        let fake = cluster(&[], move |seen| {
            let quota = json!({ "message": "exceeded quota: small", "reason": "Forbidden" });
            (is_of(seen, &own) && !is_dry(seen)).then(|| match is_lost {
                true => Answer::Torn,
                false => Answer::Json(403, quota),
            })
        });
        attach(&harness, &fake, "work", HERE).await;
        let before = announced(&harness).await.len();
        let text = [map(&first), map(&second), map(&third)].join("---\n");
        let reply = asked(&harness, CREATE, &text, false).await;
        assert_eq!(data(&reply)["created"], json!(1));
        assert_eq!(parts(&reply, "outcome"), ["created", fate, "unsent"]);
        assert_eq!(
            parts(&reply, "error"),
            [json!(null), json!(reason), json!(stopped)]
        );
        let paths = [&first, &second].map(|name| format!("{MAPS}/{name}"));
        assert_eq!(sent(&fake), paths);

        let ids = [&first, &second].map(|name| address("config_map", name));
        assert_eq!(
            announced(&harness).await[before..],
            [json!({ "cluster": PRODUCTION, "kind": "config_map", "objects": ids[..news] })]
        );
        let created = told(&first).pop().expect("a record of the first");
        assert!(created.outcome.is_committed());
        assert_eq!(created.subject.as_deref(), Some(ids[0].as_str()));
        assert_eq!(created.params["uid"], json!(format!("u-{first}")));
        assert_eq!(
            told(&second).iter().map(failure).collect::<Vec<_>>(),
            [reason]
        );
        assert!(told(&third).is_empty());
    }
    harness.finish().await;
}

#[tokio::test]
async fn what_the_level_and_the_namespaces_do_not_give_is_closed_and_the_cluster_is_not_asked() {
    let fake = cluster(&[], |_| None);
    let harness = seeded().await;
    let one = json!({ "name": "one" });
    let own = json!({ "name": "one", "namespace": "keel-access" });
    let blog = json!({ "name": "one", "namespace": "blog" });
    let mut expected = Vec::new();
    for (access, namespaces, text, reason) in [
        ("view", "null", map("one"), "create_view_only"),
        ("work", "null", object(RBAC, "Role", &one), "create_full"),
        (
            "work",
            "null",
            object("example.com/v1", "Backup", &one),
            "create_full",
        ),
        ("work", HERE, object("v1", "ConfigMap", &blog), "outside"),
        ("full", HERE, object(RBAC, "ClusterRole", &one), "outside"),
        (
            "full",
            "null",
            object("v1", "ConfigMap", &own),
            "create_own",
        ),
        (
            "full",
            "null",
            object("v1", "Namespace", &json!({ "name": "keel-access" })),
            "create_own",
        ),
        ("full", "null", object("v1", "Secret", &one), "secrets_off"),
        (
            "full",
            "null",
            object("example.com/v1", "Secret", &one),
            "create_unknown",
        ),
        (
            "full",
            "null",
            object("v1", "Binding", &one),
            "create_unknown",
        ),
    ] {
        attach(&harness, &fake, access, namespaces).await;
        for function in [CHECK, CREATE] {
            let reply = asked(&harness, function, &text, true).await;
            assert_eq!(parts(&reply, "outcome"), ["closed"], "{function} {text}");
            let key = format!("kube.object.refusal.{reason}.text");
            assert_eq!(parts(&reply, "error"), [json!(key)], "{function} {text}");
        }
        expected.push(format!("kube.object.refusal.{reason}.text"));
    }
    assert_eq!(told_of_none(&harness), expected);
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    harness.finish().await;
}

#[tokio::test]
async fn an_object_that_is_there_already_is_left_as_it_is_and_can_be_opened() {
    let checkout = "/apis/apps/v1/namespaces/shop/deployments/checkout";
    let fake = cluster(&[&format!("{MAPS}/settings"), checkout], |_| None);
    let harness = seeded().await;
    attach(&harness, &fake, "work", HERE).await;
    let deployment = object("apps/v1", "Deployment", &json!({ "name": "checkout" }));
    let text = [map("settings"), deployment].join("---\n");
    let reply = asked(&harness, CREATE, &text, false).await;
    assert_eq!(parts(&reply, "outcome"), ["exists", "exists"]);
    let settings = json!({ "id": address("config_map", "settings"), "cluster": PRODUCTION });
    assert_eq!(
        parts(&reply, "open"),
        [
            json!({ "screen": "kube.object.get", "params": settings }),
            json!({ "screen": "kube.workload.get", "params": { "id": "00000000000000000000000011" } }),
        ]
    );
    assert_eq!(sent(&fake), Vec::<String>::new());
    harness.finish().await;
}

#[tokio::test]
async fn a_dangerous_text_and_one_of_flux_are_created_only_with_consent() {
    let fake = cluster(&[], |_| None);
    let harness = seeded().await;
    attach(&harness, &fake, "work", HERE).await;
    let labels = json!({ "kustomize.toolkit.fluxcd.io/name": "apps" });
    let plain = json!({ "containers": [{ "name": "app" }] });
    let mut risky = plain.clone();
    risky["initContainers"] =
        json!([{ "name": "init", "securityContext": { "privileged": true } }]);
    let mut open = plain;
    open["hostNetwork"] = json!(true);
    let risk = |code: &str, container: Value| json!([{ "code": code, "container": container }]);
    for (name, text, risks, manager) in [
        (
            "agree-cron",
            running("CronJob", "agree-cron", &risky),
            risk("privileged", json!("init")),
            Value::Null,
        ),
        (
            "agree-daemon",
            running("DaemonSet", "agree-daemon", &open),
            risk("host_network", Value::Null),
            Value::Null,
        ),
        (
            "agree-flux",
            object(
                "v1",
                "ConfigMap",
                &json!({ "name": "agree-flux", "labels": labels }),
            ),
            json!([]),
            json!("Flux (apps)"),
        ),
    ] {
        let before = sent(&fake).len();
        let reply = asked(&harness, CHECK, &text, false).await;
        assert_eq!(parts(&reply, "risks"), slice::from_ref(&risks), "{name}");
        assert_eq!(
            parts(&reply, "manager"),
            slice::from_ref(&manager),
            "{name}"
        );

        let error = refusal(&asked(&harness, CREATE, &text, false).await);
        let field = error.fields.first().expect("a field");
        assert_eq!(field.path, "agreed");
        assert_eq!(
            field.key.as_deref(),
            Some("kube.object.create.error.unagreed")
        );
        assert_eq!(sent(&fake).len(), before, "{name}");
        assert!(told(name).is_empty(), "{name}");

        let reply = asked(&harness, CREATE, &text, true).await;
        assert_eq!(parts(&reply, "outcome"), ["created"], "{name}");
        let record = told(name).pop().expect("a record");
        assert_eq!(record.params["agreed"], json!(true), "{name}");
        let codes: Vec<&Value> = risks
            .as_array()
            .into_iter()
            .flatten()
            .map(|risk| &risk["code"])
            .collect();
        assert_eq!(record.params["risks"], json!(codes), "{name}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_namespace_goes_first_and_what_lies_in_it_is_checked_when_it_is_created() {
    let fake = cluster(&[], |_| None);
    let harness = seeded().await;
    attach(&harness, &fake, "full", "null").await;
    let placed = json!({ "name": "settings", "namespace": "fresh" });
    let backup = json!({ "name": "nightly" });
    let text = [
        object("v1", "ConfigMap", &placed),
        object("example.com/v1", "Backup", &backup),
        object("v1", "Namespace", &json!({ "name": "fresh", "uid": "old" })),
    ]
    .join("---\n");
    let reply = asked(&harness, CHECK, &text, false).await;
    assert_eq!(parts(&reply, "kind"), ["Namespace", "ConfigMap", "Backup"]);
    assert_eq!(parts(&reply, "outcome"), ["ready", "later", "ready"]);
    assert_eq!(parts(&reply, "leftOut")[0], json!(["metadata.uid"]));
    assert_eq!(writes(&fake).len(), 2);

    let reply = asked(&harness, CREATE, &text, false).await;
    assert_eq!(parts(&reply, "outcome"), ["created"; 3]);
    assert_eq!(
        sent(&fake),
        [
            "/api/v1/namespaces/fresh",
            "/api/v1/namespaces/fresh/configmaps/settings",
            "/apis/example.com/v1/namespaces/shop/backups/nightly",
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn what_the_cluster_cannot_take_is_told_at_the_object() {
    let fake = cluster(&[], |seen| {
        let hook = "admission webhook \"rules.example.com\" does not support dry run";
        let (status, message) = if is_dry(seen) && is_of(seen, "hooked") {
            (400, hook)
        } else if is_of(seen, "busy") {
            (429, "too many requests")
        } else if seen.path.starts_with("/apis/apps/v7/") {
            (404, "the server could not find the requested resource")
        } else if seen.path.starts_with("/api/v1/namespaces/gone/") {
            (404, "namespaces \"gone\" not found")
        } else {
            return None;
        };
        Some(Answer::Json(status, json!({ "message": message })))
    });
    let harness = seeded().await;
    attach(&harness, &fake, "full", "null").await;
    let one = json!({ "name": "one" });
    let definition = json!({
        "apiVersion": "apiextensions.k8s.io/v1", "kind": "CustomResourceDefinition",
        "metadata": { "name": "robots.example.com" },
        "spec": { "group": "example.com", "names": { "kind": "Robot" } },
    });
    let text = [
        map("hooked"),
        map("hooked"),
        object("v1", "List", &json!({})),
        object("apps/v7", "Deployment", &one),
        object(
            "v1",
            "ConfigMap",
            &json!({ "name": "one", "namespace": "gone" }),
        ),
        object("v1", "ConfigMap", &json!({ "generateName": "one-" })),
        object(
            "v1",
            "PersistentVolume",
            &json!({ "name": "one", "namespace": "shop" }),
        ),
        object("example.com/v1", "Robot", &one),
        object("example.com/v1", "Unheard", &one),
        object("late.example.com/v1", "Late", &one),
        map("busy"),
        format!("{definition}\n"),
    ]
    .join("---\n");
    let reply = asked(&harness, CHECK, &text, false).await;
    let told: Vec<(Value, Value)> = parts(&reply, "outcome")
        .into_iter()
        .zip(parts(&reply, "error"))
        .collect();
    let expected = [
        ("later", None),
        ("refused", Some("twice")),
        ("refused", Some("list")),
        ("refused", Some("version")),
        ("refused", Some("no_namespace")),
        ("refused", Some("name")),
        ("refused", Some("whole")),
        ("refused", Some("definition")),
        ("refused", Some("absent")),
        ("unchecked", Some("unchecked")),
        ("unchecked", Some("unchecked")),
        ("ready", None),
    ]
    .map(|(outcome, error)| {
        let error = error.map(|error| format!("kube.object.create.error.{error}"));
        (json!(outcome), json!(error))
    });
    assert_eq!(told, expected);

    let params = json!({ "cluster": PRODUCTION, "text": map("one") });
    let reply = harness.call(Who::Admin, CHECK, params).await;
    assert_eq!(parts(&reply, "error"), ["kube.object.create.error.home"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_text_that_is_not_read_and_a_silent_cluster_are_refusals_of_the_whole_call() {
    let fake = cluster(&[], |_| Some(Answer::Torn));
    let harness = seeded().await;
    attach(&harness, &fake, "work", HERE).await;
    let broken = format!("{}---\na: 1\nb: !secret c\n", map("one"));
    for (text, expected, line) in [
        (broken, "kube.workload.error.yaml_syntax", json!(4)),
        (
            "# nothing\n".to_owned(),
            "kube.object.create.error.empty",
            Value::Null,
        ),
        (
            vec![map("one"); 51].join("---\n"),
            "kube.object.create.error.many",
            Value::Null,
        ),
    ] {
        for function in [CHECK, CREATE] {
            let error = refusal(&asked(&harness, function, &text, false).await);
            let field = error.fields.first().expect("a field");
            assert_eq!(
                (field.path.as_str(), field.key.as_deref()),
                ("text", Some(expected))
            );
            assert_eq!(field.params.get("line").unwrap_or(&Value::Null), &line);
        }
    }
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    let params = json!({ "cluster": PRODUCTION, "namespace": "shop", "text": map("one") });
    for function in [CHECK, CREATE] {
        let reply = harness
            .call_as_principal(&reader, function, params.clone())
            .await;
        assert_eq!(key(&reply), "keel.error.token_read_only", "{function}");
        let reply = harness.call(Who::Reseller, function, json!({})).await;
        assert_eq!(key(&reply), "keel.error.level", "{function}");
        let known = harness.registry().function(function).expect("a function");
        let permission = known.def().access().permission.as_deref();
        assert_eq!(permission, Some("kube.object.create"), "{function}");
    }
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    for function in [CHECK, CREATE] {
        let reply = harness.call(Who::Admin, function, params.clone()).await;
        assert_eq!(key(&reply), "kube.object.create.error.silent", "{function}");
    }
    assert_eq!(sent(&fake), Vec::<String>::new());
    harness.finish().await;
}

async fn until(is_met: impl Fn() -> bool) {
    let met = async {
        while !is_met() {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(PATIENCE, met).await.expect("it happens in time");
}

#[tokio::test]
async fn a_right_taken_away_between_the_check_and_the_write_is_missed_by_nobody() {
    let fake = cluster(&[], |seen| {
        if is_dry(seen) {
            thread::sleep(PAUSE);
        }
        None
    });
    let harness = seeded().await;
    attach(&harness, &fake, "work", HERE).await;
    let text = map("late-right");
    let take_away = async {
        until(|| !writes(&fake).is_empty()).await;
        let view = format!("UPDATE kube_cluster SET access = 'view' WHERE id = '{PRODUCTION}'");
        execute(&harness, &view).await;
    };
    let (reply, ()) = tokio::join!(asked(&harness, CREATE, &text, false), take_away);
    assert_eq!(parts(&reply, "outcome"), ["unsent"]);
    let changed = "kube.object.create.error.changed";
    assert_eq!(parts(&reply, "error"), [changed]);
    assert_eq!(sent(&fake), Vec::<String>::new());
    assert_eq!(
        told("late-right").iter().map(failure).collect::<Vec<_>>(),
        [changed]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_request_given_up_in_the_middle_is_finished_and_audited() {
    let fake = cluster(&[], |seen| {
        if is_of(seen, "given-up") && !is_dry(seen) {
            thread::sleep(PAUSE);
        }
        None
    });
    let harness = seeded().await;
    attach(&harness, &fake, "work", HERE).await;
    let text = map("given-up");
    tokio::select! {
        reply = asked(&harness, CREATE, &text, false) => panic!("answered too soon: {:?}", reply.data()),
        () = until(|| !sent(&fake).is_empty()) => {}
    }
    until(|| !told("given-up").is_empty()).await;
    let record = told("given-up").pop().expect("a record");
    assert!(record.outcome.is_committed());
    assert_eq!(record.params["uid"], json!("u-given-up"));
    harness.finish().await;
}

#[tokio::test]
async fn a_new_workload_opens_its_own_page() {
    let fake = cluster(&[], |_| None);
    let harness = seeded().await;
    attach(&harness, &fake, "work", "null").await;
    let text = object("apps/v1", "Deployment", &json!({ "name": "collector" }));
    let reply = asked(&harness, CREATE, &text, false).await;
    let row = "SELECT id FROM kube_workload WHERE namespace = 'shop' AND name = 'collector'";
    let ids = harness.database().rows(row).await;
    let open = json!({ "screen": "kube.workload.get", "params": { "id": ids[0] } });
    assert_eq!(parts(&reply, "open"), [open]);
    harness.finish().await;
}

#[tokio::test]
async fn a_value_of_the_text_is_in_no_answer_audit_table_or_log() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(captured.clone())
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);
    tracing::warn!("the capture of this test is live");
    let fake = cluster(&[], |seen| {
        let said = format!("the value {VALUE} is odd");
        let mut kept = seen.body.clone();
        kept["metadata"]["uid"] = json!("u-odd");
        if is_of(seen, "odd") {
            return Some(Answer::Warned(201, kept, vec![said]));
        }
        let status = [("bad", 422), ("busy", 503)]
            .into_iter()
            .find_map(|(name, status)| is_of(seen, name).then_some(status))?;
        Some(Answer::Json(status, json!({ "message": said })))
    });
    let harness = planted(booted(Some(&keel_system::audit::MODULE)).await).await;
    attach(&harness, &fake, "work", HERE).await;
    let holding = |name: &str| {
        let object = json!({
            "apiVersion": "v1", "kind": "ConfigMap", "metadata": { "name": name },
            "data": { "password": VALUE },
        });
        format!("{object}\n")
    };
    let hidden = json!(["the value \u{2026} is odd"]);
    for function in [CHECK, CREATE] {
        let reply = asked(&harness, function, &holding("odd"), false).await;
        assert_eq!(
            parts(&reply, "warnings"),
            slice::from_ref(&hidden),
            "{function}"
        );
        let reply = asked(&harness, function, &holding("bad"), false).await;
        assert_eq!(parts(&reply, "outcome"), ["refused"], "{function}");
        assert!(!data(&reply).to_string().contains(VALUE), "{function}");
        let reply = asked(&harness, function, &holding("busy"), false).await;
        assert_eq!(parts(&reply, "outcome"), ["unchecked"], "{function}");
        let reason = "The cluster did not check this object: the value \u{2026} is odd";
        assert_eq!(parts(&reply, "reason"), [reason], "{function}");
        let broken = format!("{}broken: [{VALUE}\n", holding("odd"));
        let error = refusal(&asked(&harness, function, &broken, false).await);
        assert!(!format!("{error:?}").contains(VALUE), "{function}");
    }
    flushed(&harness).await;
    let trail = format!(
        "SELECT concat_ws(' ', status, params_redacted->>'name')
         FROM audit_call WHERE function = '{CREATE}'"
    );
    let mut audited = harness.database().rows(&trail).await;
    audited.sort();
    assert_eq!(audited, ["committed odd", "failed", "failed", "failed"]);
    let log = captured.text();
    assert!(log.contains("the capture of this test is live"));
    assert!(!log.contains(VALUE));
    assert_eq!(tables_holding(&harness, VALUE).await, Vec::<String>::new());
    harness.finish().await;
}

#[tokio::test]
async fn the_form_begins_with_a_sample_or_with_the_reason_it_is_closed() {
    let fake = cluster(&[], |_| None);
    let harness = seeded().await;
    attach(&harness, &fake, "work", HERE).await;
    let begun = async |params: Value| {
        let mut params = params;
        params["cluster"] = json!(PRODUCTION);
        data(&harness.call(Who::Admin, START, params).await).clone()
    };
    let page = begun(json!({ "kind": "deployment", "namespaces": "shop" })).await;
    let text = page["text"].as_str().expect("a sample");
    assert!(text.contains("kind: Deployment"), "{text}");
    assert_eq!(
        [
            &page["namespace"],
            &page["refusal"],
            &page["limits"],
            &page["cluster"]["name"]
        ],
        [
            &json!("shop"),
            &Value::Null,
            &json!({ "objects": 50, "kib": 512 }),
            &json!("production")
        ]
    );
    let page = begun(json!({ "namespaces": "blog,shop" })).await;
    assert_eq!(
        (&page["text"], &page["namespace"]),
        (&json!(""), &Value::Null)
    );
    let page = begun(json!({ "kind": "role" })).await;
    assert_eq!(
        (&page["text"], &page["refusal"]["reason"]),
        (&json!(""), &json!("create_full"))
    );
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());

    attach(&harness, &fake, "full", "null").await;
    let page = begun(json!({ "kind": "backups.example.com" })).await;
    let text = page["text"].as_str().expect("a sample");
    assert!(
        text.starts_with("apiVersion: example.com/v1\nkind: Backup\n"),
        "{text}"
    );
    let page = begun(json!({ "kind": "robots.example.com" })).await;
    assert_eq!(page["refusal"]["reason"], json!("absent"));
    let params = json!({ "cluster": PRODUCTION, "kind": "nonsense" });
    let reply = harness.call(Who::Admin, START, params).await;
    assert_eq!(key(&reply), "kube.custom.error.kind");
    harness.finish().await;
}
