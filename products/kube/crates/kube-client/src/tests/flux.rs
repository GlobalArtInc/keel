use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::server::{Cluster, Reply, shop};
use crate::address::{Namespace, ObjectKind, Scope};
use crate::flux::{FluxApplied, FluxObject, FluxState};

const KUSTOMIZATIONS: ObjectKind = ObjectKind::new(
    "kustomize.toolkit.fluxcd.io",
    "v1",
    "kustomizations",
    "Kustomization",
    true,
);
const RELEASES: ObjectKind = ObjectKind::new(
    "helm.toolkit.fluxcd.io",
    "v2",
    "helmreleases",
    "HelmRelease",
    true,
);
const REPOSITORIES: ObjectKind = ObjectKind::new(
    "source.toolkit.fluxcd.io",
    "v1",
    "helmrepositories",
    "HelmRepository",
    true,
);
const KEY: &str = "T0-the-key-of-the-chat";

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

fn condition(kind: &str, status: &str) -> Value {
    json!({ "type": kind, "status": status, "reason": "Why", "message": "line\nby\u{202e} line",
            "lastTransitionTime": "2026-12-26T10:00:00Z" })
}

fn object(name: &str, spec: &Value, status: &Value) -> Value {
    json!({
        "metadata": { "name": name, "namespace": "shop", "generation": 2 },
        "spec": spec,
        "status": status,
    })
}

async fn read(kind: &ObjectKind, items: Vec<Value>) -> Vec<FluxObject> {
    let cluster = Cluster::start(move |_| Reply::Json(200, json!({ "items": items })));
    let scope = Scope::Named([shop()].into());
    let found = cluster
        .client()
        .flux_objects(kind, &scope, 20)
        .await
        .unwrap();
    assert!(!found.cut);
    found.objects
}

#[tokio::test]
async fn the_state_is_told_by_the_pause_the_conditions_and_the_generation() {
    let ready = |status: &str| condition("Ready", status);
    let moving = || condition("Reconciling", "True");
    let retrying = || {
        let mut moving = moving();
        moving["reason"] = json!("ProgressingWithRetry");
        moving
    };
    let cases = [
        (
            json!({}),
            json!({ "conditions": [ready("True")] }),
            FluxState::Ready,
        ),
        (
            json!({}),
            json!({ "conditions": [ready("False")] }),
            FluxState::Failed,
        ),
        (
            json!({}),
            json!({ "conditions": [ready("False"), moving()] }),
            FluxState::Progressing,
        ),
        (
            json!({}),
            json!({ "conditions": [ready("False"), retrying()], "observedGeneration": 1 }),
            FluxState::Failed,
        ),
        (
            json!({}),
            json!({ "conditions": [ready("True"), moving()] }),
            FluxState::Progressing,
        ),
        (
            json!({}),
            json!({ "conditions": [ready("Unknown")] }),
            FluxState::Progressing,
        ),
        (
            json!({}),
            json!({ "conditions": [ready("True")], "observedGeneration": 1 }),
            FluxState::Progressing,
        ),
        (
            json!({}),
            json!({ "observedGeneration": -1 }),
            FluxState::Progressing,
        ),
        (
            json!({ "suspend": true }),
            json!({ "conditions": [ready("False")] }),
            FluxState::Suspended,
        ),
        (json!({}), Value::Null, FluxState::Ready),
    ];
    let items = cases
        .iter()
        .map(|(spec, status, _)| object("apps", spec, status))
        .collect();

    let found = read(&KUSTOMIZATIONS, items).await;

    assert_eq!(found.len(), cases.len());
    for (object, (spec, status, expected)) in found.iter().zip(&cases) {
        assert_eq!(object.state, *expected, "{spec} {status}");
        let is_failed = *expected == FluxState::Failed;
        assert_eq!(object.message.is_some(), is_failed, "{spec} {status}");
    }
    assert_eq!(found[1].message.as_deref(), Some("line by line"));
    assert_eq!(found[1].reason.as_deref(), Some("Why"));
    assert_eq!(found[1].since, Some(at("2026-12-26T10:00:00Z")));
}

#[tokio::test]
async fn what_was_applied_last_comes_from_the_history_and_is_unknown_without_it() {
    let applied = |revision: &str, time: &str| {
        Some(FluxApplied {
            revision: revision.to_owned(),
            at: at(time),
        })
    };
    let snapshot = |status: &str, revision: &str, [first, last]: [&str; 2]| {
        json!({ "lastReconciledStatus": status, "firstReconciled": first, "lastReconciled": last,
                "metadata": { "revision": revision } })
    };
    let [early, late] = ["2026-12-26T07:00:00Z", "2026-12-26T08:00:00Z"];
    let kept = json!({
        "conditions": [condition("Ready", "False")],
        "lastAppliedRevision": "one", "lastAttemptedRevision": "two",
        "history": [
            snapshot("HealthCheckFailed", "two", [late, "2026-12-26T09:00:00Z"]),
            snapshot("ReconciliationSucceeded", "older", ["2026-12-26T07:20:00Z", "2026-12-26T07:40:00Z"]),
            snapshot("ReconciliationSucceeded", "one", [early, late]),
        ],
    });
    let bare = |status: &str| json!({ "conditions": [condition("Ready", status)], "lastAppliedRevision": "one" });
    let never = json!({ "conditions": [condition("Ready", "False")] });
    let items = [kept, bare("True"), bare("False"), never];
    let items = items.map(|status| object("apps", &json!({}), &status));
    let found = read(&KUSTOMIZATIONS, items.into()).await;
    assert_eq!(found[0].revision.as_deref(), Some("two"));
    assert_eq!(found[0].applied, applied("one", early));
    assert_eq!((&found[1].applied, &found[2].applied), (&None, &None));
    let unknown: Vec<bool> = found.iter().map(|object| object.applied_unknown).collect();
    assert_eq!(unknown, [false, true, true, false]);

    let release = |status: &str, version: &str, time: &str| json!({ "status": status, "chartVersion": version, "lastDeployed": time });
    let status = json!({ "history": [
        release("failed", "3.0.0", "2026-12-26T09:00:00Z"),
        release("deployed", "2.0.0", "2026-12-26T08:00:00Z"),
        release("superseded", "1.0.0", "2026-12-26T07:00:00Z"),
    ] });
    let found = read(&RELEASES, vec![object("web", &json!({}), &status)]).await;
    assert_eq!(found[0].applied, applied("2.0.0", "2026-12-26T08:00:00Z"));
    let found = read(&RELEASES, vec![object("web", &json!({}), &bare("True"))]).await;
    assert_eq!(found[0].applied, applied("one", "2026-12-26T10:00:00Z"));
    assert!(!found[0].applied_unknown);
}

#[tokio::test]
async fn the_address_of_a_provider_and_the_path_of_a_receiver_are_never_told() {
    let told = |text: String| {
        let mut ready = condition("Ready", "False");
        ready["message"] = json!(text);
        ready
    };
    let provider = object(
        "chat",
        &json!({ "type": "slack", "address": format!("https://chat.example.com/{KEY}") }),
        &json!({ "conditions": [told(format!("invalid Slack hook URL https://chat.example.com/{KEY}"))] }),
    );
    let receiver = object(
        "push",
        &json!({ "type": "github" }),
        &json!({
            "webhookPath": format!("/hook/{KEY}"),
            "conditions": [told(format!("Receiver initialized for path: /hook/{KEY}"))],
        }),
    );
    for (kind, plural, item) in [
        ("Provider", "providers", provider),
        ("Receiver", "receivers", receiver),
    ] {
        let kind = ObjectKind::parse("notification.toolkit.fluxcd.io", "v1", plural, kind, true);
        let found = read(&kind.unwrap(), vec![item]).await;
        assert_eq!(found[0].state, FluxState::Failed);
        assert_eq!(found[0].reason.as_deref(), Some("Why"));
        assert!(!format!("{found:?}").contains(KEY));
    }
}

#[tokio::test]
async fn a_release_of_flux_is_named_as_helm_stores_it() {
    let history = |name: &str| json!({ "history": [{ "name": name }, { "name": "former" }] });
    let items = [
        (json!({}), json!({}), Some(("shop", "web"))),
        (
            json!({ "targetNamespace": "edge" }),
            json!({}),
            Some(("shop", "edge-web")),
        ),
        (
            json!({ "releaseName": "front", "storageNamespace": "store", "targetNamespace": "edge" }),
            json!({}),
            Some(("store", "front")),
        ),
        (
            json!({ "releaseName": "front" }),
            json!({ "storageNamespace": "kept", "history": [{ "name": "short" }] }),
            Some(("kept", "short")),
        ),
        (
            json!({ "releaseName": "front" }),
            history("web-1"),
            Some(("shop", "web-1")),
        ),
        (
            json!({ "kubeConfig": { "secretRef": { "name": "far" } } }),
            json!({}),
            None,
        ),
    ];
    let expected: Vec<(String, String)> = items
        .iter()
        .filter_map(|(_, _, named)| *named)
        .map(|(namespace, name)| (namespace.to_owned(), name.to_owned()))
        .collect();
    let listed: Vec<Value> = items
        .iter()
        .map(|(spec, status, _)| object("web", spec, status))
        .collect();
    let cluster = Cluster::start(move |seen| {
        if seen.target.contains("/v2beta2/") {
            Reply::Json(200, json!({ "items": listed }))
        } else {
            Reply::Json(404, json!({ "message": "not found" }))
        }
    });

    let found = cluster
        .client()
        .flux_releases(&Scope::All, 20)
        .await
        .unwrap();

    let found: Vec<(String, String)> = found
        .releases
        .into_iter()
        .map(|release| (release.namespace, release.name))
        .collect();
    assert_eq!(found, expected);

    let bare = Cluster::start(|_| Reply::Json(404, json!({ "message": "not found" })));
    let found = bare.client().flux_releases(&Scope::All, 20).await.unwrap();
    assert!(found.releases.is_empty() && !found.cut);
}

#[tokio::test]
async fn a_source_tells_its_address_and_nothing_of_its_login() {
    let long = format!("https://charts.example.com/{}", "a".repeat(2048));
    let cases = [
        (
            format!("https://ci:{KEY}@charts.example.com/stable?token={KEY}"),
            Some("https://charts.example.com/stable"),
        ),
        (
            "oci://registry.example.com/charts".to_owned(),
            Some("oci://registry.example.com/charts"),
        ),
        ("https://charts.example.com/a\u{202e}b".to_owned(), None),
        ("not an address".to_owned(), None),
        (long, None),
    ];
    let expected: Vec<&str> = cases.iter().filter_map(|(_, shown)| *shown).collect();
    let mut items: Vec<Value> = cases
        .iter()
        .map(|(url, _)| {
            let spec = json!({ "url": url, "secretRef": { "name": KEY }, "type": "default" });
            object("shop", &spec, &json!({}))
        })
        .collect();
    items.push(object("bare", &json!({}), &json!({})));
    let cluster = Cluster::start(move |_| Reply::Json(200, json!({ "items": items })));

    let found = cluster
        .client()
        .flux_sources(&REPOSITORIES, &Scope::All, &Scope::All, 20)
        .await
        .unwrap();

    assert!(!found.cut);
    assert!(!format!("{found:?}").contains(KEY), "{found:?}");
    let shown: Vec<&str> = found
        .sources
        .iter()
        .map(|source| source.address.as_str())
        .collect();
    assert_eq!(shown, expected);
    assert_eq!(found.sources[0].name, "shop");
    let home = found.sources[0].namespace.as_ref();
    assert_eq!(home.map(Namespace::as_str), Some("shop"));
}

#[tokio::test]
async fn sources_outside_the_wanted_namespaces_take_no_room_from_the_others() {
    let homes = ["bank", "bank", "shop"];
    let cluster = Cluster::start(move |_| {
        let items = homes.map(|home| {
            let spec = json!({ "url": "https://charts.example.com" });
            let mut source = object(home, &spec, &json!({}));
            source["metadata"]["namespace"] = json!(home);
            source
        });
        Reply::Json(200, json!({ "items": items }))
    });
    let shop = Scope::Named([Namespace::parse("shop").unwrap()].into());

    let found = cluster
        .client()
        .flux_sources(&REPOSITORIES, &Scope::All, &shop, 1)
        .await
        .unwrap();

    let names: Vec<&str> = found.sources.iter().map(|one| one.name.as_str()).collect();
    assert_eq!((names, found.cut), (vec!["shop"], false));
}
