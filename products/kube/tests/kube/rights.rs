use std::collections::BTreeSet;

use keel::prelude::*;
use keel_testkit::{Harness, Who, tokio};

use crate::connect::{GET, at, connected, refused, rows_of, stored, told, with, without};
use crate::edit::audited;
use crate::fake::{Answer, CHANGED, Fake, Seen, TOKEN, packed, well};
use crate::reads::{only, reading};
use crate::support::{PRODUCTION, attach, data, execute, journal};

const RIGHTS: &str = "kube.cluster.rights";
const MANIFEST: &str = "kube.cluster.manifest";
const EDIT: &str = "kube.cluster.edit";
const GROUPS: &str = "/apis";
const APPLY: &str = "kubectl apply -f keel-access.yaml";
const CLEANUP: &str = "kubectl delete clusterrolebindings.rbac.authorization.k8s.io,\
rolebindings.rbac.authorization.k8s.io,clusterroles.rbac.authorization.k8s.io,\
roles.rbac.authorization.k8s.io --all-namespaces -l app.kubernetes.io/managed-by=keelkube";
const CUSTOM_RULE: &str = "- apiGroups:
  - example.com
  resources:
  - backups
  - vaults
  verbs:
  - get
  - list
  - watch
";

pub(crate) fn group(name: &str, freshness: &str, plurals: &[&str]) -> Value {
    let resources: Vec<Value> = plurals
        .iter()
        .map(|plural| {
            json!({
                "resource": plural,
                "responseKind": { "kind": "Thing" },
                "scope": "Namespaced",
                "verbs": ["get", "list", "watch"],
            })
        })
        .collect();
    json!({
        "metadata": { "name": name },
        "versions": [{ "version": "v1", "freshness": freshness, "resources": resources }],
    })
}

fn served(late: &str) -> Answer {
    Answer::Json(
        200,
        json!({
            "kind": "APIGroupDiscoveryList",
            "items": [
                group("", "Current", &["secrets", "pods"]),
                group("apps", "Current", &["deployments", "surprises"]),
                group("events.k8s.io", "Current", &["events"]),
                group("example.com", "Current", &["backups", "secrets", "vaults"]),
                group("late.example.com", late, &[]),
            ],
        }),
    )
}

fn telling(seen: &Seen) -> Answer {
    if seen.path == GROUPS {
        served("Current")
    } else {
        well(seen)
    }
}

fn asked(fake: &Fake) -> usize {
    fake.seen()
        .iter()
        .filter(|seen| seen.path == GROUPS)
        .count()
}

async fn bare(harness: &Harness, wanted: Value) -> String {
    let drawn = harness.call(Who::Admin, MANIFEST, wanted).await;
    data(&drawn)["manifest"]
        .as_str()
        .expect("a manifest")
        .to_owned()
}

async fn rights(harness: &Harness) -> Value {
    let params = json!({ "cluster": PRODUCTION });
    let answer = harness.call(Who::Admin, RIGHTS, params).await;
    data(&answer).clone()
}

fn edited(server: &str, access: &str) -> Value {
    json!({
        "id": PRODUCTION,
        "name": "production",
        "server": server,
        "access": access,
        "scope": "all",
        "secrets": false,
    })
}

#[tokio::test]
async fn the_manifest_of_a_connected_cluster_names_its_own_kinds_and_nothing_of_kubernetes() {
    let fake = Fake::start(telling);
    let harness = connected(&fake).await;
    attach(&harness, &fake, "work", r#"["shop"]"#).await;
    for secrets in [false, true] {
        execute(
            &harness,
            &format!("UPDATE kube_cluster SET secrets = {secrets}"),
        )
        .await;
        let wanted = json!({ "access": "work", "namespaces": ["shop"], "secrets": secrets });
        let bare = bare(&harness, wanted).await;

        let answer = rights(&harness).await;

        assert_eq!(answer["own"], json!(true));
        assert_eq!(answer["customKnown"], json!(true));
        assert_eq!(answer["applyCommand"], json!(APPLY));
        let manifest = answer["manifest"].as_str().expect("a manifest");
        assert_eq!(manifest.matches(CUSTOM_RULE).count(), 2, "{manifest}");
        assert_eq!(manifest.replace(CUSTOM_RULE, ""), bare);
        assert_eq!(manifest.contains("- secrets\n"), secrets, "{manifest}");
    }
    let whole = rights(&harness).await["manifest"].clone();
    reading(&harness, &only(&["blog"])).await;
    assert_eq!(rights(&harness).await["manifest"], whole);
    let before = asked(&fake);
    attach(&harness, &fake, "full", "null").await;
    let bare = bare(&harness, json!({ "access": "full", "secrets": true })).await;
    let answer = rights(&harness).await;
    assert_eq!(answer["customKnown"], json!(true));
    assert_eq!(answer["manifest"], json!(bare));
    assert_eq!(asked(&fake), before);
    assert!(journal().iter().all(|event| event.function != RIGHTS));
    harness.finish().await;
}

#[tokio::test]
async fn a_cluster_that_does_not_name_its_kinds_still_gives_the_command() {
    let former = Fake::start(|_| {
        let groups = json!([{ "name": "example.com" }]);
        Answer::Json(200, json!({ "kind": "APIGroupList", "groups": groups }))
    });
    let stale = Fake::start(|_| served("Stale"));
    let refusing = Fake::start(|_| Answer::Json(403, json!({ "message": "no" })));
    let torn = Fake::start(|_| Answer::Torn);
    let silent = Fake::start(|_| Answer::Hold);
    let harness = connected(&former).await;
    let bare = bare(&harness, json!({ "access": "view" })).await;
    let expected = json!({
        "name": "production",
        "own": true,
        "manifest": bare,
        "applyCommand": APPLY,
        "cleanupCommand": CLEANUP,
        "customKnown": false,
    });
    for (name, fake) in [
        ("former", &former),
        ("stale", &stale),
        ("refusing", &refusing),
        ("torn", &torn),
        ("silent", &silent),
    ] {
        attach(&harness, fake, "view", "null").await;
        assert_eq!(rights(&harness).await, expected, "{name}");
        assert_eq!(asked(fake), 1, "{name}");
    }
    execute(&harness, "UPDATE kube_cluster SET credential_sealed = NULL").await;
    assert_eq!(rights(&harness).await, expected);
    harness.finish().await;
}

#[tokio::test]
async fn an_account_that_is_not_of_keel_gets_no_command_and_an_unknown_cluster_is_refused() {
    let fake = Fake::start(telling);
    let harness = connected(&fake).await;
    attach(&harness, &fake, "work", "null").await;
    execute(&harness, "UPDATE kube_cluster SET own_account = false").await;
    assert_eq!(
        rights(&harness).await,
        json!({ "name": "production", "own": false, "manifest": null, "applyCommand": null,
                "cleanupCommand": null, "customKnown": false })
    );
    assert!(fake.seen().is_empty());

    for unknown in ["00000000000000000000000009", "' OR true --"] {
        let mut refusals = Vec::new();
        for (function, params) in [
            (RIGHTS, json!({ "cluster": unknown })),
            (GET, json!({ "id": unknown })),
        ] {
            let reply = harness.call(Who::Admin, function, params).await;
            let error = reply.error().expect("a refusal");
            refusals.push((error.code, error.key.clone()));
        }
        assert_eq!(refusals[0], refusals[1]);
    }
    let guarded = |name: &str| {
        let function = harness.registry().function(name).expect("the function");
        function.def().access().clone()
    };
    assert_eq!(guarded(RIGHTS), guarded(MANIFEST));
    harness.finish().await;
}

#[tokio::test]
async fn a_missing_right_to_change_one_kind_is_told_and_leaves_the_cluster_as_it_is() {
    let answering = |denied: &'static str| {
        Fake::start(move |seen| {
            let asked = &seen.body["spec"]["resourceAttributes"];
            if asked.is_null() {
                return well(seen);
            }
            let allowed = asked["resource"] != denied || asked["verb"] != "update";
            Answer::Json(201, json!({ "status": { "allowed": allowed } }))
        })
    };
    let whole = answering("nothing");
    let harness = connected(&whole).await;
    let refusals = CHANGED.map(|(_, resource)| (answering(resource), resource));
    for (fake, denied) in [(whole, "nothing")].into_iter().chain(refusals) {
        let verdict = if denied == "nothing" { "yes" } else { "no" };
        attach(&harness, &fake, "work", "null").await;
        let rows = stored(&harness).await;
        let params = without(edited(&fake.address, "work"), "name");

        let checked = harness
            .call(Who::Admin, "kube.cluster.edit.check", params)
            .await;

        let checked = data(&checked);
        let reason = (verdict == "no").then_some("kube.cluster.error.right");
        let lines = rows_of(checked);
        assert_eq!(lines[0], json!(["answers", null, "yes", null]));
        assert_eq!(lines[2], json!(["change", null, verdict, reason]));
        assert_eq!(checked["found"]["workloads"], json!(2));
        assert_eq!(stored(&harness).await, rows);
        let reviewed: BTreeSet<String> = fake
            .seen()
            .iter()
            .map(|seen| &seen.body["spec"]["resourceAttributes"])
            .filter(|asked| !asked.is_null())
            .map(|asked| format!("{} {} {}", asked["verb"], asked["group"], asked["resource"]))
            .collect();
        let asked_of = if denied == "deployments" {
            1
        } else {
            CHANGED.len()
        };
        let expected: BTreeSet<String> = CHANGED
            .iter()
            .take(asked_of)
            .flat_map(|(group, resource)| {
                ["patch", "update"].map(|verb| format!("{verb:?} {group:?} {resource:?}"))
            })
            .collect();
        assert_eq!(reviewed, expected);
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_other_kinds_are_asked_only_where_workloads_may_be_changed() {
    let fake = Fake::start(|seen| {
        let asked = &seen.body["spec"]["resourceAttributes"];
        if asked["resource"] == "services" {
            Answer::Json(504, json!({ "message": "late" }))
        } else {
            well(seen)
        }
    });
    let harness = connected(&fake).await;
    attach(&harness, &fake, "work", r#"["blog", "shop"]"#).await;
    let params = with(
        without(edited(&fake.address, "work"), "name"),
        json!({ "scope": "named", "namespaces": ["blog", "shop"] }),
    );

    let checked = harness
        .call(Who::Admin, "kube.cluster.edit.check", params)
        .await;

    let late = "kube.cluster.error.timeout";
    assert_eq!(
        rows_of(data(&checked))[2..4],
        [
            json!(["change", "blog", "no", "kube.cluster.error.right"]),
            json!(["change", "shop", "unknown", late]),
        ]
    );
    let blog: BTreeSet<String> = fake
        .seen()
        .iter()
        .map(|seen| &seen.body["spec"]["resourceAttributes"])
        .filter(|asked| asked["namespace"] == "blog")
        .map(|asked| asked["resource"].to_string())
        .collect();
    assert_eq!(blog, BTreeSet::from([r#""deployments""#.to_owned()]));
    harness.finish().await;
}

#[tokio::test]
async fn the_switch_of_the_terminal_gives_a_new_command_both_ways_and_is_off_when_left_out() {
    let fake = Fake::start(telling);
    let harness = connected(&fake).await;
    attach(&harness, &fake, "view", r#"["shop"]"#).await;
    let wanted = |switch: Value| {
        let place = json!({ "scope": "named", "namespaces": ["shop"] });
        with(with(edited(&fake.address, "view"), place), switch)
    };
    for (switch, is_on) in [
        (json!({ "terminal": true }), true),
        (json!({ "terminal": false }), false),
        (json!({ "terminal": true }), true),
        (json!({}), false),
    ] {
        let params = wanted(switch);
        let changed = harness.call(Who::Admin, EDIT, params.clone()).await;
        let changed = data(&changed);
        assert_eq!(changed["terminal"], json!(is_on));
        assert_eq!(changed["applyCommand"], json!(APPLY));
        let (_, command) = told(changed).expect("a command");
        assert_eq!(command, CLEANUP);
        let manifest = changed["manifest"].as_str().expect("a manifest");
        assert_eq!(manifest.contains("- pods/exec\n"), is_on, "{manifest}");
        assert_eq!(rights(&harness).await["manifest"], changed["manifest"]);

        let same = harness.call(Who::Admin, EDIT, params).await;
        assert_eq!(data(&same)["manifest"], Value::Null);
        assert_eq!(told(data(&same)), None);
    }
    let event = audited(&fake.address).await;
    assert_eq!(event.params["changed"], json!(["terminal"]));

    let params = without(wanted(json!({ "terminal": true })), "name");
    let checked = harness
        .call(Who::Admin, "kube.cluster.edit.check", params)
        .await;
    let missing = json!(["terminal", null, "no", "kube.cluster.error.right"]);
    assert_eq!(rows_of(data(&checked))[4], missing);
    let asked: BTreeSet<String> = fake
        .seen()
        .iter()
        .map(|seen| &seen.body["spec"]["resourceAttributes"])
        .filter(|asked| asked["subresource"] == "exec")
        .map(|asked| {
            format!(
                "{} {} {}",
                asked["verb"], asked["resource"], asked["namespace"]
            )
        })
        .collect();
    let expected = ["create", "get"].map(|verb| format!("{verb:?} \"pods\" \"shop\""));
    assert_eq!(asked, BTreeSet::from(expected));
    harness.finish().await;
}

#[tokio::test]
async fn an_edit_with_another_level_keeps_the_own_kinds_of_the_cluster_it_leads_to() {
    let first = Fake::start(telling);
    let names = ["127.0.0.1", "kubernetes.default.svc"];
    let second = Fake::under(&first.authority, &names, telling);
    let former = Fake::under(&first.authority, &names, well);
    let harness = connected(&first).await;
    attach(&harness, &first, "view", "null").await;

    let same = harness
        .call(Who::Admin, EDIT, edited(&first.address, "view"))
        .await;
    let same = data(&same);
    assert_eq!(same["manifest"], Value::Null);
    assert_eq!(same["customKnown"], Value::Null);
    assert!(first.seen().is_empty());

    for (fake, access, known) in [
        (&first, "work", true),
        (&second, "view", true),
        (&former, "work", false),
    ] {
        let changed = harness
            .call(Who::Admin, EDIT, edited(&fake.address, access))
            .await;
        let changed = data(&changed);
        assert_eq!(changed["customKnown"], json!(known), "{access}");
        let manifest = changed["manifest"].as_str().expect("a manifest");
        assert_eq!(manifest.contains(CUSTOM_RULE), known, "{manifest}");
        let bare = bare(&harness, json!({ "access": access })).await;
        assert_eq!(manifest.replace(CUSTOM_RULE, ""), bare);
        assert_eq!(asked(fake), 1);
    }
    assert_eq!(asked(&first), 1);

    let whole = with(
        edited(&former.address, "full"),
        json!({ "key": "new", "way": "account", "answer": former.authority.pasted() }),
    );
    let whole = harness.call(Who::Admin, EDIT, whole).await;
    let manifest = &data(&whole)["manifest"];
    assert_eq!(data(&whole)["customKnown"], json!(true));
    assert_eq!(asked(&former), 1);
    let event = journal()
        .into_iter()
        .find(|event| {
            let result = event.result.as_ref();
            result.is_some_and(|result| manifest.is_string() && result["manifest"] == *manifest)
        })
        .expect("the audit holds the manifest");
    let event = format!("{event:?}");
    for secret in [TOKEN, &packed(TOKEN), "BEGIN CERTIFICATE"] {
        assert!(!event.contains(secret), "{event}");
    }

    let injected = with(
        edited(&former.address, "view"),
        json!({ "drawn": { "manifest": "kind: Pod", "customKnown": true } }),
    );
    assert_eq!(
        refused(&harness, EDIT, injected).await,
        at("drawn", "field")
    );
    harness.finish().await;
}
