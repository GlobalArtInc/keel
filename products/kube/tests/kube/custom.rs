use std::sync::atomic::{AtomicUsize, Ordering};

use keel::prelude::*;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::fake::{Answer, Fake, Seen};
use crate::object_yaml::key;
use crate::objects::{Quick, list, paths, row, rows, table, words};
use crate::support::{PRODUCTION, attach, data, execute, names, seeded};

const DEFINITIONS: &str = "kube.definition.list";
const CUSTOM: &str = "kube.custom.list";
const OPTIONS: &str = "kube.custom.options";
const OBJECT: &str = "kube.object.get";
const YAML: &str = "kube.object.yaml";
const GROUPS: &str = "/apis";
const SCALERS: &str = "verticalpodautoscalers.autoscaling.k8s.io";
const CHECKPOINTS: &str = "verticalpodautoscalercheckpoints.autoscaling.k8s.io";
const BACKUPS: &str = "/apis/example.com/v1/backups";
const PLANS: &str = "/apis/example.com/v1/plans";
const NIGHTLY: &str = "/apis/example.com/v1/namespaces/shop/backups/nightly";
const DEFINED: &str = "/apis/apiextensions.k8s.io/v1/customresourcedefinitions";

fn resource((plural, kind, scope): (&str, &str, &str)) -> Value {
    json!({
        "resource": plural, "responseKind": { "kind": kind }, "scope": scope,
        "verbs": ["get", "list"],
    })
}

fn group(name: &str, freshness: &str, resources: Vec<Value>) -> Value {
    json!({
        "metadata": { "name": name },
        "versions": [{ "version": "v1", "freshness": freshness, "resources": resources }],
    })
}

pub(crate) fn discovery() -> Answer {
    let own = [
        ("backups", "Backup", "Namespaced"),
        ("gone", "Gone", "Namespaced"),
        ("plans", "Plan", "Cluster"),
        ("vaults", "Secret", "Namespaced"),
    ];
    let items = [
        group("example.com", "Current", own.map(resource).to_vec()),
        group("late.example.com", "Stale", Vec::new()),
    ];
    Answer::Json(
        200,
        json!({ "kind": "APIGroupDiscoveryList", "items": items }),
    )
}

fn definition(plural: &str, group: &str, kind: &str, scope: &str) -> Value {
    json!({
        "metadata": { "name": format!("{plural}.{group}"), "uid": plural },
        "spec": {
            "group": group, "names": { "plural": plural, "kind": kind }, "scope": scope,
            "versions": [{ "name": "v1", "storage": true }, { "name": "v1beta1" }],
        },
    })
}

fn drawn(columns: Value, rows: &[Value]) -> Answer {
    Answer::Json(
        200,
        json!({ "kind": "Table", "columnDefinitions": columns, "rows": rows }),
    )
}

fn office(seen: &Seen) -> Answer {
    let backups = |places: &[&str]| {
        let columns = json!([
            { "name": "Name", "type": "string" },
            { "name": "Status", "type": "string" },
            { "name": "Key", "type": "string", "format": "password" },
            { "name": "Files", "type": "integer", "priority": 1 },
            { "name": "Kept", "type": "boolean" },
            { "name": "AGE", "type": "date" },
        ]);
        let rows: Vec<Value> = places
            .iter()
            .map(|place| {
                let cells = json!([place, "Done", "hunter2", 12, null, "3d"]);
                row(place, &format!("of-{place}"), cells)
            })
            .collect();
        drawn(columns, &rows)
    };
    match seen.path.as_str() {
        GROUPS => discovery(),
        BACKUPS => backups(&["shop", "bank", "kube-system"]),
        "/apis/example.com/v1/namespaces/shop/backups" => backups(&["shop"]),
        NIGHTLY => Answer::Json(
            200,
            json!({
                "apiVersion": "example.com/v1", "kind": "Backup",
                "metadata": { "name": "nightly", "namespace": "shop", "uid": "u-1" },
                "spec": { "keeps": 12 },
            }),
        ),
        PLANS => table(&["Name"], &[row("", "gold", json!(["gold"]))], ""),
        _ => Answer::Json(404, json!({ "message": "not found" })),
    }
}

async fn asked(harness: &Harness, kind: Value, mut params: Value) -> Reply {
    let mut scope = params["scope"].take();
    scope["cluster"] = json!(PRODUCTION);
    scope["kind"] = kind;
    params["scope"] = scope;
    harness.call(Who::Admin, CUSTOM, params).await
}

async fn page(harness: &Harness, kind: &str, params: Value) -> Value {
    data(&asked(harness, json!(kind), params).await).clone()
}

fn title(harness: &Harness, reason: &str) -> Value {
    let key = format!("kube.object.refusal.{reason}.title");
    json!(words(harness, &key, &json!({})))
}

#[tokio::test]
async fn a_name_that_is_not_an_own_kind_is_refused_before_the_cluster_is_asked() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "full", "null").await;

    for kind in [
        json!(null),
        json!(["backups.example.com"]),
        json!("secret"),
        json!("secrets."),
        json!("secrets.example.com"),
        json!("deployments.apps"),
        json!("httproutes.gateway.networking.k8s.io"),
        json!("backups.example.com/../../v1/secrets"),
        json!("backups.example%2ecom"),
        json!(format!("backups.{}", "a".repeat(246))),
    ] {
        let reply = asked(&harness, kind.clone(), json!({})).await;
        assert_eq!(key(&reply), "kube.custom.error.kind", "{kind}");
    }
    assert_eq!(paths(&fake), Vec::<String>::new());
    harness.finish().await;
}

#[tokio::test]
async fn only_a_kind_the_cluster_defines_is_read_and_a_secret_under_another_name_is_not() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let unknown = page(&harness, "gadgets.example.com", json!({})).await;
    assert_eq!(unknown["heading"], json!("gadgets.example.com"));
    assert_eq!(unknown["notice"]["title"], title(&harness, "absent"));
    let silent = page(&harness, "things.late.example.com", json!({})).await;
    let unnamed = words(&harness, "kube.custom.error.unnamed", &json!({}));
    let told = silent["notice"]["text"].as_str().expect("the words");
    assert!(told.starts_with(&unnamed), "{told}");
    let secret = asked(&harness, json!("vaults.example.com"), json!({})).await;
    assert_eq!(key(&secret), "kube.custom.error.kind");
    assert!(
        paths(&fake).iter().all(|path| path == GROUPS),
        "{:?}",
        paths(&fake)
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_list_of_an_own_kind_brings_its_columns_and_keeps_to_the_chosen_namespaces() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let kind = "backups.example.com";
    let quick = Quick::now();
    let all = page(&harness, kind, json!({})).await;
    assert_eq!(all["heading"], json!("Backup (example.com)"));
    assert_eq!(
        all["columns"],
        json!({
            "before": "createdAt",
            "items": [
                { "key": "c0", "label": "Status", "type": "text", "hidden": false },
                { "key": "c1", "label": "Files", "type": "number", "hidden": true },
                { "key": "c2", "label": "Kept", "type": "boolean", "hidden": false },
            ],
        })
    );
    assert_eq!(names(rows(&all)), ["of-bank", "of-shop"]);
    let object = format!("{PRODUCTION}/{kind}/shop/of-shop");
    assert_eq!(
        rows(&all)[1],
        json!({
            "id": format!("{object}/u-of-shop"), "object": object,
            "name": "of-shop", "namespace": "shop",
            "c0": "Done", "c1": 12, "c2": null,
            "createdAt": "2026-12-25T15:20:00Z",
        })
    );
    let hidden = words(&harness, "kube.object.system", &json!({ "count": 1 }));
    assert_eq!(all["footer"], json!(hidden));
    let found = page(&harness, kind, json!({ "search": "BANK" })).await;
    assert_eq!(names(rows(&found)), ["of-bank"]);
    let system = json!({ "scope": { "namespaces": "kube-system" } });
    let system = page(&harness, kind, system).await;
    assert_eq!(names(rows(&system)), ["of-kube-system"]);
    if !quick.is_over() {
        assert_eq!(paths(&fake), [GROUPS, BACKUPS], "one snapshot serves all");
    }

    let narrow = Fake::start(office);
    attach(&harness, &narrow, "view", r#"["shop"]"#).await;
    let both = json!({ "scope": { "namespaces": "bank,shop" } });
    let own = page(&harness, kind, both).await;
    assert_eq!(names(rows(&own)), ["of-shop"]);
    let filtered = json!({ "filters": [{ "key": "namespace", "value": "bank" }] });
    let bank = page(&harness, kind, filtered).await;
    assert_eq!(bank["notice"]["title"], title(&harness, "outside"));
    let plans = page(&harness, "plans.example.com", json!({})).await;
    assert_eq!(plans["notice"]["title"], title(&harness, "outside"));
    let read = "/apis/example.com/v1/namespaces/shop/backups";
    assert_eq!(paths(&narrow), [GROUPS, read]);

    attach(&harness, &fake, "view", "null").await;
    let chosen = json!({ "scope": { "namespaces": "shop" } });
    let plans = page(&harness, "plans.example.com", chosen).await;
    let object = format!("{PRODUCTION}/plans.example.com//gold");
    assert_eq!(rows(&plans)[0]["object"], json!(object));
    assert_eq!(rows(&plans)[0]["namespace"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn an_account_without_the_right_is_told_so_and_a_lost_kind_is_looked_for_again() {
    let denied = Fake::start(|seen| match seen.path.as_str() {
        GROUPS => discovery(),
        _ => Answer::Json(403, json!({ "message": "no" })),
    });
    let harness = seeded().await;
    attach(&harness, &denied, "view", "null").await;
    let refused = page(&harness, "backups.example.com", json!({})).await;
    let missing = json!({ "verb": "list", "resource": "backups", "group": "example.com" });
    let told = words(&harness, "kube.object.refusal.foreign.text", &missing);
    assert_eq!(refused["notice"]["text"], json!(told));
    execute(&harness, "UPDATE kube_cluster SET own_account = true").await;
    let refused = page(&harness, "backups.example.com", json!({})).await;
    assert_eq!(refused["notice"]["title"], title(&harness, "outdated"));
    let rights = &refused["notice"]["open"]["screen"];
    assert_eq!(rights, &json!("kube.cluster.rights"));

    let stage = Arc::new(AtomicUsize::new(0));
    let now = Arc::clone(&stage);
    let fake = Fake::start(
        move |seen| match (now.load(Ordering::Relaxed), seen.path.as_str()) {
            (1, GROUPS) => Answer::Json(500, json!({ "message": "later" })),
            (2, path) if path.ends_with("/gone") => {
                table(&["Name"], &[row("shop", "one", json!(["one"]))], "")
            }
            _ => office(seen),
        },
    );
    attach(&harness, &fake, "view", "null").await;
    let gone = page(&harness, "gone.example.com", json!({})).await;
    assert_eq!(gone["notice"]["title"], title(&harness, "absent"));
    stage.store(1, Ordering::Relaxed);
    let unread = page(&harness, "gone.example.com", json!({})).await;
    assert_eq!(unread["notice"]["title"], title(&harness, "silent"));
    let kept = page(&harness, "backups.example.com", json!({})).await;
    assert_eq!(names(rows(&kept)), ["of-bank", "of-shop"]);
    stage.store(2, Ordering::Relaxed);
    let back = page(&harness, "gone.example.com", json!({})).await;
    assert_eq!(names(rows(&back)), ["one"]);
    let looked = paths(&fake).iter().filter(|path| *path == GROUPS).count();
    assert_eq!(looked, 3);
    harness.finish().await;
}

#[tokio::test]
async fn an_object_of_an_own_kind_is_read_with_its_yaml_and_is_never_written() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "full", "null").await;
    let id = format!("{PRODUCTION}/backups.example.com/shop/nightly");
    let pick = json!({ "id": id });

    let page = harness.call(Who::Admin, OBJECT, pick.clone()).await;
    let page = data(&page);
    assert_eq!(
        [&page["kind"], &page["name"], &page["refusal"]],
        [&json!("Backup"), &json!("nightly"), &Value::Null]
    );
    let yaml = harness.call(Who::Admin, YAML, pick).await;
    let yaml = data(&yaml);
    let text = yaml["text"].as_str().expect("a text");
    assert!(text.contains("keeps: 12"), "{text}");

    let read = paths(&fake);
    let edit = json!({ "id": id, "version": yaml["version"], "text": text });
    let row = json!({ "ids": [format!("{id}/u-1")] });
    for (function, params) in [
        ("kube.object.yaml.check", &edit),
        ("kube.object.yaml.apply", &edit),
        ("kube.object.delete", &row),
    ] {
        let reply = harness.call(Who::Admin, function, params.clone()).await;
        assert_eq!(key(&reply), "kube.workload.error.kind", "{function}");
    }
    assert_eq!(paths(&fake), read);
    harness.finish().await;
}

#[tokio::test]
async fn an_object_called_a_secret_or_put_in_a_wrong_place_is_not_asked_for() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", r#"["shop"]"#).await;

    for (rest, reason, error) in [
        (
            "vaults.example.com/shop/key",
            "closed",
            "kube.custom.error.kind",
        ),
        (
            "plans.example.com/shop/gold",
            "absent",
            "kube.object.error.gone",
        ),
    ] {
        let pick = json!({ "id": format!("{PRODUCTION}/{rest}") });
        let page = harness.call(Who::Admin, OBJECT, pick.clone()).await;
        assert_eq!(data(&page)["refusal"]["reason"], json!(reason), "{rest}");
        let yaml = harness.call(Who::Admin, YAML, pick).await;
        assert_eq!(key(&yaml), error, "{rest}");
    }
    assert_eq!(paths(&fake), [GROUPS; 4]);
    harness.finish().await;
}

#[tokio::test]
async fn what_a_foreign_kind_prints_is_bounded_and_a_crooked_name_leads_nowhere() {
    let fake = Fake::start(|seen| {
        if seen.path != BACKUPS {
            return office(seen);
        }
        let mut columns = vec![
            json!({ "name": "Name" }),
            json!({ "name": "State\n\u{202e}now" }),
            json!({ "name": "l".repeat(100) }),
        ];
        columns.extend((0..60).map(|place| json!({ "name": format!("Extra {place}") })));
        let url = "https://robot:hunter2@example.com/a";
        let cells = json!(["a%2fb", "x".repeat(600), url, { "nested": true }]);
        drawn(json!(columns), &[row("shop", "a%2fb", cells)])
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let page = page(&harness, "backups.example.com", json!({})).await;

    let columns = page["columns"]["items"].as_array().expect("the columns");
    assert_eq!(columns.len(), 31);
    assert_eq!(columns[0]["label"], json!("State now"));
    assert_eq!(columns[1]["label"], json!("l".repeat(64)));
    assert_eq!(columns[30]["key"], json!("c30"));
    let row = &rows(&page)[0];
    assert_eq!((&row["id"], &row["object"]), (&json!("-/0"), &Value::Null));
    assert_eq!(row["c0"], json!("x".repeat(512)));
    assert_eq!(row["c1"], json!("https://example.com/a"));
    assert_eq!(row["c2"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn a_definition_leads_to_its_objects_or_to_the_section_that_shows_them() {
    let fake = Fake::start(|seen| {
        if seen.path != DEFINED {
            return office(seen);
        }
        let items = [
            definition("backups", "example.com", "Backup", "Namespaced"),
            definition(
                "httproutes",
                "gateway.networking.k8s.io",
                "HTTPRoute",
                "Namespaced",
            ),
            definition("plans", "example.com", "Plan", "Cluster"),
            definition("secrets", "example.com", "Hidden", "Namespaced"),
            definition("vaults", "example.com", "Secret", "Namespaced"),
        ];
        Answer::Json(200, json!({ "items": items }))
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", r#"["shop"]"#).await;

    let page = list(&harness, DEFINITIONS, json!({})).await;
    let own = rows(&page);
    assert_eq!(
        names(own),
        ["Backup", "Hidden", "HTTPRoute", "Plan", "Secret"]
    );
    let leads: Vec<[&Value; 2]> = own
        .iter()
        .map(|row| [&row["custom"], &row["section"]])
        .collect();
    assert_eq!(
        json!(leads),
        json!([
            ["backups.example.com", null],
            [null, null],
            [null, "kube.http_route.list"],
            ["plans.example.com", null],
            [null, null],
        ])
    );
    assert_eq!(own[3]["version"], json!("v1"));
    assert_eq!(own[3]["scope"], json!("cluster"));
    let found = list(&harness, DEFINITIONS, json!({ "search": "httproutes" })).await;
    assert_eq!(names(rows(&found)), ["HTTPRoute"]);
    assert_eq!(paths(&fake), [DEFINED]);
    harness.finish().await;
}

#[tokio::test]
async fn the_kinds_of_a_cluster_are_offered_by_group_from_the_snapshot_of_the_definitions() {
    let fake = Fake::start(|_| {
        let items = [
            definition("bgppeers", "net.example.org", "BGPPeer", "Cluster"),
            definition("backups", "example.com", "Backup", "Namespaced"),
            definition("pools", "example.com", "AddressPool", "Cluster"),
            definition("secrets", "example.com", "Hidden", "Namespaced"),
            definition("vaults", "example.com", "Secret", "Namespaced"),
            definition(
                "backups",
                "notification.toolkit.fluxcd.io",
                "Backup",
                "Namespaced",
            ),
            definition(
                "verticalpodautoscalercheckpoints",
                "autoscaling.k8s.io",
                "VerticalPodAutoscalerCheckpoint",
                "Namespaced",
            ),
            definition(
                "verticalpodautoscalers",
                "autoscaling.k8s.io",
                "VerticalPodAutoscaler",
                "Namespaced",
            ),
        ];
        Answer::Json(200, json!({ "items": items }))
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", r#"["shop"]"#).await;
    let (pools, backups) = ("pools.example.com", "backups.example.com");
    let (peers, scalers) = ("bgppeers.net.example.org", SCALERS);

    let quick = Quick::now();
    list(&harness, DEFINITIONS, json!({})).await;
    let whole = list(&harness, OPTIONS, json!({})).await;
    assert_eq!(
        whole["data"],
        json!([
            {
                "value": scalers, "label": "Vertical Pod Autoscaler",
                "group": "autoscaling.k8s.io", "to": "kube.vertical_autoscaler.list",
            },
            {
                "value": CHECKPOINTS, "label": "Vertical Pod Autoscaler Checkpoint",
                "group": "autoscaling.k8s.io",
            },
            { "value": pools, "label": "Address Pool", "group": "example.com" },
            { "value": backups, "label": "Backup", "group": "example.com" },
            { "value": peers, "label": "BGP Peer", "group": "net.example.org" },
        ])
    );
    assert_eq!(whole["total"], json!(5));
    for (params, expected, more) in [
        (json!({ "limit": 2 }), vec![scalers, CHECKPOINTS], true),
        (
            json!({ "limit": 2, "cursor": CHECKPOINTS }),
            vec![pools, backups],
            true,
        ),
        (json!({ "limit": 2, "cursor": backups }), vec![peers], false),
        (json!({ "search": "ADDRESSPOOL" }), vec![pools], false),
        (json!({ "search": "bgp peer" }), vec![peers], false),
        (json!({ "search": "pools" }), vec![pools], false),
        (json!({ "search": "net.example" }), vec![peers], false),
        (
            json!({ "values": [backups, "vaults.example.com", "?"] }),
            vec![backups],
            false,
        ),
    ] {
        let page = list(&harness, OPTIONS, params.clone()).await;
        let found: Vec<&Value> = rows(&page).iter().map(|choice| &choice["value"]).collect();
        assert_eq!(json!(found), json!(expected), "{params}");
        assert_eq!(page["more"] == json!(true), more, "{params}");
    }
    if !quick.is_over() {
        assert_eq!(paths(&fake), [DEFINED], "one snapshot serves both");
    }

    let bare = harness.call(Who::Admin, OPTIONS, json!({})).await;
    assert_eq!(data(&bare)["data"], json!([]));
    let chosen = json!({ "scope": { "cluster": PRODUCTION }, "cursor": "pools" });
    let crooked = harness.call(Who::Admin, OPTIONS, chosen).await;
    assert_eq!(key(&crooked), "keel.error.validation");
    harness.finish().await;
}

#[tokio::test]
async fn a_cluster_that_refuses_or_is_silent_offers_no_kinds_and_says_why() {
    let harness = seeded().await;
    let denied = Fake::start(|_| Answer::Json(403, json!({ "message": "forbidden" })));
    let torn = Fake::start(|_| Answer::Torn);
    for (fake, expected) in [
        (&denied, "kube.object.refusal.foreign.text"),
        (&torn, "kube.cluster.error.unreachable"),
    ] {
        attach(&harness, fake, "view", "null").await;
        let chosen = json!({ "scope": { "cluster": PRODUCTION } });
        let reply = harness.call(Who::Admin, OPTIONS, chosen).await;
        assert_eq!(key(&reply), expected);
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_kind_beside_those_of_a_section_is_read_as_a_custom_one_and_theirs_are_not() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        GROUPS => {
            let own = [
                (
                    "verticalpodautoscalercheckpoints",
                    "VerticalPodAutoscalerCheckpoint",
                    "Namespaced",
                ),
                (
                    "verticalpodautoscalers",
                    "VerticalPodAutoscaler",
                    "Namespaced",
                ),
            ];
            let items = [group(
                "autoscaling.k8s.io",
                "Current",
                own.map(resource).to_vec(),
            )];
            Answer::Json(
                200,
                json!({ "kind": "APIGroupDiscoveryList", "items": items }),
            )
        }
        "/apis/autoscaling.k8s.io/v1/verticalpodautoscalercheckpoints" => {
            table(&["Name"], &[row("shop", "web", json!(["web"]))], "")
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let found = page(&harness, CHECKPOINTS, json!({})).await;
    assert_eq!(names(rows(&found)), ["web"]);
    let refused = asked(&harness, json!(SCALERS), json!({})).await;
    assert_eq!(key(&refused), "kube.custom.error.kind");
    harness.finish().await;
}
