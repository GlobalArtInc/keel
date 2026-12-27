use keel::prelude::*;
use keel_testkit::tokio;

use crate::fake::{Answer, Fake, Seen};
use crate::objects::{list, paths, rows, searched, words};
use crate::support::{PRODUCTION, attach, names, seeded};

const SERVICES: &str = "kube.service.list";
const LISTED: &str = "/api/v1/services";
const SLICES: &str = "/apis/discovery.k8s.io/v1/endpointslices";

fn service(name: &str, spec: Value) -> Value {
    json!({ "metadata": { "name": name, "namespace": "shop", "uid": name }, "spec": spec })
}

fn office(seen: &Seen) -> Answer {
    let chosen = json!({ "app": "shop" });
    let list = |items: Value| Answer::Json(200, json!({ "items": items }));
    match seen.path.as_str() {
        LISTED => {
            let mut gateway = service(
                "gateway",
                json!({ "type": "LoadBalancer", "clusterIP": "10.0.0.7", "selector": chosen, "ports": [
                    { "port": 80, "targetPort": 80, "nodePort": 31234 }, { "port": 443, "targetPort": "https" },
                ] }),
            );
            gateway["status"] =
                json!({ "loadBalancer": { "ingress": [{ "ip": "203.0.113.84" }] } });
            list(json!([
                gateway,
                service(
                    "api",
                    json!({ "type": "ClusterIP", "clusterIP": "10.0.0.8", "selector": chosen,
                                       "ports": [{ "port": 80, "targetPort": 3000 }] })
                ),
                service(
                    "away",
                    json!({ "type": "ExternalName", "externalName": "db.example.com" })
                ),
                service(
                    "by-hand",
                    json!({ "type": "ClusterIP", "clusterIP": "10.0.0.9" })
                ),
                service(
                    "by-nobody",
                    json!({ "type": "ClusterIP", "clusterIP": "10.0.0.5" })
                ),
                service(
                    "db",
                    json!({ "type": "ClusterIP", "clusterIP": "None", "selector": chosen,
                                      "ports": [{ "port": 53, "protocol": "UDP" }] })
                ),
                service(
                    "old",
                    json!({ "type": "ClusterIP", "clusterIP": "10.0.0.6", "selector": chosen })
                ),
            ]))
        }
        SLICES => {
            let slice = |service: &str, pods: &[(&str, bool)]| {
                let ends: Vec<Value> = pods
                    .iter()
                    .map(|(name, ready)| json!({ "conditions": { "ready": ready }, "targetRef": { "kind": "Pod", "name": name } }))
                    .collect();
                json!({ "metadata": { "name": service, "namespace": "shop", "labels": { "kubernetes.io/service-name": service } },
                        "endpoints": ends })
            };
            list(json!([
                slice("gateway", &[("a", true), ("b", true)]),
                slice("api", &[("a", true), ("c", false), ("d", false)]),
                slice("db", &[("e", true)]),
                { "metadata": { "name": "by-hand", "namespace": "shop",
                                "labels": { "kubernetes.io/service-name": "by-hand" } },
                  "endpoints": [{ "addresses": ["192.0.2.3"] }, { "addresses": ["192.0.2.4"] }] },
            ]))
        }
        _ => Answer::Json(404, json!({})),
    }
}

#[tokio::test]
async fn services_tell_no_pods_from_pods_that_are_not_theirs_to_have() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    let said = |key: &str, ready: u64, total: u64| {
        words(&harness, key, &json!({ "ready": ready, "total": total }))
    };

    let page = list(&harness, SERVICES, json!({})).await;
    let shown = |row: &Value| -> Value {
        ["name", "type", "address", "ports", "pods", "podsText"]
            .iter()
            .map(|key| row[*key].clone())
            .collect()
    };
    let shown: Vec<Value> = rows(&page).iter().map(shown).collect();
    let partial = said("kube.service.count.partial", 1, 3);
    let one = said("kube.service.count.one", 1, 1);
    let many = said("kube.service.count.many", 2, 2);
    let addresses = said("kube.service.addresses.many", 2, 2);
    assert_eq!(
        json!(shown),
        json!([
            [
                "api",
                "ClusterIP",
                "10.0.0.8",
                "80 → 3000",
                "partial",
                partial
            ],
            ["away", "ExternalName", "db.example.com", null, null, null],
            ["by-hand", "ClusterIP", "10.0.0.9", null, "ready", addresses],
            ["by-nobody", "ClusterIP", "10.0.0.5", null, null, null],
            ["db", "ClusterIP", "None", "53/UDP", "ready", one],
            [
                "gateway",
                "LoadBalancer",
                "203.0.113.84",
                "80:31234, 443 → https",
                "ready",
                many
            ],
            ["old", "ClusterIP", "10.0.0.6", null, "none", null],
        ])
    );
    assert!(rows(&page)[0].get("byAddress").is_none());
    assert_eq!(
        rows(&page)[0]["object"],
        json!(format!("{PRODUCTION}/service/shop/api"))
    );
    let sort = json!({ "sort": { "key": "pods", "dir": "asc" } });
    let sorted = list(&harness, SERVICES, sort).await;
    assert_eq!(names(&rows(&sorted)[..1]), ["old"]);
    for (lang, search, expected) in [
        ("en", "no pods", "old"),
        ("en", "not all ready", "api"),
        ("en", "1 of 3", "api"),
        ("en", "2 addresses", "by-hand"),
        ("ru", "подов: 2", "gateway"),
        ("en", "loadbalancer", "gateway"),
    ] {
        let found = searched(&harness, lang, SERVICES, search).await;
        assert_eq!(found, [expected], "{lang} {search}");
    }
    assert_eq!(paths(&fake), [LISTED, SLICES]);
    harness.finish().await;
}

#[tokio::test]
async fn services_are_listed_when_the_pods_behind_them_may_not_be_read() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        LISTED => office(seen),
        _ => Answer::Json(403, json!({})),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let page = list(&harness, SERVICES, json!({})).await;
    assert_eq!((rows(&page).len(), &page["notes"]), (7, &Value::Null));
    assert!(rows(&page).iter().all(|row| row["pods"].is_null()));
    harness.finish().await;
}
