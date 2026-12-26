use serde_json::{Value, json};

use super::server::{Cluster, Reply};
use crate::account::{self, CustomKind};
use crate::discovery::{Discovery, Served};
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
        { "metadata": { "name": "metrics.example.com" }, "versions": [
            { "version": "v1", "freshness": "Stale" },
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
    let found = cluster.client().discovery().await.unwrap();
    let expected = Discovery {
        resources: vec![
            served("apps", "deployments", "Deployment", &["v1"], true),
            served("example.com", "backups", "Backup", &["v2", "v1"], true),
            served("example.com", "vaults", "Vault", &["v2"], false),
        ],
        silent: vec!["metrics.example.com".to_owned()],
    };
    assert_eq!(found, expected);
    assert_eq!(
        account::custom(&found),
        ["backups", "vaults"].map(|plural| CustomKind::new("example.com", plural).unwrap())
    );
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
async fn without_the_one_answer_the_groups_are_asked_and_a_silent_one_costs_only_itself() {
    let listed = |resources: Value| {
        Reply::Json(
            200,
            json!({ "kind": "APIResourceList", "groupVersion": "any", "resources": resources }),
        )
    };
    let backup = |name: &str| json!({ "name": name, "singularName": "", "namespaced": true, "kind": "Backup", "verbs": VERBS });
    let group = |name: &str, versions: &[&str]| {
        let versions: Vec<Value> = versions
            .iter()
            .map(|version| json!({ "groupVersion": format!("{name}/{version}"), "version": version }))
            .collect();
        json!({ "name": name, "versions": versions, "preferredVersion": versions[0] })
    };
    let groups = json!([
        group("down.example.com", &["v1"]),
        group("empty.example.com", &["v1"]),
        group("example.com", &["v2", "v1"]),
        group("foreign.example.com", &["v1"]),
        group("hanging.example.com", &["v1"]),
    ]);
    let cluster = Cluster::start(move |seen| match seen.target.as_str() {
        "/apis" => Reply::Json(200, json!({ "kind": "APIGroupList", "groups": groups })),
        "/apis/empty.example.com/v1" => listed(Value::Null),
        "/apis/example.com/v2" => listed(json!([backup("backups"), backup("backups/status")])),
        "/apis/example.com/v1" => listed(json!([backup("backups"), backup("copies")])),
        "/apis/foreign.example.com/v1" => Reply::Json(200, json!({ "kind": "Status" })),
        "/apis/hanging.example.com/v1" => Reply::Hold(Vec::new()),
        _ => Reply::Json(503, json!({ "message": "the server is down" })),
    });
    let found = cluster.hasty_client().discovery().await.unwrap();
    let silent = ["down", "foreign", "hanging"].map(|name| format!("{name}.example.com"));
    let expected = Discovery {
        resources: vec![
            served("example.com", "backups", "Backup", &["v2", "v1"], true),
            served("example.com", "copies", "Backup", &["v1"], true),
        ],
        silent: silent.into(),
    };
    assert_eq!(found, expected);
}

#[tokio::test]
async fn an_answer_that_is_not_the_list_or_is_too_long_is_an_error() {
    let long = |count: usize| {
        let groups = vec![json!({ "name": "a.example" }); count];
        json!({ "kind": "APIGroupList", "groups": groups })
    };
    let versions = vec![json!({ "version": "v1" }); 2001];
    let many = json!([{ "metadata": { "name": "example.com" }, "versions": versions }]);
    for (status, body, expected) in [
        (200, long(1000), None),
        (200, long(1001), Some(Error::TooLarge)),
        (200, summary(&many), Some(Error::TooLarge)),
        (
            200,
            json!({ "kind": "Status", "groups": [] }),
            Some(Error::broken("the answer is not the list of the groups")),
        ),
        (
            401,
            json!({ "message": "no" }),
            Some(Error::Unauthorized {
                text: "no".to_owned(),
            }),
        ),
    ] {
        let cluster = Cluster::start(move |_| Reply::Json(status, body.clone()));
        assert_eq!(cluster.client().discovery().await.err(), expected);
    }
}
