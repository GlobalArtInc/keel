use keel::prelude::*;
use keel_testkit::{Harness, Who, tokio};

use crate::fake::{Answer, Fake, Seen};
use crate::object_yaml::key;
use crate::objects::{paths, row, rows, table, words};
use crate::reads::{except, reading};
use crate::support::{PRODUCTION, attach, data, execute, names, seeded};

const CONFIG_MAPS: &str = "kube.config_map.list";
const LISTED: &str = "/api/v1/configmaps";
const WORKLOADS: &str = "kube.workload.list";
const RELEASES: &str = "kube.release.list";
const CHARTS: &str = "kube.chart.list";
const EVENTS: &str = "kube.event.list";
const TRIGGERS: &str = "kube.trigger_authentication.list";

async fn shown(harness: &Harness, function: &str, namespaces: &str, mut params: Value) -> Value {
    params["scope"] = json!({ "cluster": PRODUCTION, "namespaces": namespaces });
    data(&harness.call(Who::Admin, function, params).await).clone()
}

fn first(count: usize) -> String {
    let names: Vec<String> = (0..count).map(|number| format!("n{number:02}")).collect();
    names.join(",")
}

fn maps(seen: &Seen) -> Answer {
    let own = |place: &str| row(place, &format!("of-{place}"), json!([1]));
    let found = match seen.path.split('/').nth(4) {
        None if seen.path == LISTED => ["n00", "n19", "n30", "kube-system"].map(own).to_vec(),
        Some(place @ ("n00" | "n19" | "shop")) => vec![own(place)],
        Some(_) => Vec::new(),
        None => return Answer::Json(404, json!({ "message": "not found" })),
    };
    table(&["Data"], &found, "")
}

#[tokio::test]
async fn up_to_twenty_names_are_read_one_by_one_and_more_of_them_from_the_whole_cluster() {
    let fake = Fake::start(maps);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    execute(&harness, "UPDATE kube_cluster SET namespaces_read = 24").await;
    let footer = |count: usize| {
        let params = json!({ "count": count });
        json!(words(&harness, "kube.object.showing.count", &params))
    };

    let twenty = shown(&harness, CONFIG_MAPS, &first(20), json!({})).await;
    assert_eq!(names(rows(&twenty)), ["of-n00", "of-n19"]);
    assert_eq!(twenty["footer"], footer(20));
    let asked = paths(&fake);
    assert_eq!(asked.len(), 20, "{asked:?}");
    assert!(!asked.iter().any(|path| path == LISTED));

    let more = shown(&harness, CONFIG_MAPS, &first(21), json!({})).await;
    assert_eq!(more["data"], twenty["data"]);
    assert_eq!(more["footer"], footer(21));
    assert_eq!(fake.seen().len(), 21, "one request for all of them");

    let system = shown(&harness, CONFIG_MAPS, "kube-system,n30", json!({})).await;
    assert_eq!(names(rows(&system)), ["of-kube-system", "of-n30"]);
    let all = shown(&harness, CONFIG_MAPS, "*", json!({})).await;
    assert_eq!((&all["total"], &all["footer"]), (&json!(4), &Value::Null));
    assert_eq!(fake.seen().len(), 21, "from the reading of all of them");
    harness.finish().await;
}

#[tokio::test]
async fn a_showing_stays_within_the_rights_and_the_filter_and_says_where_nothing_is() {
    let fake = Fake::start(maps);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "[\"data\", \"shop\"]").await;

    let one = shown(&harness, CONFIG_MAPS, "n00,shop", json!({})).await;
    assert_eq!(names(rows(&one)), ["of-shop"]);
    let count = words(
        &harness,
        "kube.object.showing.count",
        &json!({ "count": 1 }),
    );
    assert_eq!(one["footer"], json!(count));
    let of = json!({ "count": 1, "total": 2 });
    let count_of = words(&harness, "kube.object.showing.count_of", &of);
    for (read, total, expected) in [(1, "24", &count), (2, "NULL", &count), (2, "24", &count_of)] {
        let polled =
            format!("UPDATE kube_cluster SET namespaces_read = {read}, namespaces_total = {total}");
        execute(&harness, &polled).await;
        let one = shown(&harness, CONFIG_MAPS, "n00,shop", json!({})).await;
        assert_eq!(one["footer"], json!(expected), "{read} of {total}");
    }
    let foreign = shown(&harness, CONFIG_MAPS, "n00", json!({})).await;
    let title = words(&harness, "kube.object.refusal.outside.title", &json!({}));
    assert_eq!(foreign["notice"]["title"], json!(title));

    let filter = json!({ "filters": [{ "key": "namespace", "value": "shop" }] });
    let apart = shown(&harness, CONFIG_MAPS, "data", filter.clone()).await;
    assert_eq!(
        (&apart["total"], &apart["notice"]),
        (&json!(0), &Value::Null)
    );
    assert_eq!(paths(&fake), ["/api/v1/namespaces/shop/configmaps"]);
    let both = shown(&harness, CONFIG_MAPS, "data,shop", filter).await;
    assert_eq!(names(rows(&both)), ["of-shop"]);

    let empty = shown(&harness, CONFIG_MAPS, "data", json!({})).await;
    let nothing = words(
        &harness,
        "kube.object.showing.nothing",
        &json!({ "name": "data" }),
    );
    assert_eq!(empty["notes"], json!([nothing]));
    harness.finish().await;
}

#[tokio::test]
async fn a_chosen_namespace_left_out_of_reading_is_told_and_the_cluster_is_not_asked() {
    let fake = Fake::start(maps);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    reading(&harness, &except(&["data"])).await;

    let closed = shown(&harness, CONFIG_MAPS, "data", json!({})).await;
    let title = words(&harness, "kube.object.refusal.left_out.title", &json!({}));
    assert_eq!(closed["notice"]["title"], json!(title));
    assert_eq!(paths(&fake), Vec::<String>::new());

    let both = shown(&harness, CONFIG_MAPS, "data,shop", json!({})).await;
    assert_eq!(names(rows(&both)), ["of-shop"]);
    let one = json!({ "count": 1 });
    let count = words(&harness, "kube.object.showing.count", &one);
    assert_eq!(both["footer"], json!(count));
    assert_eq!(paths(&fake), ["/api/v1/namespaces/shop/configmaps"]);
    harness.finish().await;
}

#[tokio::test]
async fn an_empty_list_says_where_nothing_is_only_of_what_was_read() {
    let fake = Fake::start(|_| table(&["Type", "Data"], &[], ""));
    let harness = seeded().await;
    attach(&harness, &fake, "work", "[\"bank\"]").await;
    execute(&harness, "UPDATE kube_cluster SET secrets = true").await;
    let count = |count: usize| {
        let params = json!({ "count": count });
        json!([words(&harness, "kube.object.showing.count", &params)])
    };
    let nothing = |name: &str| {
        let params = json!({ "name": name });
        json!([words(&harness, "kube.object.showing.nothing", &params)])
    };
    let refusal = |reason: &str| {
        let key = format!("kube.object.refusal.{reason}.text");
        json!([words(&harness, &key, &json!({}))])
    };
    let clusters = json!({ "clusters": "production" });
    let unread = words(&harness, "kube.release.note.unread", &clusters);
    let unread = json!([unread, count(1)[0]]);
    for (function, chosen, expected) in [
        (RELEASES, "data", refusal("outside")),
        (RELEASES, "bank,data", unread.clone()),
        (RELEASES, "bank", unread),
        ("kube.secret.list", "bank,data", count(1)),
        ("kube.secret.list", "bank", nothing("bank")),
        (WORKLOADS, "data", count(1)),
    ] {
        let page = shown(&harness, function, chosen, json!({})).await;
        assert_eq!(page["notes"], expected, "{function} {chosen}");
    }
    for (read, expected) in [("[\"bank\"]", count(1)), ("[\"data\"]", nothing("data"))] {
        let polled = format!("UPDATE kube_cluster SET workloads_read = '{read}'");
        execute(&harness, &polled).await;
        let page = shown(&harness, WORKLOADS, "data", json!({})).await;
        assert_eq!(page["notes"], expected, "{read}");
    }
    reading(&harness, &except(&["data"])).await;
    let page = shown(&harness, WORKLOADS, "data", json!({})).await;
    assert_eq!(page["notes"], refusal("left_out"));
    harness.finish().await;
}

#[tokio::test]
async fn a_list_of_workloads_says_why_it_is_empty_or_old_when_the_cluster_is_silent() {
    let harness = seeded().await;
    let reason = words(&harness, "kube.cluster.error.timeout", &json!({}));
    let reason = json!({ "reason": reason });
    let stale = words(&harness, "kube.workload.stale", &reason);
    let system = words(&harness, "kube.object.system", &json!({ "count": 1 }));
    let count = words(
        &harness,
        "kube.object.showing.count",
        &json!({ "count": 1 }),
    );
    let part = |part: &str| {
        let key = format!("kube.object.refusal.silent.{part}");
        words(&harness, &key, &reason)
    };
    let told = json!([
        part("title"),
        part("text"),
        "kube.cluster.overview",
        { "cluster": PRODUCTION },
    ]);
    let nothing = Value::Null;
    let connected = "state = 'connected', error = NULL";
    let silent = "state = 'silent', error = 'kube.cluster.error.timeout: secret text'";
    let whole = json!({ "scope": { "cluster": PRODUCTION } });
    let shop = json!({ "scope": { "cluster": PRODUCTION, "namespaces": "shop" } });
    let search = json!({ "scope": { "cluster": PRODUCTION }, "search": "none" });
    let sets = "kube.stateful_set.list";
    let daemons = "kube.daemon_set.list";
    for (state, function, params, notice, notes, footer) in [
        (silent, sets, &whole, &told, &nothing, &nothing),
        (silent, sets, &shop, &told, &nothing, &nothing),
        (
            silent,
            WORKLOADS,
            &whole,
            &nothing,
            &nothing,
            &json!(format!("{stale}. {system}")),
        ),
        (
            silent,
            WORKLOADS,
            &shop,
            &nothing,
            &nothing,
            &json!(format!("{stale}. {count}")),
        ),
        (silent, sets, &search, &nothing, &json!([stale]), &nothing),
        (
            silent,
            daemons,
            &whole,
            &nothing,
            &json!([stale, system]),
            &nothing,
        ),
        (
            silent,
            WORKLOADS,
            &json!({}),
            &nothing,
            &nothing,
            &json!(system),
        ),
        (connected, sets, &whole, &nothing, &nothing, &nothing),
        (
            connected,
            WORKLOADS,
            &whole,
            &nothing,
            &nothing,
            &json!(system),
        ),
    ] {
        execute(&harness, &format!("UPDATE kube_cluster SET {state}")).await;
        let reply = harness.call(Who::Admin, function, params.clone()).await;
        let page = data(&reply);
        let shown = match &page["notice"] {
            Value::Null => Value::Null,
            shown => json!([
                shown["title"],
                shown["text"],
                shown["open"]["screen"],
                shown["open"]["params"],
            ]),
        };
        assert_eq!(
            (&shown, &page["notes"], &page["footer"]),
            (notice, notes, footer),
            "{state} {function} {params}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_kind_without_a_namespace_stays_beside_the_chosen_ones() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/apis/keda.sh/v1alpha1/namespaces/shop/triggerauthentications" => {
            table(&["Name"], &[row("shop", "own", json!(["own"]))], "")
        }
        "/apis/keda.sh/v1alpha1/clustertriggerauthentications" => {
            table(&["Name"], &[row("", "common", json!(["common"]))], "")
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let page = shown(&harness, TRIGGERS, "shop", json!({})).await;
    assert_eq!(names(rows(&page)), ["common", "own"]);
    let filter = json!({ "filters": [{ "key": "namespace", "value": "shop" }] });
    let page = shown(&harness, TRIGGERS, "shop", filter).await;
    assert_eq!(names(rows(&page)), ["own"]);
    harness.finish().await;
}

#[tokio::test]
async fn an_event_of_a_node_is_shown_with_the_namespace_it_lies_in() {
    let event = |home: &str, about: Value| {
        json!({
            "metadata": { "name": format!("e-{home}"), "namespace": home, "uid": format!("u-{home}") },
            "involvedObject": about, "type": "Normal", "reason": format!("In-{home}"),
            "lastTimestamp": "2026-12-25T16:10:00Z",
        })
    };
    let fake = Fake::start(move |seen| {
        let node = event("default", json!({ "kind": "Node", "name": "eu-1" }));
        let pod = event(
            "shop",
            json!({ "kind": "Pod", "name": "web", "namespace": "shop" }),
        );
        let found = match seen.path.as_str() {
            "/api/v1/events" => json!([node, pod]),
            "/api/v1/namespaces/default/events" => json!([node]),
            "/api/v1/namespaces/shop/events" => json!([pod]),
            _ => json!([]),
        };
        Answer::Json(200, json!({ "items": found }))
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let wide = first(20);
    for (chosen, expected) in [
        ("shop".to_owned(), vec!["In-shop"]),
        (format!("{wide},shop"), vec!["In-shop"]),
        ("default,shop".to_owned(), vec!["In-default", "In-shop"]),
        (
            format!("{wide},default,shop"),
            vec!["In-default", "In-shop"],
        ),
    ] {
        let sort = json!({ "sort": { "key": "reason", "dir": "asc" } });
        let page = shown(&harness, EVENTS, &chosen, sort).await;
        let reasons: Vec<&Value> = rows(&page).iter().map(|row| &row["reason"]).collect();
        assert_eq!(json!(reasons), json!(expected), "{chosen}");
        assert!(rows(&page).iter().all(|row| row["home"].is_null()));
    }
    harness.finish().await;
}

#[tokio::test]
async fn stored_workloads_and_releases_keep_to_the_showing() {
    let harness = seeded().await;
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_release (id, cluster_id, namespace, name, chart, chart_version, revision, status,
                                       seen_at)
             VALUES ('00000000000000000000000022', '{PRODUCTION}', 'kube-system', 'cilium', 'cilium', '1.18.0', 1,
                     'deployed', now())"
        ),
    )
    .await;
    for (function, chosen, expected) in [
        (WORKLOADS, "shop", vec!["checkout"]),
        (WORKLOADS, "kube-system", vec!["kube-proxy"]),
        (WORKLOADS, "*", vec!["checkout", "kube-proxy"]),
        ("kube.daemon_set.list", "*", vec!["kube-proxy"]),
        (RELEASES, "ingress", vec!["traefik"]),
        (RELEASES, "kube-system", vec!["cilium"]),
        (RELEASES, "*", vec!["cilium", "traefik"]),
    ] {
        let page = shown(&harness, function, chosen, json!({})).await;
        assert_eq!(names(rows(&page)), expected, "{function} {chosen}");
    }

    execute(&harness, "UPDATE kube_cluster SET workloads_read = 'true'").await;
    let two = json!({ "names": "billing", "last": "data" });
    let nothing = words(&harness, "kube.object.showing.nothing_and", &two);
    let page = shown(&harness, WORKLOADS, "billing,data", json!({})).await;
    assert_eq!(page["notes"], json!([nothing]));

    let hidden = words(&harness, "kube.object.system", &json!({ "count": 1 }));
    let ordinary = json!({ "scope": { "cluster": PRODUCTION } });
    let reply = harness.call(Who::Admin, RELEASES, ordinary).await;
    assert_eq!(names(rows(data(&reply))), ["traefik"]);
    let versions = words(
        &harness,
        "kube.release.footer.new_versions",
        &json!({ "count": 0 }),
    );
    let dash = words(&harness, "kube.release.footer.dash", &json!({}));
    let told = |last: &str| json!(format!("{versions} {dash} {last}"));
    assert_eq!(data(&reply)["footer"], told(&hidden));
    execute(&harness, "UPDATE kube_cluster SET secrets = true").await;
    let one = words(
        &harness,
        "kube.object.showing.count",
        &json!({ "count": 1 }),
    );
    let page = shown(&harness, RELEASES, "ingress", json!({})).await;
    assert_eq!(page["footer"], told(&one));
    let reply = harness.call(Who::Admin, RELEASES, json!({})).await;
    assert_eq!(names(rows(data(&reply))), ["cilium", "traefik"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_search_finds_only_what_the_menu_and_the_rights_leave() {
    let fake = Fake::start(maps);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_workload (id, cluster_id, namespace, kind, name, uid, ready, wanted, status,
                                        image, system, seen_at)
             SELECT 'twin-' || place, '{PRODUCTION}', place, 'Deployment', 'of-' || place, 'u', 2, 3,
                    'progress', 'app:1', place = 'kube-system', now()
             FROM unnest(ARRAY['data', 'kube-system']) AS place"
        ),
    )
    .await;
    let whole = shown(&harness, CONFIG_MAPS, "*", json!({})).await;
    assert_eq!(whole["total"], json!(4));
    for (function, chosen, search, expected) in [
        (WORKLOADS, "shop", "2 of 3", vec!["checkout"]),
        (WORKLOADS, "data", "progress", vec!["of-data"]),
        (WORKLOADS, "data", "shop", vec![]),
        (
            WORKLOADS,
            "*",
            "2 of 3",
            vec!["checkout", "of-data", "of-kube-system"],
        ),
        ("kube.deployment.list", "shop", "2 of 3", vec!["checkout"]),
        (RELEASES, "ingress", "deployed", vec!["traefik"]),
        (RELEASES, "shop", "deployed", vec![]),
        (CONFIG_MAPS, "n00", "of-", vec!["of-n00"]),
    ] {
        let page = shown(&harness, function, chosen, json!({ "search": search })).await;
        assert_eq!(names(rows(&page)), expected, "{function} {chosen} {search}");
    }

    execute(
        &harness,
        &format!("UPDATE kube_cluster SET namespaces = '[\"shop\"]' WHERE id = '{PRODUCTION}'"),
    )
    .await;
    for chosen in ["*", "data,shop"] {
        let page = shown(&harness, WORKLOADS, chosen, json!({ "search": "2 of 3" })).await;
        assert_eq!(names(rows(&page)), ["checkout"], "{chosen}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_crooked_showing_and_one_without_a_cluster_are_refused() {
    let harness = seeded().await;
    for function in [CONFIG_MAPS, WORKLOADS, RELEASES, CHARTS] {
        for (scope, field) in [
            (
                json!({ "cluster": PRODUCTION, "namespaces": "shop,shop" }),
                "scope.namespaces",
            ),
            (json!({ "namespaces": "shop" }), "scope.cluster"),
        ] {
            let params = json!({ "scope": scope });
            let reply = harness.call(Who::Admin, function, params).await;
            let expected = match field {
                "scope.cluster" => "kube.object.error.cluster",
                _ => "kube.object.error.namespaces",
            };
            assert_eq!(key(&reply), expected, "{function}");
            let refused = reply.error().and_then(|error| error.fields.first());
            let path = refused.map(|refused| refused.path.as_str());
            assert_eq!(path, Some(field), "{function}");
        }
    }
    harness.finish().await;
}
