use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use keel::prelude::*;
use keel::sdk::system::AuditOutcome;
use keel::types::{CallError, Scope};
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::fake::{Answer, Fake, Seen};
use crate::support::{attach, data, execute, journal, seeded};

const YAML: &str = "kube.workload.yaml";
const CHECK: &str = "kube.workload.yaml.check";
const APPLY: &str = "kube.workload.yaml.apply";
const CHECKOUT: &str = "00000000000000000000000011";
const DEPLOYMENT: &str = "/apis/apps/v1/namespaces/shop/deployments/checkout";
const LAST_APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";
const MEMORY: &str = "spec.template.spec.containers[app].resources.limits.memory";
const PASSWORD: &str = "words-of-the-owner";
const HERE: &str = "[\"shop\"]";

fn deployment(flux: bool) -> Value {
    let labels = if flux {
        json!({ "kustomize.toolkit.fluxcd.io/name": "apps",
                "kustomize.toolkit.fluxcd.io/namespace": "flux-system" })
    } else {
        json!({ "app": "checkout" })
    };
    json!({
        "apiVersion": "apps/v1",
        "kind": "Deployment",
        "metadata": {
            "name": "checkout", "namespace": "shop", "uid": "u1", "resourceVersion": "41",
            "generation": 4, "labels": labels,
            "annotations": { LAST_APPLIED: "{\"kept\":\"by kubectl\"}" },
            "managedFields": [
                { "manager": "kustomize-controller", "operation": "Apply", "fieldsV1": { "f:spec": {
                    "f:template": { "f:spec": { "f:containers": {
                        "k:{\"name\":\"app\"}": { "f:image": {}, "f:resources": {} },
                    } } },
                } } },
                { "manager": "keel", "operation": "Update", "fieldsV1": { "f:spec": {
                    "f:template": { "f:spec": { "f:containers": {
                        "k:{\"name\":\"app\"}": { "f:resources": {} },
                    } } },
                } } },
            ],
        },
        "spec": {
            "replicas": 3,
            "selector": { "matchLabels": { "app": "checkout" } },
            "strategy": { "type": "RollingUpdate", "rollingUpdate": { "maxSurge": 1, "maxUnavailable": 0 } },
            "template": { "spec": {
                "containers": [{
                    "name": "app",
                    "image": "registry.example.com/shop/checkout:3.8.1",
                    "env": [{ "name": "PASSWORD", "value": PASSWORD }],
                    "resources": { "limits": { "memory": "256Mi" } },
                    "securityContext": { "privileged": false },
                }],
                "volumes": [{ "name": "logs", "hostPath": { "path": "/var/log" } }],
            } },
        },
        "status": { "observedGeneration": 4, "replicas": 3, "readyReplicas": 3, "updatedReplicas": 3 },
    })
}

fn cluster(
    flux: bool,
    instead: impl Fn(&Seen, &mut Value) -> Option<Answer> + Send + Sync + 'static,
) -> Fake {
    let kept = Mutex::new(deployment(flux));
    Fake::start(move |seen| {
        let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(answer) = instead(seen, &mut kept) {
            return answer;
        }
        match (seen.method.as_str(), seen.path.as_str()) {
            ("GET", DEPLOYMENT) => Answer::Json(200, kept.clone()),
            ("PUT", DEPLOYMENT) => {
                let mut taken = seen.body.clone();
                if taken["metadata"]["resourceVersion"] != kept["metadata"]["resourceVersion"] {
                    return Answer::Json(409, json!({ "message": "the object has been modified" }));
                }
                taken["metadata"]["managedFields"] = kept["metadata"]["managedFields"].clone();
                taken["spec"]["template"]["spec"]["dnsPolicy"] = json!("ClusterFirst");
                taken["status"] = kept["status"].clone();
                if !seen.query.contains("dryRun=All") {
                    taken["metadata"]["generation"] = json!(5);
                    taken["metadata"]["resourceVersion"] = json!("next");
                    *kept = taken.clone();
                }
                Answer::Json(200, taken)
            }
            _ => Answer::Json(404, json!({ "message": "not found" })),
        }
    })
}

fn plain() -> Fake {
    cluster(false, |_, _| None)
}

fn refusing(status: u16, body: Value) -> Fake {
    cluster(false, move |seen, _| {
        (seen.method == "PUT").then(|| Answer::Json(status, body.clone()))
    })
}

fn moved(kept: &mut Value, step: usize) {
    kept["metadata"]["resourceVersion"] = json!(format!("moved-{step}"));
    kept["status"]["readyReplicas"] = json!(step);
}

fn moving(times: usize, change: impl Fn(&mut Value) + Send + Sync + 'static) -> Fake {
    let puts = AtomicUsize::new(0);
    cluster(false, move |seen, kept| {
        if seen.method == "PUT" {
            let step = puts.fetch_add(1, Ordering::SeqCst);
            if step < times {
                moved(kept, step);
                change(kept);
            }
        }
        None
    })
}

fn writes(fake: &Fake) -> Vec<Seen> {
    fake.seen()
        .into_iter()
        .filter(|seen| seen.method != "GET")
        .collect()
}

async fn working(fake: &Fake) -> Harness {
    let harness = seeded().await;
    attach(&harness, fake, "work", HERE).await;
    harness
}

async fn opened(harness: &Harness) -> (String, String) {
    let reply = harness
        .call(Who::Admin, YAML, json!({ "id": CHECKOUT }))
        .await;
    let page = data(&reply);
    let part = |key: &str| page[key].as_str().expect("a text").to_owned();
    (part("text"), part("version"))
}

async fn asked(harness: &Harness, function: &str, version: &str, text: &str) -> Reply {
    let params = json!({ "id": CHECKOUT, "version": version, "text": text });
    harness.call(Who::Admin, function, params).await
}

fn refusal(reply: &Reply) -> CallError {
    reply
        .error()
        .unwrap_or_else(|| panic!("a refusal was expected, got {:?}", reply.data()))
        .clone()
}

fn key(reply: &Reply) -> String {
    let error = refusal(reply);
    match error.fields.first() {
        Some(field) => field.key.clone().unwrap_or_default(),
        None => error.key,
    }
}

#[tokio::test]
async fn the_text_leaves_out_what_the_cluster_keeps_and_says_so() {
    let fake = plain();
    let harness = working(&fake).await;
    attach(&harness, &fake, "view", HERE).await;
    let reply = harness
        .call(Who::Admin, YAML, json!({ "id": CHECKOUT }))
        .await;
    let page = data(&reply);
    let text = page["text"].as_str().expect("a text");
    let start = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  labels:\n";
    assert!(text.starts_with(start), "{text}");
    for hidden in [
        "managedFields",
        "status:",
        "annotations",
        "resourceVersion",
        "generation",
    ] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
    assert_eq!(page["version"].as_str().map(str::len), Some(64));
    assert_eq!(page["managers"][0]["name"], json!("kustomize-controller"));
    assert_eq!(
        page["notShown"],
        json!([
            "status",
            "metadata.managedFields",
            "metadata.resourceVersion",
            "metadata.generation",
            format!("metadata.annotations[{LAST_APPLIED}]")
        ])
    );
    attach(&harness, &fake, "view", "[\"blog\"]").await;
    let reply = harness
        .call(Who::Admin, YAML, json!({ "id": CHECKOUT }))
        .await;
    assert_eq!(key(&reply), "kube.workload.error.namespace");
    harness.finish().await;
}

#[tokio::test]
async fn a_check_shows_the_answer_of_the_cluster_and_leaves_no_trace() {
    let fake = cluster(true, |_, _| None);
    let harness = working(&fake).await;
    let (text, version) = opened(&harness).await;
    let edited = text.replace("memory: 256Mi", "memory: 512Mi");
    let reply = asked(&harness, CHECK, &version, &edited).await;
    let checked = data(&reply);
    assert_eq!(checked["unchanged"], json!(false));
    assert_eq!(
        checked["changes"],
        json!([
            { "path": MEMORY, "before": "256Mi", "after": "512Mi", "others": ["kustomize-controller"] },
            { "path": "spec.template.spec.dnsPolicy", "before": null, "after": "ClusterFirst", "others": [] },
        ])
    );
    assert_eq!(checked["before"], json!(text));
    let after = checked["after"].as_str().expect("a text");
    assert!(after.contains("dnsPolicy: ClusterFirst"), "{after}");
    assert!(!after.contains("last-applied"), "{after}");
    assert_eq!(
        checked["pods"],
        json!({ "count": 3, "way": "rolling", "maxUnavailable": "0", "maxSurge": "1", "partition": null })
    );
    let sent = writes(&fake);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(
        (sent[0].method.as_str(), &*sent[0].path),
        ("PUT", DEPLOYMENT)
    );
    assert!(sent[0].query.contains("dryRun=All"), "{}", sent[0].query);
    let metadata = &sent[0].body["metadata"];
    assert_eq!(metadata["resourceVersion"], json!("41"));
    assert!(metadata["annotations"][LAST_APPLIED].is_string());
    assert_eq!(opened(&harness).await, (text, version));
    let told = journal()
        .into_iter()
        .any(|event| event.function == CHECK && event.outcome.is_committed());
    assert!(!told, "a check is not a change");
    harness.finish().await;
}

#[tokio::test]
async fn an_applied_text_is_written_once_and_audited_without_values() {
    let fake = cluster(true, |_, _| None);
    let harness = working(&fake).await;
    let (text, version) = opened(&harness).await;
    let edited = text.replace(PASSWORD, "other-words-of-the-owner");
    let reply = asked(&harness, APPLY, &version, &edited).await;
    assert_eq!(key(&reply), "kube.workload.error.managed");
    assert!(writes(&fake).is_empty());

    let params = json!({ "id": CHECKOUT, "version": version, "text": edited, "managed": true });
    data(&harness.call(Who::Admin, APPLY, params).await);
    let sent = writes(&fake);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(!sent[0].query.contains("dryRun"), "{}", sent[0].query);
    let told = journal()
        .into_iter()
        .find(|event| {
            event.function == APPLY
                && event.params["managed"] == json!("Flux")
                && event.outcome.is_committed()
        })
        .expect("the write is audited");
    assert_eq!(
        told.params["fields"],
        json!(["spec.template.spec.containers[app].env[PASSWORD].value"])
    );
    assert_eq!(told.params["managed"], json!("Flux"));
    assert!(!told.params.to_string().contains(PASSWORD));

    let (text, version) = opened(&harness).await;
    let reply = asked(&harness, CHECK, &version, &text).await;
    let checked = data(&reply);
    assert_eq!(checked["unchanged"], json!(true));
    assert_eq!(
        (&checked["changes"], &checked["pods"]),
        (&json!([]), &Value::Null)
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_edit_that_gives_power_over_the_nodes_is_written_only_with_consent() {
    let fake = cluster(true, |_, _| None);
    let harness = working(&fake).await;
    let (text, version) = opened(&harness).await;
    let edited = text.replace("privileged: false", "privileged: true");
    let reply = asked(&harness, CHECK, &version, &edited).await;
    assert_eq!(
        data(&reply)["risks"],
        json!([{ "code": "privileged", "container": "app" }])
    );
    let checked = writes(&fake).len();
    let params = |managed: bool, agreed: bool| {
        json!({ "id": CHECKOUT, "version": version, "text": edited,
                "managed": managed, "agreed": agreed })
    };
    for (managed, expected) in [
        (false, "kube.workload.error.managed"),
        (true, "kube.workload.error.yaml_unagreed"),
    ] {
        let reply = harness
            .call(Who::Admin, APPLY, params(managed, false))
            .await;
        assert_eq!(key(&reply), expected);
    }
    assert_eq!(writes(&fake).len(), checked, "nothing is sent");

    data(&harness.call(Who::Admin, APPLY, params(true, true)).await);
    assert_eq!(writes(&fake).len(), checked + 1);
    let told: Vec<(Value, bool)> = journal()
        .into_iter()
        .filter(|event| event.function == APPLY && event.params["risks"] == json!(["privileged"]))
        .map(|event| (event.params["agreed"].clone(), event.outcome.is_committed()))
        .collect();
    assert_eq!(told, [(json!(false), false), (json!(true), true)]);
    harness.finish().await;
}

#[tokio::test]
async fn a_folder_of_the_node_is_asked_about_again_only_when_it_is_another_one() {
    let fake = plain();
    let harness = working(&fake).await;
    let (text, version) = opened(&harness).await;
    let other = text.replace("path: /var/log", "path: /");
    let reply = asked(&harness, CHECK, &version, &other).await;
    assert_eq!(
        data(&reply)["risks"],
        json!([{ "code": "host_path", "container": null }])
    );
    let reply = asked(&harness, APPLY, &version, &other).await;
    assert_eq!(key(&reply), "kube.workload.error.yaml_unagreed");

    let same = text.replace("memory: 256Mi", "memory: 512Mi");
    let reply = asked(&harness, CHECK, &version, &same).await;
    assert_eq!(data(&reply)["risks"], json!([]));
    data(&asked(&harness, APPLY, &version, &same).await);
    harness.finish().await;
}

#[tokio::test]
async fn a_status_that_moves_does_not_stand_in_the_way_of_an_edit() {
    let gets = AtomicUsize::new(0);
    let fake = cluster(false, move |seen, kept| {
        if seen.method == "GET" && seen.path == DEPLOYMENT {
            moved(kept, gets.fetch_add(1, Ordering::SeqCst));
        }
        None
    });
    let harness = working(&fake).await;
    let (text, version) = opened(&harness).await;
    for function in [CHECK, APPLY] {
        let reply = asked(&harness, function, &version, &text).await;
        data(&reply);
    }
    assert_eq!(writes(&fake).len(), 2);

    for function in [CHECK, APPLY] {
        let fake = moving(1, |_| ());
        attach(&harness, &fake, "work", HERE).await;
        let (text, version) = opened(&harness).await;
        data(&asked(&harness, function, &version, &text).await);
        let sent = writes(&fake);
        assert_eq!(sent.len(), 2, "{function}: {sent:?}");
        let versions: Vec<&Value> = sent
            .iter()
            .map(|seen| &seen.body["metadata"]["resourceVersion"])
            .collect();
        assert_eq!(versions, [&json!("41"), &json!("moved-0")]);
    }

    let fake = moving(9, |_| ());
    attach(&harness, &fake, "work", HERE).await;
    let (text, version) = opened(&harness).await;
    let reply = asked(&harness, APPLY, &version, &text).await;
    assert_eq!(key(&reply), "kube.workload.error.yaml_changed");
    assert_eq!(writes(&fake).len(), 2, "it is repeated once");
    harness.finish().await;
}

#[tokio::test]
async fn a_change_made_meanwhile_is_never_overwritten() {
    let label = |kept: &mut Value| kept["metadata"]["labels"]["team"] = json!("shop");
    let gets = AtomicUsize::new(0);
    let fake = cluster(false, move |seen, kept| {
        if seen.method == "GET"
            && seen.path == DEPLOYMENT
            && gets.fetch_add(1, Ordering::SeqCst) == 1
        {
            label(kept);
        }
        None
    });
    let harness = working(&fake).await;
    let (text, version) = opened(&harness).await;
    for function in [CHECK, APPLY] {
        let reply = asked(&harness, function, &version, &text).await;
        assert_eq!(key(&reply), "kube.workload.error.yaml_changed");
    }
    assert!(writes(&fake).is_empty());

    for function in [CHECK, APPLY] {
        let fake = moving(1, label);
        attach(&harness, &fake, "work", HERE).await;
        let (text, version) = opened(&harness).await;
        let reply = asked(&harness, function, &version, &text).await;
        assert_eq!(key(&reply), "kube.workload.error.yaml_changed");
        assert_eq!(writes(&fake).len(), 1, "{function}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_workload_that_cannot_be_read_again_is_not_called_refused() {
    let harness = seeded().await;
    for function in [CHECK, APPLY] {
        let puts = AtomicUsize::new(0);
        let fake = cluster(false, move |seen, kept| {
            if seen.method == "PUT" {
                moved(kept, puts.fetch_add(1, Ordering::SeqCst));
                return None;
            }
            (seen.path == DEPLOYMENT && puts.load(Ordering::SeqCst) > 0)
                .then(|| Answer::Json(500, json!({ "message": "broken" })))
        });
        attach(&harness, &fake, "work", HERE).await;
        let (text, version) = opened(&harness).await;
        let reply = asked(&harness, function, &version, &text).await;
        assert_eq!(key(&reply), "kube.workload.error.yaml_unread_again");
        assert_eq!(writes(&fake).len(), 1, "{function}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_text_that_is_not_this_workload_is_not_sent() {
    let fake = plain();
    let harness = working(&fake).await;
    let (text, version) = opened(&harness).await;
    let before = fake.seen().len();
    for (text, expected) in [
        (format!("{text}kind: Deployment\n"), "yaml_twice"),
        (format!("{text}---\n{text}"), "yaml_documents"),
        (format!("{text}status: {{}}\n"), "yaml_kept"),
        (
            text.replace("metadata:\n", "metadata:\n  managedFields: []\n"),
            "yaml_kept",
        ),
        (
            text.replace("metadata:\n", "metadata:\n  resourceVersion: '41'\n"),
            "yaml_kept",
        ),
        ("x".repeat((512 << 10) - 1), "yaml_shape"),
    ] {
        let reply = asked(&harness, CHECK, &version, &text).await;
        assert_eq!(key(&reply), format!("kube.workload.error.{expected}"));
        assert!(!format!("{:?}", refusal(&reply)).contains(PASSWORD));
    }
    assert_eq!(fake.seen().len(), before, "the cluster is not asked");
    for (from, to) in [
        ("uid: u1", "uid: u2"),
        ("namespace: shop", "namespace: blog"),
    ] {
        let reply = asked(&harness, APPLY, &version, &text.replace(from, to)).await;
        assert_eq!(key(&reply), "kube.workload.error.yaml_other");
    }
    assert!(writes(&fake).is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_refusal_of_the_cluster_names_the_field_and_not_the_value() {
    let causes: Vec<Value> = (0..12)
        .map(|index| {
            json!({
                "field": format!("spec.template.spec.containers[0].env[{index}].value"),
                "message": format!("Invalid value: \"{PASSWORD}\": may not be so"),
            })
        })
        .collect();
    let fake = refusing(
        422,
        json!({ "message": format!("wrong {PASSWORD}"), "details": { "causes": causes } }),
    );
    let harness = working(&fake).await;
    let (text, version) = opened(&harness).await;
    for function in [CHECK, APPLY] {
        let error = refusal(&asked(&harness, function, &version, &text).await);
        assert_eq!(error.key, "kube.workload.error.yaml_refused");
        let reasons = error.params["reasons"].as_array().expect("the reasons");
        assert_eq!(reasons.len(), 10);
        assert_eq!(
            reasons[0],
            json!({ "path": "spec.template.spec.containers[0].env[0].value",
                    "text": "Invalid value: may not be so" })
        );
        assert_eq!(error.params["status"], json!(422));
        assert!(!format!("{error:?}").contains(PASSWORD), "{error:?}");
    }
    let told = journal()
        .into_iter()
        .find(|event| event.function == APPLY && event.params["status"] == json!(422))
        .expect("the refusal is audited");
    assert!(
        matches!(&told.outcome, AuditOutcome::Failed { error } if error.key == "kube.workload.error.yaml_refused")
    );
    assert!(!format!("{told:?}").contains("Invalid value"), "{told:?}");

    let unknown = "strict decoding error: unknown field \"spec.replicaz\"";
    let fake = refusing(400, json!({ "message": unknown }));
    attach(&harness, &fake, "work", HERE).await;
    let reply = asked(&harness, CHECK, &version, &text).await;
    assert_eq!(key(&reply), "kube.workload.error.yaml_unknown");
    assert_eq!(
        refusal(&reply).fields[0].params["path"],
        json!("spec.replicaz")
    );

    let fake = refusing(
        403,
        json!({ "message": "User \"keel\" cannot update resource \"deployments\"" }),
    );
    attach(&harness, &fake, "work", HERE).await;
    let error = refusal(&asked(&harness, CHECK, &version, &text).await);
    assert_eq!(error.key, "kube.workload.error.yaml_right");
    assert_eq!(error.params["verb"], json!("update"));
    assert_eq!(error.params["namespace"], json!("shop"));
    execute(&harness, "UPDATE kube_cluster SET own_account = true").await;
    for function in [CHECK, APPLY] {
        let reply = asked(&harness, function, &version, &text).await;
        assert_eq!(key(&reply), "kube.object.action.waiting", "{function}");
    }

    let quota = "deployments.apps is forbidden: exceeded quota: small";
    let fake = refusing(403, json!({ "message": quota }));
    attach(&harness, &fake, "work", HERE).await;
    let error = refusal(&asked(&harness, CHECK, &version, &text).await);
    assert_eq!(error.key, "kube.workload.error.yaml_refused");
    assert_eq!(error.params["reason"], json!(quota));
    harness.finish().await;
}

#[tokio::test]
async fn a_lost_answer_is_unknown_for_a_write_and_harmless_for_a_check() {
    let fake = cluster(false, |seen, _| {
        (seen.method == "PUT").then_some(Answer::Torn)
    });
    let harness = working(&fake).await;
    let (text, version) = opened(&harness).await;
    let reply = asked(&harness, CHECK, &version, &text).await;
    assert_eq!(key(&reply), "kube.workload.error.yaml_unchecked");
    let reply = asked(&harness, APPLY, &version, &text).await;
    assert_eq!(key(&reply), "kube.workload.error.lost");
    assert_eq!(writes(&fake).len(), 2);
    let told = journal().into_iter().any(|event| {
        event.function == APPLY
            && matches!(&event.outcome, AuditOutcome::Failed { error } if error.key == "kube.workload.error.lost")
    });
    assert!(told, "a lost write is audited");
    harness.finish().await;
}

#[tokio::test]
async fn who_may_only_look_neither_checks_nor_writes() {
    let fake = plain();
    let harness = working(&fake).await;
    let (text, version) = opened(&harness).await;
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    attach(&harness, &fake, "view", HERE).await;
    for function in [CHECK, APPLY] {
        let params = json!({ "id": CHECKOUT, "version": version, "text": text });
        let reply = harness.call_as_principal(&reader, function, params).await;
        assert_eq!(key(&reply), "keel.error.token_read_only");
        let reply = asked(&harness, function, &version, &text).await;
        assert_eq!(key(&reply), "kube.workload.error.view_only");
    }
    assert!(writes(&fake).is_empty());
    for function in [YAML, CHECK, APPLY] {
        let reply = harness.call(Who::Reseller, function, json!({})).await;
        assert_eq!(key(&reply), "keel.error.level", "{function}");
        let known = harness.registry().function(function).expect("a function");
        assert_eq!(
            known.def().access().permission.as_deref(),
            Some("kube.workload.edit"),
            "{function}"
        );
    }
    harness.finish().await;
}
