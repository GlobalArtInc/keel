use serde_json::{Value, json};

use super::server::{Cluster, Reply};
use crate::account::{self, CustomKind};
use crate::discovery::{Discovery, Found, Served};
use crate::error::Error;

const VERBS: [&str; 4] = ["create", "get", "list", "watch"];

fn served(group: &str, plural: &str, kind: &str, versions: &[&str], namespaced: bool) -> Served {
    Served {
        group: group.to_owned(),
        plural: plural.to_owned(),
        kind: kind.to_owned(),
        versions: versions.iter().map(|text| (*text).to_owned()).collect(),
        namespaced,
    }
}

fn summed(plural: &str, kind: &str, scope: &str, verbs: &[&str]) -> Value {
    json!({
        "resource": plural,
        "responseKind": { "group": "", "version": "", "kind": kind },
        "scope": scope,
        "verbs": verbs,
        "subresources": [{ "subresource": "status", "verbs": ["get"] }],
    })
}

fn summary(items: &Value) -> Value {
    json!({ "kind": "APIGroupDiscoveryList", "apiVersion": "apidiscovery.k8s.io/v2", "items": items })
}

#[tokio::test]
async fn one_answer_names_all_the_kinds_that_can_be_read_and_the_groups_that_are_silent() {
    let backups = || summed("backups", "Backup", "Namespaced", &VERBS);
    let items = json!([
        { "metadata": { "name": "example.com", "creationTimestamp": null }, "versions": [
            { "version": "v2", "freshness": "Current", "resources": [
                backups(),
                summed("vaults", "Vault", "Cluster", &VERBS),
                summed("reviews", "Review", "Cluster", &["create"]),
                summed("probes", "Probe", "Cluster", &["get"]),
                summed("back/ups", "Backup", "Namespaced", &VERBS),
                summed("traps", "Tr\u{1b}ap", "Namespaced", &VERBS),
                { "resource": "nothing" },
            ] },
            { "version": "v1", "freshness": "Current", "resources": [backups()] },
            { "version": "../v0", "freshness": "Current", "resources": [backups()] },
        ] },
        { "metadata": { "name": "apps" }, "versions": [
            { "version": "v1", "resources": [summed("deployments", "Deployment", "Namespaced", &VERBS)] },
        ] },
        { "metadata": { "name": "late.example.com" }, "versions": [
            { "version": "v1", "freshness": "Stale" },
        ] },
        { "metadata": { "name": "stale.example.com" }, "versions": [
            { "version": "v1", "freshness": "Stale", "resources": [backups()] },
        ] },
        { "metadata": { "name": "metrics.k8s.io" }, "versions": [
            { "version": "v1beta1", "freshness": "Stale", "resources": null },
        ] },
        { "metadata": { "name": "Not A Group" }, "versions": [
            { "version": "v1", "resources": [backups()] },
        ] },
        { "metadata": { "name": "" }, "versions": [
            { "version": "v1", "resources": [summed("secrets", "Secret", "Namespaced", &VERBS)] },
        ] },
        {},
    ]);
    let cluster = Cluster::start(move |_| Reply::Json(200, summary(&items)));
    let Discovery::Known(found) = cluster.client().discovery().await.unwrap() else {
        panic!("the kinds of the cluster are in the answer");
    };
    let silent = ["late.example.com", "metrics.k8s.io", "stale.example.com"];
    let expected = Found {
        resources: vec![
            served("apps", "deployments", "Deployment", &["v1"], true),
            served("example.com", "backups", "Backup", &["v2", "v1"], true),
            served("example.com", "vaults", "Vault", &["v2"], false),
            served("stale.example.com", "backups", "Backup", &["v1"], true),
        ],
        silent: silent.map(str::to_owned).into(),
    };
    assert_eq!(found, expected);
    let custom = account::custom(&found);
    let kinds = [
        ("example.com", "backups"),
        ("example.com", "vaults"),
        ("stale.example.com", "backups"),
    ];
    assert_eq!(
        custom.kinds,
        kinds.map(|(group, plural)| CustomKind::new(group, plural).unwrap())
    );
    assert_eq!(custom.silent, ["late.example.com", "stale.example.com"]);
    let seen = cluster.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].target, "/apis");
    assert_eq!(
        seen[0].header("accept"),
        Some(
            "application/json;g=apidiscovery.k8s.io;v=v2;as=APIGroupDiscoveryList,application/json"
        )
    );
}

#[tokio::test]
async fn an_answer_without_the_kinds_is_never_a_cluster_that_has_none() {
    let groups = json!([{ "name": "example.com", "versions": [{ "version": "v1" }] }]);
    let broken = || Err(Error::broken("the answer is not the list of the groups"));
    let refused = Err(Error::Unauthorized {
        text: "no".to_owned(),
    });
    for (status, body, expected) in [
        (
            200,
            json!({ "kind": "APIGroupList", "groups": groups }),
            Ok(Discovery::Unknown),
        ),
        (200, summary(&Value::Null), broken()),
        (200, summary(&json!([])), broken()),
        (200, json!({ "kind": "Status" }), broken()),
        (401, json!({ "message": "no" }), refused),
    ] {
        let cluster = Cluster::start(move |_| Reply::Json(status, body.clone()));
        assert_eq!(cluster.client().discovery().await, expected);
        assert_eq!(cluster.seen().len(), 1);
    }
}
