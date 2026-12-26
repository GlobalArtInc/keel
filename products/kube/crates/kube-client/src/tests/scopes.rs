use serde_json::{Value, json};

use super::server::{Cluster, Reply, Seen};
use crate::address::{Namespace, ObjectKind, Scope};
use crate::error::Error;
use crate::model::Kind;
use crate::table::{Table, TableQuery};

const PODS: ObjectKind = ObjectKind::new("", "v1", "pods", "Pod", true);
const QUERY: TableQuery<'static> = TableQuery {
    rows: 20,
    labels: &[],
};

fn namespace(name: &str) -> Namespace {
    Namespace::parse(name).unwrap()
}

fn named(names: &[&str]) -> Scope {
    Scope::Named(names.iter().map(|name| namespace(name)).collect())
}

fn except(names: &[&str]) -> Scope {
    Scope::Except(names.iter().map(|name| namespace(name)).collect())
}

fn pod(home: &str) -> Value {
    json!({ "cells": ["web"], "object": { "metadata": { "name": "web", "namespace": home } } })
}

fn pods(homes: &[&str], next: &str) -> Reply {
    let rows: Vec<Value> = homes.iter().map(|home| pod(home)).collect();
    Reply::Json(
        200,
        json!({
            "kind": "Table", "metadata": { "continue": next },
            "columnDefinitions": [{ "name": "Name" }], "rows": rows,
        }),
    )
}

fn refused(status: u16) -> Reply {
    Reply::Json(status, json!({ "message": "no" }))
}

fn homes(table: &Table) -> Vec<&str> {
    let homes = table.rows.iter().filter_map(|row| row.namespace.as_ref());
    homes.map(Namespace::as_str).collect()
}

fn fields(seen: &Seen) -> Option<&str> {
    let (_, query) = seen.target.split_once('?')?;
    query
        .split('&')
        .find_map(|part| part.strip_prefix("fieldSelector="))
}

fn place(seen: &Seen) -> &str {
    let path = seen.target.split('?').next().unwrap();
    path.strip_prefix("/api/v1/namespaces/")
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default()
}

#[test]
fn two_scopes_meet_only_where_both_of_them_reach() {
    for (one, other, expected) in [
        (Scope::All, Scope::All, Scope::All),
        (Scope::All, named(&["shop"]), named(&["shop"])),
        (Scope::All, except(&["bank"]), except(&["bank"])),
        (
            named(&["bank", "shop"]),
            named(&["blog", "shop"]),
            named(&["shop"]),
        ),
        (
            named(&["bank", "shop"]),
            except(&["bank"]),
            named(&["shop"]),
        ),
        (named(&["bank"]), except(&["bank"]), named(&[])),
        (
            except(&["bank"]),
            except(&["blog"]),
            except(&["bank", "blog"]),
        ),
    ] {
        let both = one.clone().common(other.clone());
        assert_eq!(both, expected, "{one:?} {other:?}");
        assert_eq!(other.clone().common(one.clone()), both);
        for name in ["bank", "blog", "shop", "new"] {
            let name = namespace(name);
            let covered = one.covers(&name) && other.covers(&name);
            assert_eq!(both.covers(&name), covered, "{one:?} {other:?} {name}");
        }
    }
    assert_eq!(
        [Scope::All, named(&["shop"]), except(&["bank"])].map(|scope| scope.keeps(None)),
        [true, false, false]
    );
    let empty = [named(&[]), named(&["shop"]), except(&["bank"]), Scope::All];
    assert_eq!(
        empty.map(|scope| scope.is_empty()),
        [true, false, false, false]
    );
}

#[tokio::test]
async fn hidden_namespaces_are_left_out_here_whatever_the_cluster_does_with_the_selector() {
    let hidden = except(&["bank", "blog"]);
    let asked = "metadata.namespace%21%3Dbank%2Cmetadata.namespace%21%3Dblog";
    for status in [200, 400, 422] {
        let cluster = Cluster::start(move |seen| {
            if fields(seen).is_some() && status != 200 {
                return refused(status);
            }
            if seen.target.contains("continue=") {
                pods(&["blog", "front"], "")
            } else {
                pods(&["bank", "shop", "Not a name"], "more")
            }
        });
        let found = cluster.client().table(&PODS, &hidden, QUERY).await.unwrap();
        assert_eq!(homes(&found), ["shop", "front"], "{status}");
        assert_eq!(found.rows.len(), 2);
        let sent: Vec<Option<String>> = cluster
            .seen()
            .iter()
            .map(|seen| fields(seen).map(str::to_owned))
            .collect();
        let chosen = Some(asked.to_owned());
        let expected = if status == 200 {
            vec![chosen.clone(), chosen]
        } else {
            vec![chosen, None, None]
        };
        assert_eq!(sent, expected);
    }
    let silent = Cluster::start(|_| refused(500));
    assert!(
        silent
            .client()
            .table(&PODS, &hidden, QUERY)
            .await
            .is_err_and(|error| error.status() == Some(500))
    );
    assert_eq!(silent.seen().len(), 1);
}

#[tokio::test]
async fn more_hidden_namespaces_than_fit_into_a_selector_are_left_out_without_it() {
    for (count, is_chosen) in [(50, true), (51, false)] {
        let names: Vec<String> = (0..count).map(|place| format!("n{place}")).collect();
        let hidden = except(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let cluster = Cluster::start(|_| pods(&["n0", "shop"], ""));
        let found = cluster.client().table(&PODS, &hidden, QUERY).await.unwrap();
        assert_eq!(homes(&found), ["shop"]);
        assert_eq!(fields(&cluster.seen()[0]).is_some(), is_chosen, "{count}");
    }
}

#[tokio::test]
async fn an_own_selector_stays_beside_the_hidden_namespaces() {
    let cluster = Cluster::start(|_| {
        let pod = |home: &str| json!({ "metadata": { "name": "web", "namespace": home } });
        Reply::Json(200, json!({ "items": [pod("bank"), pod("shop")] }))
    });
    let client = cluster.client();
    let hidden = except(&["bank"]);
    let found = client.pending_pods(&hidden, 20).await.unwrap();
    assert_eq!(found.pods.len(), 1);
    assert_eq!(
        fields(&cluster.seen()[0]),
        Some("status.phase%3DPending%2Cmetadata.namespace%21%3Dbank")
    );
}

#[tokio::test]
async fn every_kind_of_list_leaves_out_the_hidden_namespaces() {
    let cluster = Cluster::start(|seen| {
        let is_named = seen
            .header("accept")
            .is_some_and(|accept| accept.contains("as=PartialObjectMetadataList"));
        let kind = if is_named {
            "PartialObjectMetadataList"
        } else {
            "List"
        };
        let entry = |home: &str| {
            json!({
                "metadata": {
                    "name": "web", "namespace": home, "uid": "u-1",
                    "labels": { "owner": "helm", "name": "web", "version": "1" },
                },
                "involvedObject": { "kind": "Pod", "name": "web", "namespace": home },
            })
        };
        let bare = json!({ "metadata": { "name": "web" }, "involvedObject": {} });
        let items = [entry("bank"), entry("shop"), bare];
        Reply::Json(200, json!({ "kind": kind, "items": items }))
    });
    let client = cluster.client();
    let hidden = except(&["bank"]);
    let scaler = ObjectKind::new(
        "autoscaling",
        "v2",
        "horizontalpodautoscalers",
        "HorizontalPodAutoscaler",
        true,
    );
    let flux = ObjectKind::new(
        "kustomize.toolkit.fluxcd.io",
        "v1",
        "kustomizations",
        "Kustomization",
        true,
    );
    let counts = [
        client.workloads(Kind::Job, &hidden).await.unwrap().len(),
        client.releases(&hidden).await.unwrap().len(),
        client.recent_events(&hidden, &hidden).await.unwrap().len(),
        client
            .applications(&hidden)
            .await
            .unwrap()
            .map_or(0, |found| found.len()),
        client.event_list(&hidden, 20).await.unwrap().events.len(),
        client.services(&hidden, 20).await.unwrap().services.len(),
        client
            .scalers(&scaler, &hidden, 20)
            .await
            .unwrap()
            .scalers
            .len(),
        client
            .flux_objects(&flux, &hidden, 20)
            .await
            .unwrap()
            .objects
            .len(),
    ];
    assert_eq!(counts, [1; 8]);
}

#[tokio::test]
async fn a_namespace_that_is_closed_is_named_and_does_not_close_the_others() {
    let cluster = Cluster::start(|seen| match place(seen) {
        "gone" => refused(403),
        home => pods(&[home], ""),
    });
    let client = cluster.client();
    let scope = named(&["blog", "gone", "shop"]);
    let found = client.table(&PODS, &scope, QUERY).await.unwrap();
    assert_eq!(homes(&found), ["blog", "shop"]);
    assert_eq!(found.closed, [namespace("gone")]);

    let alone = client.table(&PODS, &named(&["gone"]), QUERY).await;
    assert!(matches!(alone, Err(Error::Forbidden { .. })));

    let shut = Cluster::start(|_| refused(403));
    let client = shut.client();
    for scope in [Scope::All, except(&["bank"]), scope] {
        let refused = client.table(&PODS, &scope, QUERY).await;
        assert!(matches!(refused, Err(Error::Forbidden { .. })), "{scope:?}");
    }

    let silent = Cluster::start(|seen| match place(seen) {
        "gone" => refused(500),
        home => pods(&[home], ""),
    });
    let scope = named(&["blog", "gone"]);
    let refused = silent.client().table(&PODS, &scope, QUERY).await;
    assert!(refused.is_err_and(|error| error.status() == Some(500)));
}

#[tokio::test]
async fn the_load_of_pods_and_the_ends_of_services_name_what_is_closed() {
    let cluster = Cluster::start(|seen| {
        if seen.target.contains("/namespaces/gone/") {
            return refused(403);
        }
        let item = json!({
            "metadata": { "name": "web", "namespace": "shop" },
            "spec": { "selector": { "app": "web" } },
        });
        Reply::Json(200, json!({ "items": [item] }))
    });
    let client = cluster.client();
    let scope = named(&["gone", "shop"]);
    let load = client.pod_usage(&scope).await.unwrap().unwrap();
    assert_eq!((load.pods.len(), load.closed), (1, vec![namespace("gone")]));

    let mut service = client
        .services(&scope, 20)
        .await
        .unwrap()
        .services
        .remove(0);
    let ends = client.endpoints(&scope).await.unwrap();
    assert!(ends.pods(&service).is_some());
    service.namespace = Some(namespace("gone"));
    assert_eq!(ends.pods(&service), None);

    let strict = client.workloads(Kind::Job, &scope).await;
    assert!(matches!(strict, Err(Error::Forbidden { .. })));
}
