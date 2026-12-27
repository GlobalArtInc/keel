use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel::sdk::system::{AuditEvent, AuditOutcome, AuditSink};
use keel::types::Scope as Reach;
use keel_system::audit::api::Flush;
use keel_testkit::{ErrorCode, Harness, Who, tokio};

use crate::connect::{
    CLEANUP, CLEANUP_ACCOUNT, GET, PAUSE, at, connected, refused, rows_of, sealed, stored, told,
    with, without,
};
use crate::fake::{Authority, Fake, TOKEN, packed, well};
use crate::reads::only;
use crate::support::{
    PRODUCTION, booted, data, execute, journal, kinds, planted, sealed_token, seeded,
};

const EDIT: &str = "kube.cluster.edit";
const CHECK: &str = "kube.cluster.edit.check";
const HERE: &str = "127.0.0.1";
const API: [&str; 2] = [HERE, "kubernetes.default.svc"];
const PEM: &str = "BEGIN CERTIFICATE";
const AUTHORITY: &str = "SELECT authority FROM kube_cluster";
const TOLD: &str = "SELECT data_json::text FROM keel_outbox WHERE type = 'kube.cluster.edited'";

async fn point(harness: &Harness, fake: &Fake) {
    execute(
        harness,
        &format!(
            "UPDATE kube_cluster SET server = '{}', authority = '{}', credential_sealed = '{}'
             WHERE id = '{PRODUCTION}'",
            fake.address,
            fake.authority.pem().trim(),
            sealed_token(harness, TOKEN)
        ),
    )
    .await;
}

async fn attached(fake: &Fake) -> Harness {
    let harness = connected(fake).await;
    point(&harness, fake).await;
    harness
}

fn kept(server: &str) -> Value {
    json!({
        "id": PRODUCTION,
        "name": "production",
        "server": server,
        "access": "view",
        "scope": "all",
        "secrets": false,
    })
}

pub(crate) async fn audited(server: &str) -> AuditEvent {
    for _ in 0..100 {
        let found = journal().into_iter().find(|event| {
            event.function == EDIT
                && event.params["changed"].is_array()
                && event.params["server"] == server
        });
        match found {
            Some(event) => return event,
            None => tokio::time::sleep(PAUSE).await,
        }
    }
    panic!("the audit of {EDIT} does not name {server}");
}

#[tokio::test]
async fn the_stored_key_follows_the_address_only_under_the_stored_authority() {
    let first = Fake::start(well);
    let second = Fake::under(&first.authority, &API, well);
    let foreign = Fake::start(well);
    let misnamed = Fake::under(&first.authority, &["10.0.0.9", API[1]], well);
    let public = Fake::under(&first.authority, &[HERE], well);
    let harness = attached(&first).await;
    execute(&harness, "UPDATE kube_cluster SET kinds = '[\"pod\"]'").await;
    let (key, before) = (sealed(&harness).await, stored(&harness).await);

    for (fake, reason) in [
        (&foreign, "certificate.unknown_issuer"),
        (&misnamed, "certificate.wrong_name"),
        (&public, "certificate.not_kubernetes"),
    ] {
        assert_eq!(
            refused(&harness, EDIT, kept(&fake.address)).await,
            at("server", reason)
        );
        assert!(fake.seen().is_empty(), "{reason}");
    }
    for (server, reason) in [
        ("https://169.254.169.254", "server_forbidden"),
        ("http://10.0.0.7:6443", "server"),
        ("", "missing"),
    ] {
        assert_eq!(
            refused(&harness, EDIT, kept(server)).await,
            at("server", reason)
        );
    }
    assert_eq!(stored(&harness).await, before);
    assert_eq!(kinds(&harness).await, [r#"["pod"]"#]);

    let moved = harness.call(Who::Admin, EDIT, kept(&second.address)).await;
    let moved = data(&moved);
    assert_eq!(moved["server"], json!(second.address));
    assert_eq!(moved["version"], json!("1.33.6"));
    assert_eq!(told(moved), None);
    assert_eq!(sealed(&harness).await, key);
    assert_eq!(kinds(&harness).await, ["-"]);
    let seen = second.seen();
    assert!(!seen.is_empty() && seen.iter().all(|seen| seen.bearer));
    assert!(first.seen().is_empty());

    let event = audited(&second.address).await;
    let from = json!({ "name": "production", "server": first.address });
    assert_eq!(event.params["changed"], json!(["server"]));
    assert_eq!(event.params["from"], from);
    let published = harness.database().rows(TOLD).await;
    assert_eq!(published.len(), 1);
    assert!(published[0].contains(&second.address), "{published:?}");
    harness.finish().await;
}

#[tokio::test]
async fn another_authority_is_taken_only_together_with_a_new_key() {
    let fake = Fake::under(&Arc::new(Authority::new()), &API, well);
    let elsewhere = Fake::under(&fake.authority, &API, well);
    let harness = attached(&fake).await;
    let former = Authority::new().pem();
    execute(
        &harness,
        &format!("UPDATE kube_cluster SET authority = '{}'", former.trim()),
    )
    .await;
    let own = fake.authority.pem();
    let params = with(
        kept(&fake.address),
        json!({ "authority": "new", "certificate": own }),
    );

    for (changes, expected) in [
        (json!({}), at("key", "new_key")),
        (json!({ "server": elsewhere.address }), at("key", "new_key")),
        (
            json!({ "certificate": "nonsense" }),
            at("certificate", "certificate.authority"),
        ),
        (json!({ "certificate": "" }), at("certificate", "missing")),
        (
            json!({ "authority": "keep" }),
            at("certificate", "unchosen"),
        ),
        (
            json!({ "answer": fake.authority.pasted() }),
            at("answer", "unchosen"),
        ),
        (json!({ "seen": "any" }), at("seen", "field")),
    ] {
        let params = with(params.clone(), changes);
        assert_eq!(refused(&harness, EDIT, params).await, expected);
    }
    assert!(fake.seen().is_empty() && elsewhere.seen().is_empty());

    let rekeyed = with(
        params.clone(),
        json!({ "key": "new", "way": "account", "answer": fake.authority.pasted() }),
    );
    let renewed = harness.call(Who::Admin, EDIT, rekeyed).await;
    assert_eq!(told(data(&renewed)), None);
    assert_eq!(harness.database().rows(AUTHORITY).await, [own.trim()]);
    let event = audited(&fake.address).await;
    assert_eq!(event.params["changed"], json!(["authority", "key"]));

    let same = with(
        params,
        json!({ "certificate": format!("office\n{own}"), "server": elsewhere.address }),
    );
    let moved = harness.call(Who::Admin, EDIT, same).await;
    assert_eq!(told(data(&moved)), None);
    assert_eq!(harness.database().rows(AUTHORITY).await, [own.trim()]);
    let event = audited(&elsewhere.address).await;
    assert_eq!(event.params["changed"], json!(["server"]));

    let bundle = format!("{own}{}", former.trim());
    execute(
        &harness,
        &format!("UPDATE kube_cluster SET authority = '{bundle}'"),
    )
    .await;
    let asked = fake.seen().len();
    assert_eq!(
        refused(&harness, EDIT, kept(&fake.address)).await,
        at("server", "bundle")
    );
    assert_eq!(fake.seen().len(), asked);
    let published = harness.database().rows(TOLD).await;
    for text in [
        format!("{published:?}"),
        format!("{:?}", journal()),
        data(&renewed).to_string(),
    ] {
        assert!(!text.contains(PEM), "{text}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_check_is_in_the_audit_before_the_stored_key_goes_to_another_address() {
    let first = Fake::start(well);
    let second = Fake::under(&first.authority, &API, well);
    let foreign = Fake::start(well);
    let public = Fake::under(&first.authority, &[HERE], well);
    let asked = |fake: &Fake| without(kept(&fake.address), "name");

    for harness in [planted(booted(None).await).await, seeded().await] {
        point(&harness, &first).await;
        let reply = harness.call(Who::Admin, CHECK, asked(&second)).await;
        let error = reply.error().expect("a refusal");
        assert_eq!(error.key, "kube.cluster.error.unrecorded");
        harness.finish().await;
    }
    assert!(second.seen().is_empty());

    let harness = planted(booted(Some(&keel_system::audit::MODULE)).await).await;
    point(&harness, &first).await;
    let before = stored(&harness).await;
    let admin = harness.principal(Who::Admin).id;
    for (fake, reason) in [
        (&foreign, Some("certificate.unknown_issuer")),
        (&public, Some("certificate.not_kubernetes")),
        (&second, None),
        (&first, None),
    ] {
        let checked = harness.call(Who::Admin, CHECK, asked(fake)).await;
        let verdict = if reason.is_some() { "no" } else { "yes" };
        let reason = reason.map(|reason| format!("kube.cluster.error.{reason}"));
        assert_eq!(
            rows_of(data(&checked))[0],
            json!(["answers", null, verdict, reason])
        );
        assert_eq!(fake.seen().is_empty(), reason.is_some());
        let trail = format!(
            "SELECT concat_ws(' ', principal_id, subject, params_redacted->'from'->>'server')
             FROM audit_call WHERE function = '{CHECK}' AND params_redacted->>'server' = '{}'",
            fake.address
        );
        let expected = if fake.address == first.address {
            Vec::new()
        } else {
            vec![format!("{admin} {PRODUCTION} {}", first.address)]
        };
        assert_eq!(harness.database().rows(&trail).await, expected);
    }
    assert_eq!(stored(&harness).await, before);
    harness.finish().await;
}

fn audit_of(harness: &Harness) -> (Arc<dyn AuditSink>, Arc<Flush>) {
    let services = harness.registry().services();
    (
        services
            .get::<dyn AuditSink>()
            .expect("the audit module provides the sink"),
        services
            .get::<Flush>()
            .expect("the audit module provides the flush"),
    )
}

fn neighbour(harness: &Harness, params: Value) -> AuditEvent {
    AuditEvent {
        request_id: "neighbour".to_owned(),
        function: "kube.cluster.create".to_owned(),
        module: "kube".to_owned(),
        mode: Mode::Write,
        principal: harness.principal(Who::Admin).clone(),
        client: None,
        params,
        subject: None,
        result: None,
        nodes: Vec::new(),
        outcome: AuditOutcome::Committed,
        at: harness.clock().now(),
        elapsed: Duration::ZERO,
    }
}

async fn neighbours(harness: &Harness, sink: &dyn AuditSink) {
    loop {
        sink.record(neighbour(harness, json!({})));
        tokio::time::sleep(PAUSE / 5).await;
    }
}

#[tokio::test]
async fn a_check_is_refused_when_the_audit_loses_its_row_or_a_neighbour_of_it() {
    let first = Fake::start(well);
    let second = Fake::under(&first.authority, &API, well);
    let harness = planted(booted(Some(&keel_system::audit::MODULE)).await).await;
    point(&harness, &first).await;
    let (sink, trail) = audit_of(&harness);
    let asked = || without(kept(&second.address), "name");
    let written = format!("SELECT count(*)::text FROM audit_call WHERE function = '{CHECK}'");

    for (rule, own) in [
        (format!("function <> '{CHECK}'"), "0"),
        ("request_id <> 'neighbour'".to_owned(), "1"),
    ] {
        let refuse =
            format!("ALTER TABLE audit_call ADD CONSTRAINT refused CHECK ({rule}) NOT VALID");
        execute(&harness, &refuse).await;
        let before = trail.dropped();
        let reply = tokio::select! {
            reply = harness.call(Who::Admin, CHECK, asked()) => reply,
            () = neighbours(&harness, sink.as_ref()) => unreachable!("the neighbours do not end"),
        };
        let error = reply.error().expect("a refusal");
        assert_eq!(error.key, "kube.cluster.error.unrecorded", "{rule}");
        assert!(trail.dropped() > before, "{rule}");
        assert_eq!(harness.database().rows(&written).await, [own], "{rule}");
        trail.flush().await.expect("the trail is written");
        execute(&harness, "ALTER TABLE audit_call DROP CONSTRAINT refused").await;
    }
    assert!(second.seen().is_empty());

    let before = trail.dropped();
    let checked = harness.call(Who::Admin, CHECK, asked()).await;
    assert_eq!(rows_of(data(&checked))[0][2], json!("yes"));
    assert_eq!(trail.dropped(), before);
    assert_eq!(harness.database().rows(&written).await, ["2"]);
    assert!(!second.seen().is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_check_is_refused_when_the_audit_takes_its_row_without_the_details() {
    let first = Fake::start(well);
    let second = Fake::under(&first.authority, &API, well);
    let harness = planted(booted(Some(&keel_system::audit::MODULE)).await).await;
    point(&harness, &first).await;
    let (sink, trail) = audit_of(&harness);
    let held = harness.db().begin().await.expect("a transaction");
    held.execute_unprepared("LOCK TABLE audit_call IN SHARE MODE")
        .await
        .expect("the worker is held");
    for numbers in [3000, 300, 30, 1] {
        let before = trail.stripped();
        while trail.stripped() == before {
            sink.record(neighbour(&harness, json!({ "ids": vec![0; numbers] })));
            assert_eq!(trail.dropped(), 0);
        }
    }

    let before = trail.stripped();
    let release = async {
        for _ in 0..200 {
            if trail.stripped() > before {
                break;
            }
            tokio::time::sleep(PAUSE / 5).await;
        }
        held.rollback().await.expect("the worker is free");
    };
    let asked = without(kept(&second.address), "name");
    let (reply, ()) = tokio::join!(harness.call(Who::Admin, CHECK, asked), release);
    let error = reply.error().expect("a refusal");
    assert_eq!(error.key, "kube.cluster.error.unrecorded");
    assert_eq!((trail.stripped(), trail.dropped()), (before + 1, 0));
    let written = format!(
        "SELECT count(*)::text FROM audit_call
         WHERE function = '{CHECK}' AND params_redacted->'truncated' IS NOT NULL"
    );
    assert_eq!(harness.database().rows(&written).await, ["1"]);
    assert!(second.seen().is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_new_key_moves_the_address_and_the_authority_at_once() {
    let (first, second) = (Fake::start(well), Fake::start(well));
    let harness = attached(&first).await;
    let key = sealed(&harness).await;
    let params = with(
        kept(&second.address),
        json!({ "key": "new", "way": "account", "answer": second.authority.pasted() }),
    );
    let file = second.kubeconfig(&[("office", json!({ "token": TOKEN }))]);
    let by_file = with(
        kept(&second.address),
        json!({ "key": "new", "way": "kubeconfig", "kubeconfig": file }),
    );
    for params in [params.clone(), by_file] {
        assert_eq!(
            refused(&harness, EDIT, params).await,
            at("certificate", "another_authority")
        );
    }
    let foreign = with(
        params.clone(),
        json!({ "authority": "new", "certificate": Authority::new().pem() }),
    );
    assert_eq!(
        refused(&harness, EDIT, foreign).await,
        at("certificate", "certificate.unknown_issuer")
    );
    assert_eq!(
        refused(&harness, EDIT, without(params.clone(), "answer")).await,
        at("answer", "missing")
    );
    assert!(second.seen().is_empty());

    let params = with(
        params,
        json!({ "authority": "new", "certificate": second.authority.pem() }),
    );
    let moved = harness.call(Who::Admin, EDIT, params).await;
    let moved = data(&moved);
    assert_eq!(moved["server"], json!(second.address));
    let (notice, command) = told(moved).expect("a command");
    assert!(notice.contains(&first.address), "{notice}");
    assert!(command.ends_with(CLEANUP_ACCOUNT), "{command}");
    assert_ne!(sealed(&harness).await, key);
    assert!(first.seen().is_empty());

    let event = audited(&second.address).await;
    assert_eq!(
        event.params["changed"],
        json!(["server", "authority", "key"])
    );
    let text = format!("{:?} {moved}", journal());
    for secret in [TOKEN, &packed(TOKEN), PEM] {
        assert!(!text.contains(secret), "{text}");
    }

    let key = sealed(&harness).await;
    let same = with(
        kept(&second.address),
        json!({ "key": "new", "way": "account", "answer": second.authority.pasted() }),
    );
    let rekeyed = harness.call(Who::Admin, EDIT, same).await;
    assert_eq!(told(data(&rekeyed)), None);
    assert_ne!(sealed(&harness).await, key);
    harness.finish().await;
}

#[tokio::test]
async fn the_name_and_the_rights_change_while_the_cluster_is_away() {
    let harness = seeded().await;
    let server = "https://198.51.100.50:6443";
    for (name, reason) in [("staging", "exists"), (" ", "name")] {
        let params = with(kept(server), json!({ "name": name }));
        assert_eq!(refused(&harness, EDIT, params).await, at("name", reason));
    }

    let named = with(kept(server), json!({ "name": "office" }));
    let renamed = harness.call(Who::Admin, EDIT, named.clone()).await;
    let renamed = data(&renamed);
    assert_eq!(renamed["name"], json!("office"));
    assert_eq!(renamed["version"], json!("1.34.2"));
    assert_eq!(told(renamed), None);
    assert_eq!(renamed["manifest"], Value::Null);

    execute(&harness, "UPDATE kube_cluster SET own_account = true").await;
    let rights = json!({ "access": "work", "scope": "named", "namespaces": ["shop"] });
    let granted = harness.call(Who::Admin, EDIT, with(named, rights)).await;
    let granted = data(&granted);
    let (_, command) = told(granted).expect("a command");
    assert!(command.starts_with(CLEANUP), "{command}");
    assert!(!command.contains(CLEANUP_ACCOUNT), "{command}");
    let manifest = granted["manifest"].as_str().expect("the manifest");
    assert!(manifest.contains("namespace: shop"), "{manifest}");
    assert_eq!(
        granted["applyCommand"],
        json!("kubectl apply -f keel-access.yaml")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_connection_changed_between_the_check_and_the_save_is_not_overwritten() {
    let first = Fake::start(well);
    let harness = attached(&first).await;
    for change in [
        "server = 'https://198.51.100.9:6443'",
        "authority = 'PEM'",
        "credential_sealed = 'another'",
    ] {
        point(&harness, &first).await;
        let gate = Arc::new(AtomicBool::new(false));
        let open = Arc::clone(&gate);
        let second = Fake::under(&first.authority, &API, move |seen| {
            while !open.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(10));
            }
            well(seen)
        });
        let edit = harness.call(Who::Admin, EDIT, kept(&second.address));
        let meanwhile = async {
            for _ in 0..200 {
                if !second.seen().is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            execute(&harness, &format!("UPDATE kube_cluster SET {change}")).await;
            gate.store(true, Ordering::SeqCst);
        };
        let (edited, ()) = tokio::join!(edit, meanwhile);

        let error = edited.error().expect("a refusal");
        assert_eq!(error.code, ErrorCode::Conflict, "{change}");
        assert_eq!(error.key, "kube.cluster.error.changed", "{change}");
        let rows = stored(&harness).await;
        assert!(!rows[0].contains(&second.address), "{change}: {rows:?}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_form_reads_neither_the_key_nor_the_certificate_and_a_check_saves_nothing() {
    let fake = Fake::start(well);
    let elsewhere = Fake::under(&fake.authority, &API, well);
    let harness = attached(&fake).await;
    let read = harness
        .call(Who::Admin, GET, json!({ "id": PRODUCTION }))
        .await;
    let read = data(&read);
    assert_eq!(read["name"], json!("production"));
    assert_eq!(read["server"], json!(fake.address));
    assert_eq!(read["ownAccount"], json!(true));
    assert!(read["authorityUntil"].is_string(), "{read}");
    let key = sealed(&harness).await.remove(0);
    for secret in [key.as_str(), TOKEN, PEM] {
        assert!(!read.to_string().contains(secret), "{read}");
    }

    let before = stored(&harness).await;
    let params = without(kept(&fake.address), "name");
    let checked = harness.call(Who::Admin, CHECK, params).await;
    let checked = data(&checked);
    assert_eq!(rows_of(checked)[0], json!(["answers", null, "yes", null]));
    assert_eq!(checked["server"], json!(fake.address));
    assert_eq!(stored(&harness).await, before);

    let asked = fake.seen().len();
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Reach::ReadOnly;
    let moved = kept(&elsewhere.address);
    for (function, params) in [
        (CHECK, without(moved.clone(), "name")),
        ("kube.cluster.recheck", json!({ "id": PRODUCTION })),
        (EDIT, moved),
    ] {
        let reply = harness.call_as_principal(&reader, function, params).await;
        let error = reply.error().expect("a refusal");
        assert_eq!(error.key, "keel.error.token_read_only", "{function}");
    }
    assert_eq!(fake.seen().len(), asked);
    assert!(elsewhere.seen().is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn what_is_read_changes_at_once_without_the_cluster_and_without_a_command() {
    let harness = seeded().await;
    let server = "https://198.51.100.61:6443";
    execute(
        &harness,
        &format!(
            "UPDATE kube_cluster SET server = '{server}', own_account = true, problems = 2,
                                     namespaces_total = 24, namespaces_read = 24,
                                     workloads_read = 'true' WHERE id = '{PRODUCTION}';
             UPDATE kube_workload SET status = 'failed' WHERE name = 'kube-proxy'"
        ),
    )
    .await;
    let state = "SELECT concat_ws('|', name, reads->>'mode', reads->'namespaces', problems,
                                  workloads_read) FROM kube_cluster WHERE server LIKE '%.61:6443'";
    let workloads = "SELECT name FROM kube_workload ORDER BY name";

    let outside = json!({
        "scope": "named", "namespaces": ["blog"], "reads": only(&["shop"]),
    });
    let outside = with(kept(server), outside);
    for (function, params) in [(EDIT, outside.clone()), (CHECK, without(outside, "name"))] {
        assert_eq!(
            refused(&harness, function, params).await,
            at("reads", "not_given"),
            "{function}"
        );
    }

    let narrowed = with(kept(server), json!({ "reads": only(&["shop"]) }));
    let narrowed = harness.call(Who::Admin, EDIT, narrowed).await;
    let narrowed = data(&narrowed);
    assert_eq!(told(narrowed), None);
    assert_eq!(narrowed["manifest"], Value::Null);
    assert_eq!(narrowed["reads"], only(&["shop"]));
    assert_eq!(narrowed["version"], json!("1.34.2"));
    let counted = |answer: &Value| json!([answer["namespacesRead"], answer["namespacesTotal"]]);
    assert_eq!(counted(narrowed), json!([null, 24]));
    let rows = async |sql: &str| harness.database().rows(sql).await;
    assert_eq!(rows(workloads).await, ["checkout", "collector"]);
    assert_eq!(rows(state).await, [r#"production|only|["shop"]|1"#]);

    let event = audited(server).await;
    assert_eq!(event.params["changed"], json!(["reads"]));
    assert_eq!(event.params["reads"], only(&["shop"]));
    let all = json!({ "mode": "all", "namespaces": [] });
    assert_eq!(event.params["from"]["reads"], all);
    let published: Value = rows(TOLD).await[0].parse().expect("the event");
    assert_eq!(published["reads"], only(&["shop"]));
    assert_eq!(published["from"]["reads"], all);

    let renamed = with(kept(server), json!({ "name": "office" }));
    let polled = "UPDATE kube_cluster SET namespaces_read = 1";
    execute(&harness, polled).await;
    let kept = harness.call(Who::Admin, EDIT, renamed.clone()).await;
    assert_eq!(counted(data(&kept)), json!([1, 24]));
    assert_eq!(rows(state).await, [r#"office|only|["shop"]|1"#]);
    let whole = with(renamed, json!({ "reads": all }));
    data(&harness.call(Who::Admin, EDIT, whole).await);
    assert_eq!(rows(state).await, ["office|1"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_check_lists_the_whole_cluster_once_for_more_than_twenty_chosen_namespaces() {
    let fake = Fake::start(well);
    let harness = attached(&fake).await;
    let mut many: Vec<String> = (0..59).map(|place| format!("n{place}")).collect();
    many.push("shop".to_owned());
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let params = with(
        without(kept(&fake.address), "name"),
        json!({ "reads": only(&many) }),
    );

    let checked = harness.call(Who::Admin, CHECK, params).await;

    let found = &data(&checked)["found"];
    assert_eq!(found["workloads"], json!(2), "{found}");
    let managers = json!([{ "manager": "flux", "workloads": 1 }]);
    assert_eq!(found["managers"], managers);
    let seen = fake.seen();
    let lists: Vec<&str> = seen
        .iter()
        .map(|seen| seen.path.as_str())
        .filter(|path| path.ends_with("/deployments"))
        .collect();
    assert_eq!(lists, ["/apis/apps/v1/deployments"]);
    harness.finish().await;
}
