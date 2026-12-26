use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use keel::prelude::*;
use keel::sdk::serde_json;
use keel::sdk::system::AuditEvent;
use keel::types::{CallError, Scope};
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::fake::{Answer, Fake, REVIEWS, Seen};
use crate::support::{PRODUCTION, STAGING, attach, data, execute, journal, seeded};

const YAML: &str = "kube.object.yaml";
const CHECK: &str = "kube.object.yaml.check";
const APPLY: &str = "kube.object.yaml.apply";
const MAP: &str = "/api/v1/namespaces/shop/configmaps/settings";
const SERVICE: &str = "/api/v1/namespaces/shop/services/web";
const INGRESS: &str = "/apis/networking.k8s.io/v1/namespaces/shop/ingresses/web";
const POD: &str = "/api/v1/namespaces/shop/pods/web-0";
const PASSWORD: &str = "words-of-the-owner";
const HERE: &str = "[\"shop\"]";
const TOLD: &str = "SELECT data_json::text FROM keel_outbox WHERE type = 'kube.object.changed'
    ORDER BY seq";

pub(crate) type Kept = BTreeMap<String, Value>;

pub(crate) fn holding(
    objects: &[(&str, Value)],
    instead: impl Fn(&Seen, &mut Kept) -> Option<Answer> + Send + Sync + 'static,
) -> Fake {
    let kept: Kept = objects
        .iter()
        .map(|(path, object)| ((*path).to_owned(), object.clone()))
        .collect();
    let kept = Mutex::new(kept);
    Fake::start(move |seen| {
        let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(answer) = instead(seen, &mut kept) {
            return answer;
        }
        let Some(object) = kept.get(&seen.path).cloned() else {
            return Answer::Json(404, json!({ "message": "not found" }));
        };
        let metadata = &object["metadata"];
        match seen.method.as_str() {
            "PUT" if seen.body["metadata"]["resourceVersion"] != metadata["resourceVersion"] => {
                Answer::Json(409, json!({ "message": "the object has been modified" }))
            }
            "PUT" => {
                let mut taken = seen.body.clone();
                assign(&mut taken);
                if !seen.query.contains("dryRun=All") {
                    taken["metadata"]["resourceVersion"] = json!("next");
                    kept.insert(seen.path.clone(), taken.clone());
                }
                Answer::Json(200, taken)
            }
            "DELETE" => {
                let (asked, uid) = (&seen.body["preconditions"]["uid"], &metadata["uid"]);
                if asked != uid {
                    return Answer::Json(409, json!({ "message": recreated(seen, asked, uid) }));
                }
                kept.remove(&seen.path);
                Answer::Json(200, json!({ "kind": "Status", "status": "Success" }))
            }
            _ => Answer::Json(200, object),
        }
    })
}

fn recreated(seen: &Seen, asked: &Value, uid: &Value) -> String {
    let [asked, uid] = [asked, uid].map(|uid| uid.as_str().unwrap_or_default());
    let mut place = seen.path.rsplit('/');
    let (name, resource) = (place.next().unwrap_or_default(), place.next());
    format!(
        "Operation cannot be fulfilled on {} \"{name}\": the UID in the precondition ({asked}) \
         does not match the UID in record ({uid}). The object might have been deleted and then \
         recreated",
        resource.unwrap_or_default()
    )
}

fn assign(taken: &mut Value) {
    let ports = taken
        .pointer_mut("/spec/ports")
        .and_then(Value::as_array_mut);
    for port in ports.into_iter().flatten() {
        if port["nodePort"].is_null() {
            port["nodePort"] = json!(31234);
        }
    }
}

fn objects() -> [(&'static str, Value); 4] {
    let metadata = |name: &str, uid: &str| json!({ "name": name, "namespace": "shop", "uid": uid, "resourceVersion": "41" });
    [
        (
            MAP,
            json!({
                "apiVersion": "v1", "kind": "ConfigMap", "metadata": metadata("settings", "m1"),
                "data": { "mode": "fast", "type": PASSWORD },
            }),
        ),
        (
            SERVICE,
            json!({
                "apiVersion": "v1", "kind": "Service", "metadata": metadata("web", "s1"),
                "spec": {
                    "type": "NodePort", "clusterIP": "10.96.0.12", "clusterIPs": ["10.96.0.12"],
                    "ports": [{ "name": "web", "port": 80, "nodePort": 30080 }],
                },
                "status": { "loadBalancer": {} },
            }),
        ),
        (
            INGRESS,
            json!({
                "apiVersion": "networking.k8s.io/v1", "kind": "Ingress",
                "metadata": metadata("web", "i1"),
                "spec": { "rules": [{ "host": "shop.example.com" }] },
            }),
        ),
        (
            POD,
            json!({
                "apiVersion": "v1", "kind": "Pod", "metadata": metadata("web-0", "p1"),
                "spec": { "containers": [{ "name": "app", "image": "shop/app:1" }] },
            }),
        ),
    ]
}

fn plain() -> Fake {
    holding(&objects(), |_, _| None)
}

pub(crate) fn address(kind: &str, name: &str) -> String {
    format!("{PRODUCTION}/{kind}/shop/{name}")
}

pub(crate) fn writes(fake: &Fake) -> Vec<Seen> {
    fake.seen()
        .into_iter()
        .filter(|seen| seen.method != "GET" && seen.path != REVIEWS)
        .collect()
}

pub(crate) fn refusal(reply: &Reply) -> CallError {
    reply
        .error()
        .unwrap_or_else(|| panic!("a refusal was expected, got {:?}", reply.data()))
        .clone()
}

pub(crate) fn key(reply: &Reply) -> String {
    let error = refusal(reply);
    match error.fields.first() {
        Some(field) => field.key.clone().unwrap_or_default(),
        None => error.key,
    }
}

pub(crate) async fn announced(harness: &Harness) -> Vec<Value> {
    let rows = harness.database().rows(TOLD).await;
    rows.iter()
        .map(|row| serde_json::from_str(row).expect("an event"))
        .collect()
}

async fn working(fake: &Fake) -> Harness {
    let harness = seeded().await;
    attach(&harness, fake, "work", HERE).await;
    harness
}

async fn opened(harness: &Harness, id: &str) -> (String, String) {
    let reply = harness.call(Who::Admin, YAML, json!({ "id": id })).await;
    let page = data(&reply);
    let part = |key: &str| page[key].as_str().expect("a text").to_owned();
    (part("text"), part("version"))
}

async fn asked(harness: &Harness, function: &str, id: &str, version: &str, text: &str) -> Reply {
    let params = json!({ "id": id, "version": version, "text": text });
    harness.call(Who::Admin, function, params).await
}

fn is_of_flux(event: &AuditEvent) -> bool {
    event.function == APPLY && event.params["managed"] == json!("Flux")
}

fn changes(reply: &Reply) -> Vec<&str> {
    data(reply)["changes"]
        .as_array()
        .expect("the changes")
        .iter()
        .map(|change| change["path"].as_str().expect("a path"))
        .collect()
}

#[tokio::test]
async fn three_kinds_are_edited_as_a_text_and_the_others_are_only_read() {
    let fake = plain();
    let harness = working(&fake).await;
    for (id, path, from, to, changed) in [
        (
            address("config_map", "settings"),
            MAP,
            "mode: fast",
            "mode: slow",
            "data.mode",
        ),
        (
            address("service", "web"),
            SERVICE,
            " port: 80",
            " port: 8080",
            "spec.ports[web].port",
        ),
        (
            address("ingress", "web"),
            INGRESS,
            "host: shop",
            "host: www",
            "spec.rules[0].host",
        ),
    ] {
        let (text, version) = opened(&harness, &id).await;
        let edited = text.replace(from, to);
        let reply = asked(&harness, CHECK, &id, &version, &edited).await;
        assert_eq!(changes(&reply), [changed]);
        let checked = data(&reply);
        assert_eq!(
            (&checked["before"], &checked["pods"]),
            (&json!(text), &Value::Null)
        );
        assert_eq!(opened(&harness, &id).await, (text, version.clone()));

        let reply = asked(&harness, APPLY, &id, &version, &edited).await;
        assert_eq!(data(&reply), &json!({ "id": id, "seen": true }));
        let sent = writes(&fake).pop().expect("a write");
        assert_eq!((sent.method.as_str(), sent.path.as_str()), ("PUT", path));
        assert!(!sent.query.contains("dryRun"), "{}", sent.query);
        assert!(opened(&harness, &id).await.0.contains(to));
    }

    let written = writes(&fake).len();
    let pod = address("pod", "web-0");
    let (text, version) = opened(&harness, &pod).await;
    for function in [CHECK, APPLY] {
        let reply = asked(&harness, function, &pod, &version, &text).await;
        assert_eq!(key(&reply), "kube.workload.error.kind", "{function}");
    }
    assert_eq!(writes(&fake).len(), written);
    harness.finish().await;
}

#[tokio::test]
async fn what_the_cluster_gave_a_service_is_never_a_difference() {
    let fake = plain();
    let harness = working(&fake).await;
    let id = address("service", "web");
    let (text, version) = opened(&harness, &id).await;
    let given = ["10.96.0.12", "clusterIP", "nodePort"];
    let bare: Vec<&str> = text
        .lines()
        .filter(|line| !given.iter().any(|own| line.contains(own)))
        .collect();
    let [_, (_, live), ..] = objects();
    for text in [text.clone(), bare.join("\n")] {
        let reply = asked(&harness, CHECK, &id, &version, &text).await;
        assert_eq!(data(&reply)["unchanged"], json!(true), "{text}");
        let sent = writes(&fake).pop().expect("a dry run").body;
        assert_eq!(sent["spec"], live["spec"]);
        assert_eq!(sent["metadata"]["resourceVersion"], json!("41"));
    }

    let more = json!({
        "apiVersion": "v1", "kind": "Service",
        "metadata": { "name": "web", "namespace": "shop", "uid": "s1" },
        "spec": {
            "type": "NodePort",
            "ports": [{ "name": "web", "port": 80 }, { "name": "tls", "port": 443 }],
        },
    });
    let reply = asked(&harness, CHECK, &id, &version, &more.to_string()).await;
    assert_eq!(
        changes(&reply),
        ["spec.ports[tls].name", "spec.ports[tls].port"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_object_changed_meanwhile_is_never_overwritten() {
    let harness = seeded().await;
    let id = address("config_map", "settings");
    for (method, turn, sent) in [("GET", 1, 0), ("PUT", 0, 1)] {
        for function in [CHECK, APPLY] {
            let calls = AtomicUsize::new(0);
            let fake = holding(&objects(), move |seen, kept| {
                if seen.method == method
                    && seen.path == MAP
                    && calls.fetch_add(1, Ordering::SeqCst) == turn
                {
                    let map = kept.get_mut(MAP).expect("the object");
                    map["data"]["mode"] = json!("other");
                    map["metadata"]["resourceVersion"] = json!("42");
                }
                None
            });
            attach(&harness, &fake, "work", HERE).await;
            let (text, version) = opened(&harness, &id).await;
            let reply = asked(&harness, function, &id, &version, &text).await;
            assert_eq!(key(&reply), "kube.object.error.yaml_changed", "{function}");
            assert_eq!(writes(&fake).len(), sent, "{function} {method}");
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn another_object_a_list_and_a_secret_are_turned_away() {
    let fake = plain();
    let harness = working(&fake).await;
    let id = address("config_map", "settings");
    let (text, version) = opened(&harness, &id).await;
    for (from, to) in [
        ("kind: ConfigMap", "kind: Secret"),
        ("kind: ConfigMap", "kind: List\nitems: []"),
        ("name: settings", "name: other"),
        ("namespace: shop", "namespace: blog"),
        ("uid: m1", "uid: m2"),
    ] {
        for function in [CHECK, APPLY] {
            let reply = asked(&harness, function, &id, &version, &text.replace(from, to)).await;
            assert_eq!(key(&reply), "kube.object.error.yaml_other", "{to}");
        }
    }
    assert!(writes(&fake).is_empty());

    let before = fake.seen().len();
    let secret = address("secret", "key");
    let elsewhere = json!({ "id": id, "cluster": STAGING });
    for params in [json!({ "id": secret }), elsewhere] {
        let reply = harness.call(Who::Admin, YAML, params).await;
        assert_eq!(key(&reply), "kube.object.error.address");
    }
    for function in [CHECK, APPLY] {
        let reply = asked(&harness, function, &secret, &version, &text).await;
        assert_eq!(key(&reply), "kube.object.error.address", "{function}");
    }
    assert_eq!(fake.seen().len(), before, "the cluster is not asked");
    harness.finish().await;
}

#[tokio::test]
async fn an_object_of_flux_is_written_with_consent_and_no_value_is_told() {
    let [(path, mut map), ..] = objects();
    map["metadata"]["labels"] = json!({ "kustomize.toolkit.fluxcd.io/name": "apps",
                                        "kustomize.toolkit.fluxcd.io/namespace": "flux-system" });
    let fake = holding(&[(path, map.clone())], |_, _| None);
    let harness = working(&fake).await;
    let id = address("config_map", "settings");
    let (text, version) = opened(&harness, &id).await;
    let edited = text.replace("mode: fast", "mode: other-words");
    let reply = asked(&harness, APPLY, &id, &version, &edited).await;
    assert_eq!(key(&reply), "kube.object.error.managed");
    assert!(writes(&fake).is_empty());
    assert!(announced(&harness).await.is_empty());

    let params = json!({ "id": id, "version": version, "text": edited, "managed": true });
    data(&harness.call(Who::Admin, APPLY, params).await);
    assert_eq!(writes(&fake).len(), 1);
    let told = journal()
        .into_iter()
        .find(|event| is_of_flux(event) && event.outcome.is_committed())
        .expect("the write is audited");
    assert_eq!(told.subject.as_deref(), Some(id.as_str()));
    assert_eq!(told.params["object"], json!(id));
    assert_eq!(told.params["fields"], json!(["data.mode"]));
    assert_eq!(
        announced(&harness).await,
        [json!({ "cluster": PRODUCTION, "kind": "config_map", "objects": [id] })]
    );

    let said = format!("the words other-words and {PASSWORD} may not be here");
    let fake = holding(&[(path, map)], move |seen, _| {
        let causes = json!([{ "field": "data", "message": said }]);
        let body = json!({ "message": said, "details": { "causes": causes } });
        (seen.method == "PUT").then_some(Answer::Json(422, body))
    });
    attach(&harness, &fake, "work", HERE).await;
    for function in [CHECK, APPLY] {
        let mut params = json!({ "id": id, "version": version, "text": edited });
        if function == APPLY {
            params["managed"] = json!(true);
        }
        let error = refusal(&harness.call(Who::Admin, function, params).await);
        assert_eq!(error.key, "kube.workload.error.yaml_refused", "{function}");
        let told = format!("{error:?}");
        assert!(
            !told.contains(PASSWORD) && !told.contains("other-words"),
            "{told}"
        );
    }
    for told in journal().iter().filter(|event| is_of_flux(event)) {
        let told = format!("{told:?}");
        assert!(
            !told.contains(PASSWORD) && !told.contains("other-words"),
            "{told}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_right_to_write_the_cluster_does_not_give_is_told_with_what_to_do_about_it() {
    let fake = holding(&objects(), |seen, _| {
        let text = "User \"keel\" cannot update resource \"configmaps\" in API group \"\"";
        (seen.method == "PUT").then(|| Answer::Json(403, json!({ "message": text })))
    });
    let harness = working(&fake).await;
    let id = address("config_map", "settings");
    let (text, version) = opened(&harness, &id).await;
    for (own, expected) in [
        (false, "kube.object.action.foreign"),
        (true, "kube.object.action.waiting"),
    ] {
        execute(
            &harness,
            &format!("UPDATE kube_cluster SET own_account = {own}"),
        )
        .await;
        for function in [CHECK, APPLY] {
            let reply = asked(&harness, function, &id, &version, &text).await;
            assert_eq!(key(&reply), expected, "{function}");
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_lost_write_is_unknown_and_who_may_only_look_writes_nothing() {
    let fake = holding(&objects(), |seen, _| {
        (seen.method == "PUT").then_some(Answer::Torn)
    });
    let harness = working(&fake).await;
    let id = address("config_map", "settings");
    let (text, version) = opened(&harness, &id).await;
    for (function, expected, events) in [
        (CHECK, "kube.workload.error.yaml_unchecked", 0),
        (APPLY, "kube.workload.error.lost", 1),
    ] {
        let reply = asked(&harness, function, &id, &version, &text).await;
        assert_eq!(key(&reply), expected);
        assert_eq!(announced(&harness).await.len(), events, "{function}");
    }

    let fake = plain();
    attach(&harness, &fake, "view", HERE).await;
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    for function in [CHECK, APPLY] {
        let params = json!({ "id": id, "version": version, "text": text });
        let reply = harness.call_as_principal(&reader, function, params).await;
        assert_eq!(key(&reply), "keel.error.token_read_only", "{function}");
        let reply = asked(&harness, function, &id, &version, &text).await;
        assert_eq!(key(&reply), "kube.workload.error.view_only", "{function}");
    }
    assert!(fake.seen().is_empty());
    for function in [YAML, CHECK, APPLY] {
        let reply = harness.call(Who::Reseller, function, json!({})).await;
        assert_eq!(key(&reply), "keel.error.level", "{function}");
        let known = harness.registry().function(function).expect("a function");
        let permission = known.def().access().permission.as_deref();
        assert_eq!(permission, Some("kube.object.edit"), "{function}");
    }
    harness.finish().await;
}
