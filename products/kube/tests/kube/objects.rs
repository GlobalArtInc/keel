use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use keel::prelude::*;
use keel::sdk::futures::future::join_all;
use keel::sdk::serde_json;
use keel::sdk::system::Texts;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, Who, tokio};
use tokio::time::sleep;

use crate::fake::{Answer, Fake, Seen};
use crate::object_yaml::key;
use crate::support::{PRODUCTION, attach, data, execute, names, seeded};

const CONFIG_MAPS: &str = "kube.config_map.list";
const INGRESSES: &str = "kube.ingress.list";
const NAMESPACES: &str = "kube.namespace.options";
const PODS: &str = "kube.pod.list";
const SERVICES: &str = "kube.service.list";
const SCALED: &str = "kube.scaled_object.list";
const KUSTOMIZATIONS: &str = "kube.kustomization.list";
const SOURCES: &str = "kube.flux_source.list";
const PATH: &str = "/api/v1/configmaps";
const PLACES: [&str; 4] = ["shop", "front", "back", "kube-system"];

pub(crate) fn table(columns: &[&str], rows: &[Value], next: &str) -> Answer {
    let columns: Vec<Value> = columns.iter().map(|name| json!({ "name": name })).collect();
    Answer::Json(
        200,
        json!({
            "kind": "Table",
            "metadata": { "continue": next },
            "columnDefinitions": columns,
            "rows": rows,
        }),
    )
}

pub(crate) fn row(namespace: &str, name: &str, cells: Value) -> Value {
    json!({
        "cells": cells,
        "object": { "metadata": {
            "name": name, "namespace": namespace, "uid": format!("u-{name}"),
            "creationTimestamp": "2026-12-25T15:20:00Z",
        } },
    })
}

fn settings(number: usize) -> Value {
    let name = format!("settings-{number:04}");
    let mut row = row(
        PLACES[number % 4],
        &name,
        json!([name, number % 7, "3d", "extra"]),
    );
    row["object"]["metadata"]["creationTimestamp"] = json!(format!(
        "2026-12-{:02}T{:02}:{:02}:00Z",
        number / 1440 + 1,
        number / 60 % 24,
        number % 60
    ));
    row
}

fn office(seen: &Seen) -> Answer {
    let part = |numbers: std::ops::Range<usize>, next: &str| {
        let rows: Vec<Value> = numbers.map(settings).collect();
        table(&["Name", "Data", "Age"], &rows, next)
    };
    match seen.path.as_str() {
        PATH if seen.query.contains("continue=more") => part(500..1000, ""),
        PATH => part(0..500, "more"),
        "/api/v1/namespaces/front/configmaps" => part(1..2, ""),
        "/api/v1/namespaces/shop/configmaps" => part(0..1, ""),
        "/api/v1/namespaces" => {
            let rows = PLACES.map(|name| row("", name, json!([name, "Active", "3d"])));
            table(&["Name", "Status", "Age"], &rows, "")
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    }
}

async fn asked(harness: &Harness, function: &str, mut params: Value) -> Reply {
    params["scope"] = json!({ "cluster": PRODUCTION });
    harness.call(Who::Admin, function, params).await
}

pub(crate) async fn list(harness: &Harness, function: &str, params: Value) -> Value {
    data(&asked(harness, function, params).await).clone()
}

pub(crate) async fn searched(
    harness: &Harness,
    lang: &str,
    function: &str,
    search: &str,
) -> Vec<String> {
    let mut viewer = harness.principal(Who::Admin).clone();
    lang.clone_into(&mut viewer.lang);
    let params = json!({ "search": search, "scope": { "cluster": PRODUCTION } });
    let reply = harness.call_as_principal(&viewer, function, params).await;
    names(rows(data(&reply)))
        .into_iter()
        .map(str::to_owned)
        .collect()
}

pub(crate) fn rows(page: &Value) -> &[Value] {
    page["data"].as_array().expect("the rows")
}

pub(crate) fn paths(fake: &Fake) -> Vec<String> {
    let mut paths: Vec<String> = fake.seen().into_iter().map(|seen| seen.path).collect();
    paths.sort();
    paths
}

#[derive(Default)]
struct PauseReads {
    begun: Mutex<BTreeSet<String>>,
    news: Condvar,
}

impl PauseReads {
    fn begin(&self, seen: &Seen) {
        let mut begun = self.begun.lock().expect("the reads");
        begun.insert(plural(seen).to_owned());
        self.news.notify_all();
    }

    fn wait_for(&self, seen: &Seen) {
        let begun = self.begun.lock().expect("the reads");
        let is_missing = |begun: &mut BTreeSet<String>| !begun.contains(plural(seen));
        drop(self.news.wait_while(begun, is_missing).expect("the reads"));
    }

    fn absent(&self, seen: &Seen) -> Answer {
        if seen.path.starts_with("/apis/source.toolkit.fluxcd.io/") {
            self.wait_for(seen);
        }
        Answer::Json(404, json!({ "message": "not found" }))
    }
}

fn plural(seen: &Seen) -> &str {
    seen.path.rsplit('/').next().unwrap_or_default()
}

const SNAPSHOT_LASTS: Duration = Duration::from_secs(5);

pub(crate) struct Quick(Instant);

impl Quick {
    pub(crate) fn now() -> Self {
        Self(Instant::now())
    }

    pub(crate) fn is_over(&self) -> bool {
        self.0.elapsed() >= SNAPSHOT_LASTS
    }
}

pub(crate) fn words(harness: &Harness, key: &str, params: &Value) -> String {
    harness
        .registry()
        .services()
        .get::<dyn Texts>()
        .expect("the kernel provides the texts")
        .text("en", key, params)
        .unwrap_or_else(|| panic!("no words for {key}"))
}

#[tokio::test]
async fn a_thousand_rows_are_paged_searched_sorted_and_filtered_from_one_snapshot() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let quick = Quick::now();
    let first = list(&harness, CONFIG_MAPS, json!({})).await;
    let two = json!([{ "key": "namespace", "value": ["shop", "kube-system"] }]);
    let filtered = list(&harness, CONFIG_MAPS, json!({ "filters": two })).await;
    if !quick.is_over() {
        assert_eq!(paths(&fake), [PATH, PATH], "the full snapshot serves both");
    }

    assert_eq!(first["total"], json!(750));
    let hidden = |count: u64| words(&harness, "kube.object.system", &json!({ "count": count }));
    assert_eq!(first["footer"], json!(hidden(250)));
    assert_eq!(filtered["footer"], Value::Null);
    let search = json!({ "search": "settings-0003" });
    let found = list(&harness, CONFIG_MAPS, search).await;
    assert_eq!(
        (&found["total"], &found["notes"], &found["footer"]),
        (&json!(0), &json!([hidden(1)]), &Value::Null)
    );
    assert_eq!(rows(&first).len(), 25);
    let object = format!("{PRODUCTION}/config_map/shop/settings-0000");
    assert_eq!(
        rows(&first)[0],
        json!({
            "id": format!("{object}/u-settings-0000"), "object": object,
            "name": "settings-0000", "namespace": "shop", "keys": 0,
            "createdAt": "2026-12-01T00:00:00Z",
        })
    );
    assert_eq!(filtered["total"], json!(500));
    assert_eq!(
        names(&rows(&filtered)[..2]),
        ["settings-0000", "settings-0003"]
    );

    let last = list(&harness, CONFIG_MAPS, json!({ "page": 30 })).await;
    assert_eq!(names(&rows(&last)[24..]), ["settings-0998"]);
    let beyond = list(&harness, CONFIG_MAPS, json!({ "page": 31 })).await;
    assert_eq!((rows(&beyond).len(), &beyond["total"]), (0, &json!(750)));
    for (search, total) in [("SETTINGS-000", 8), ("front", 250), ("3d", 0)] {
        let found = list(&harness, CONFIG_MAPS, json!({ "search": search })).await;
        assert_eq!(found["total"], json!(total), "{search}");
    }
    for (key, expected) in [("keys", "settings-0006"), ("createdAt", "settings-0998")] {
        let sort = json!({ "sort": { "key": key, "dir": "desc" } });
        let sorted = list(&harness, CONFIG_MAPS, sort).await;
        assert_eq!(names(&rows(&sorted)[..1]), [expected], "{key}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn chosen_namespaces_are_read_alone_and_never_outside_the_given_ones() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let two = json!({ "filters": [{ "key": "namespace", "value": ["shop", "front"] }] });
    let found = list(&harness, CONFIG_MAPS, two.clone()).await;
    assert_eq!(names(rows(&found)), ["settings-0000", "settings-0001"]);
    let read = ["front", "shop"].map(|name| format!("/api/v1/namespaces/{name}/configmaps"));
    assert_eq!(paths(&fake), read);

    let narrow = Fake::start(office);
    attach(&harness, &narrow, "view", "[\"shop\"]").await;
    let all = list(&harness, CONFIG_MAPS, json!({})).await;
    assert_eq!(names(rows(&all)), ["settings-0000"]);
    let both = list(&harness, CONFIG_MAPS, two).await;
    assert_eq!(names(rows(&both)), ["settings-0000"]);
    let offered = list(&harness, NAMESPACES, json!({})).await;
    assert_eq!(offered["data"][0]["value"], json!("shop"));
    assert_eq!(offered["data"].as_array().map(Vec::len), Some(1));
    let asked = paths(&narrow);
    let maps = asked.iter().filter(|path| path.ends_with("/configmaps"));
    assert_eq!(maps.collect::<Vec<_>>(), [&read[1]]);
    assert!(
        asked.iter().all(|path| path.contains("/namespaces/shop/")),
        "{asked:?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn ten_viewers_cost_one_load_and_the_first_one_may_leave() {
    let open = Arc::new(AtomicBool::new(false));
    let gate = Arc::clone(&open);
    let fake = Fake::start(move |seen| {
        while !gate.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(5));
        }
        office(seen)
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    tokio::select! {
        page = list(&harness, CONFIG_MAPS, json!({})) => panic!("nothing was read yet: {page}"),
        () = async {
            while fake.seen().is_empty() {
                sleep(Duration::from_millis(5)).await;
            }
        } => {}
    }
    let ten = join_all((0..10).map(|_| list(&harness, CONFIG_MAPS, json!({}))));
    let (pages, ()) = tokio::join!(ten, async {
        sleep(Duration::from_millis(50)).await;
        open.store(true, Ordering::Relaxed);
    });

    assert_eq!(pages.len(), 10);
    assert!(pages.iter().all(|page| page["total"] == json!(750)));
    assert_eq!(paths(&fake), [PATH, PATH]);
    harness.finish().await;
}

#[tokio::test]
async fn a_section_that_cannot_be_read_says_why() {
    let harness = seeded().await;
    let refused = async |function: &str,
                         params: Value,
                         reason: &str,
                         facts: Value,
                         (label, screen, param): (&str, &str, &str)| {
        let page = list(&harness, function, params).await;
        let key = |part: &str| format!("kube.object.refusal.{reason}.{part}");
        let expected = ["title", "text"].map(|part| words(&harness, &key(part), &facts));
        let tone = if reason == "absent" {
            "info"
        } else {
            "warning"
        };
        assert_eq!(
            page["notice"],
            json!({
                "tone": tone, "title": expected[0], "text": expected[1],
                "open": {
                    "label": words(&harness, label, &json!({})), "screen": screen,
                    "params": { param: PRODUCTION },
                },
            }),
            "{reason}"
        );
        assert_eq!(page["notes"], Value::Null, "{reason}");
        assert_eq!((rows(&page).len(), &page["total"]), (0, &json!(0)));
    };
    let update = (
        "kube.object.view.updateRights",
        "kube.cluster.rights",
        "cluster",
    );
    let edit = ("kube.object.view.editCluster", "kube.cluster.edit", "id");
    let open = (
        "kube.object.view.openCluster",
        "kube.cluster.overview",
        "cluster",
    );
    let answer = |status: u16| Fake::start(move |_| Answer::Json(status, json!({})));

    let denied = answer(403);
    attach(&harness, &denied, "view", "null").await;
    let right = json!({ "verb": "list", "resource": "ingresses", "group": "networking.k8s.io" });
    refused(INGRESSES, json!({}), "foreign", right, open).await;
    execute(&harness, "UPDATE kube_cluster SET own_account = true").await;
    refused(INGRESSES, json!({}), "outdated", json!({}), update).await;

    let empty = answer(404);
    attach(&harness, &empty, "view", "null").await;
    refused(CONFIG_MAPS, json!({}), "absent", json!({}), open).await;

    let torn = Fake::start(|_| Answer::Torn);
    attach(&harness, &torn, "view", "null").await;
    let reason = words(&harness, "kube.cluster.error.unreachable", &json!({}));
    refused(
        CONFIG_MAPS,
        json!({}),
        "silent",
        json!({ "reason": reason }),
        open,
    )
    .await;

    let unasked = Fake::start(office);
    attach(&harness, &unasked, "view", "[\"shop\"]").await;
    let elsewhere = json!({ "filters": [{ "key": "namespace", "value": "bank" }] });
    refused(CONFIG_MAPS, elsewhere, "outside", json!({}), edit).await;
    assert!(unasked.seen().is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn more_rows_than_a_snapshot_holds_are_not_given_out_as_all_of_them() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        PATH => {
            let rows: Vec<Value> = (0..20_001).map(|_| settings(0)).collect();
            table(&["Name", "Data"], &rows, "")
        }
        _ => office(seen),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let said = words(&harness, "kube.object.cut", &json!({ "limit": 20_000 }));
    let page = list(&harness, CONFIG_MAPS, json!({})).await;
    assert_eq!(
        (&page["total"], &page["footer"]),
        (&json!(20_000), &json!(said))
    );
    let nothing = list(&harness, CONFIG_MAPS, json!({ "search": "absent" })).await;
    assert_eq!(
        (&nothing["total"], &nothing["notes"]),
        (&json!(0), &json!([said]))
    );
    let shop = json!({ "filters": [{ "key": "namespace", "value": "shop" }] });
    let whole = list(&harness, CONFIG_MAPS, shop).await;
    assert_eq!(
        (&whole["total"], &whole["footer"]),
        (&json!(1), &Value::Null)
    );
    harness.finish().await;
}

#[tokio::test]
async fn ingresses_show_their_own_columns_and_a_hostile_row_leads_nowhere() {
    let fake = Fake::start(|_| {
        let rows = [
            row(
                "shop",
                "web",
                json!(["web", "nginx", "shop.example.com", "203.0.113.7", "80, 443"]),
            ),
            row("shop", "bare", json!(["bare", "<none>", "*", ""])),
            row(
                "shop",
                "a/../b\u{202e}",
                json!([{ "a": 1 }, ["x"], "\u{202e}y\n"]),
            ),
        ];
        table(&["Name", "Class", "Hosts", "Address", "Ports"], &rows, "")
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let page = list(&harness, INGRESSES, json!({})).await;
    let own = ["name", "class", "hosts", "address", "ports"];
    let shown: Vec<Value> = rows(&page)
        .iter()
        .map(|row| own.iter().map(|key| row[*key].clone()).collect())
        .collect();
    assert_eq!(
        json!(shown),
        json!([
            ["a/../b", null, "y", null, null],
            ["bare", null, "*", null, null],
            ["web", "nginx", "shop.example.com", "203.0.113.7", "80, 443"],
        ])
    );
    assert_eq!(rows(&page)[0]["object"], Value::Null);
    assert_eq!(
        rows(&page)[2]["object"],
        json!(format!("{PRODUCTION}/ingress/shop/web"))
    );
    let found = list(&harness, INGRESSES, json!({ "search": "shop.example" })).await;
    assert_eq!(names(rows(&found)), ["web"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_section_of_several_kinds_keeps_to_the_chosen_one_and_to_what_is_said_of_it() {
    let pauses = PauseReads::default();
    let fake = Fake::start(move |seen| match seen.path.as_str() {
        _ if !seen.query.contains("includeObject") => {
            pauses.begin(seen);
            Answer::Json(200, json!({ "items": [] }))
        }
        "/apis/source.toolkit.fluxcd.io/v1/gitrepositories" => {
            table(&["Name"], &[row("shop", "apps", json!(["apps"]))], "")
        }
        "/apis/source.toolkit.fluxcd.io/v1/helmcharts" => {
            table(&["Name"], &[row("shop", "web", json!(["web"]))], "")
        }
        "/apis/source.toolkit.fluxcd.io/v1/buckets" => {
            pauses.wait_for(seen);
            Answer::Json(403, json!({}))
        }
        _ => pauses.absent(seen),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    let of = async |function: &str, kind: Value| {
        let params = json!({ "scope": { "cluster": PRODUCTION, "kind": kind } });
        harness.call(Who::Admin, function, params).await
    };
    let group = "source.toolkit.fluxcd.io";

    let quick = Quick::now();
    let whole = list(&harness, SOURCES, json!({})).await;
    assert_eq!(names(rows(&whole)), ["apps", "web"]);
    assert_ne!(whole["notes"], Value::Null, "the buckets were refused");
    assert_eq!(whole["heading"], Value::Null);
    let read = paths(&fake);
    let of_buckets = read.iter().filter(|path| path.ends_with("/buckets"));
    assert_eq!(of_buckets.count(), 2, "the rows and what is suspended");
    for (plural, kind, expected, is_refused) in [
        ("gitrepositories", "GitRepository", vec!["apps"], false),
        ("buckets", "Bucket", vec![], true),
    ] {
        let reply = of(SOURCES, json!(format!("{plural}.{group}"))).await;
        let page = data(&reply);
        assert_eq!(names(rows(page)), expected, "{kind}");
        assert_eq!(page["total"], json!(expected.len()), "{kind}");
        assert_eq!(page["notes"], Value::Null, "{kind}");
        assert_eq!(page["notice"] != Value::Null, is_refused, "{kind}");
        let named = json!({ "kind": kind, "group": group });
        let heading = words(&harness, "kube.custom.heading", &named);
        assert_eq!(page["heading"], json!(heading));
    }
    for foreign in [
        json!("helmreleases.helm.toolkit.fluxcd.io"),
        json!("backups.example.com"),
        json!("git_repository"),
        json!(""),
        json!(7),
    ] {
        let refused = of(SOURCES, foreign.clone()).await;
        assert_eq!(key(&refused), "kube.custom.error.kind", "{foreign}");
    }
    if !quick.is_over() {
        assert_eq!(paths(&fake), read, "one snapshot serves every kind of it");
    }
    let other = of(CONFIG_MAPS, json!("backups.example.com")).await;
    assert!(other.error().is_none(), "a built-in list takes no kind");

    let shut = Fake::start(|seen| match seen.path.as_str() {
        path if path.ends_with("/buckets") => Answer::Json(404, json!({ "message": "not found" })),
        _ => Answer::Json(403, json!({ "message": "forbidden" })),
    });
    attach(&harness, &shut, "view", "null").await;
    let absent = json!(words(
        &harness,
        "kube.object.refusal.absent.title",
        &json!({})
    ));
    let whole = list(&harness, SOURCES, json!({})).await;
    assert_ne!(whole["notice"]["title"], absent);
    for (plural, is_absent) in [("buckets", true), ("gitrepositories", false)] {
        let reply = of(SOURCES, json!(format!("{plural}.{group}"))).await;
        let told = &data(&reply)["notice"]["title"];
        assert!(told.is_string(), "{plural}");
        assert_eq!(*told == absent, is_absent, "{plural}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_section_of_several_kinds_names_the_kind_of_each_row_and_filters_by_it() {
    let columns = ["Name", "URL", "Age", "Ready", "Status"];
    let pauses = PauseReads::default();
    let fake = Fake::start(move |seen| match seen.path.as_str() {
        _ if !seen.query.contains("includeObject") => {
            pauses.begin(seen);
            Answer::Json(200, json!({ "items": [] }))
        }
        "/apis/source.toolkit.fluxcd.io/v1/gitrepositories" => {
            let login = "https://robot:hunter2@git.example.com/apps.git";
            let rows = [
                row(
                    "shop",
                    "apps",
                    json!(["apps", login, "3d", "True", "stored"]),
                ),
                row("shop", "infra", json!(["infra", null, "3d", "Unknown", ""])),
            ];
            table(&columns, &rows, "")
        }
        "/apis/source.toolkit.fluxcd.io/v1/helmrepositories" => {
            let address = "https://charts.example.com";
            let cells = json!(["charts", address, "3d", "False", "no such host"]);
            table(&columns, &[row("shop", "charts", cells)], "")
        }
        "/apis/source.toolkit.fluxcd.io/v1/buckets" => {
            let columns = ["Name", "Endpoint", "Age", "Ready", "Status"];
            let cells = json!(["files", "robot:hunter2@minio:9000", "3d", "True", "stored"]);
            table(&columns, &[row("shop", "files", cells)], "")
        }
        _ => pauses.absent(seen),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let quick = Quick::now();
    let page = list(&harness, SOURCES, json!({})).await;
    let read = paths(&fake);
    let of_charts = read.iter().filter(|path| path.ends_with("/v1/helmcharts"));
    assert_eq!(of_charts.count(), 2, "the rows and what is suspended");
    let shown: Vec<Value> = rows(&page)
        .iter()
        .map(|row| {
            let own = ["name", "kind", "url", "ready", "message"];
            own.iter().map(|key| row[*key].clone()).collect()
        })
        .collect();
    assert_eq!(
        json!(shown),
        json!([
            [
                "apps",
                "GitRepository",
                "https://git.example.com/apps.git",
                "ready",
                "stored"
            ],
            [
                "charts",
                "HelmRepository",
                "https://charts.example.com",
                "not_ready",
                "no such host"
            ],
            ["files", "Bucket", "minio:9000", "ready", "stored"],
            ["infra", "GitRepository", null, "unknown", null],
        ])
    );
    assert_eq!(page["notes"], Value::Null, "the other kinds are absent");
    let object = format!("{PRODUCTION}/helm_repository/shop/charts");
    assert_eq!(rows(&page)[1]["object"], json!(object));
    let filter = json!({ "filters": [{ "key": "kind", "value": "HelmRepository" }] });
    let found = list(&harness, SOURCES, filter).await;
    assert_eq!(names(rows(&found)), ["charts"]);
    let filter = json!({ "filters": [{ "key": "ready", "value": ["ready", "unknown"] }] });
    let found = list(&harness, SOURCES, filter).await;
    assert_eq!(names(rows(&found)), ["apps", "files", "infra"]);
    let sort = json!({ "sort": { "key": "ready", "dir": "asc" } });
    let sorted = list(&harness, SOURCES, sort).await;
    assert_eq!(names(&rows(&sorted)[..1]), ["charts"]);
    let read = paths(&fake);
    for (lang, search, expected) in [
        ("en", "ready", vec!["apps", "charts", "files"]),
        ("en", "Not Ready", vec!["charts"]),
        ("ru", "не готов", vec!["charts"]),
        ("en", "не готов", vec![]),
        ("ru", "неизвестно", vec!["infra"]),
        ("en", "gitrepo", vec!["apps", "infra"]),
    ] {
        let found = searched(&harness, lang, SOURCES, search).await;
        assert_eq!(found, expected, "{lang} {search}");
    }
    if !quick.is_over() {
        assert_eq!(paths(&fake), read, "one snapshot serves both languages");
    }
    harness.finish().await;
}

#[tokio::test]
async fn what_is_suspended_is_paused_and_never_not_ready() {
    let fake = Fake::start(|seen| {
        let is_table = seen.query.contains("includeObject");
        match seen.path.as_str() {
            "/apis/kustomize.toolkit.fluxcd.io/v1/kustomizations" if is_table => {
                let cells = |name: &str| json!([name, "3d", "False", "no such path"]);
                let rows = ["broken", "held"].map(|name| row("shop", name, cells(name)));
                table(&["Name", "Age", "Ready", "Status"], &rows, "")
            }
            "/apis/kustomize.toolkit.fluxcd.io/v1/kustomizations" => {
                let own = |name: &str, suspend: bool| {
                    json!({
                        "metadata": { "name": name, "namespace": "shop" },
                        "spec": { "suspend": suspend },
                    })
                };
                let items = [own("broken", false), own("held", true)];
                Answer::Json(200, json!({ "items": items }))
            }
            "/apis/helm.toolkit.fluxcd.io/v2/helmreleases" if is_table => {
                let rows = [("api", "True"), ("web", "False")]
                    .map(|(name, ready)| row("shop", name, json!([name, "3d", ready, ""])));
                table(&["Name", "Age", "Ready", "Status"], &rows, "")
            }
            "/apis/helm.toolkit.fluxcd.io/v2/helmreleases" => Answer::Json(500, json!({})),
            "/apis/keda.sh/v1alpha1/scaledobjects" => {
                let rows = [
                    row(
                        "shop",
                        "asleep",
                        json!(["asleep", "True", "False", "False"]),
                    ),
                    row("shop", "held", json!(["held", "False", "Unknown", "True"])),
                ];
                table(&["Name", "Ready", "Active", "Paused"], &rows, "")
            }
            _ => Answer::Json(404, json!({ "message": "not found" })),
        }
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let ready = |page: &Value| -> Vec<Value> {
        let row = |row: &Value| json!([row["name"], row["ready"]]);
        rows(page).iter().map(row).collect()
    };
    let flux = list(&harness, KUSTOMIZATIONS, json!({})).await;
    assert_eq!(
        json!(ready(&flux)),
        json!([["broken", "not_ready"], ["held", "paused"]])
    );
    assert_eq!(flux["notes"], Value::Null);
    let unread = list(&harness, "kube.helm_release.list", json!({})).await;
    assert_eq!(
        json!(ready(&unread)),
        json!([["api", "ready"], ["web", "unknown"]])
    );
    let kind = json!({ "kind": "HelmRelease" });
    let told = words(&harness, "kube.object.pauses_unread", &kind);
    assert_eq!(unread["notes"], json!([told]));
    let scaled = list(&harness, SCALED, json!({})).await;
    assert_eq!(
        json!(ready(&scaled)),
        json!([["asleep", "ready"], ["held", "paused"]])
    );
    let active = [0, 1].map(|place| &rows(&scaled)[place]["active"]);
    assert_eq!(json!(active), json!(["not_active", "unknown"]));
    harness.finish().await;
}

#[tokio::test]
async fn what_flux_still_applies_is_in_progress_and_not_ready_or_broken() {
    let fake = Fake::start(|seen| {
        let is_table = seen.query.contains("includeObject");
        match seen.path.as_str() {
            "/apis/kustomize.toolkit.fluxcd.io/v1/kustomizations" if is_table => {
                let rows = [("behind", "True"), ("busy", "False"), ("done", "True")]
                    .map(|(name, ready)| row("shop", name, json!([name, "3d", ready, ""])));
                table(&["Name", "Age", "Ready", "Status"], &rows, "")
            }
            "/apis/kustomize.toolkit.fluxcd.io/v1/kustomizations" => {
                let own = |name: &str, observed: i64, conditions: Value| {
                    json!({
                        "metadata": { "name": name, "namespace": "shop", "generation": 2 },
                        "status": { "observedGeneration": observed, "conditions": conditions },
                    })
                };
                let ready = json!([{ "type": "Ready", "status": "True" }]);
                let busy = json!([
                    { "type": "Reconciling", "status": "True", "reason": "Progressing" },
                    { "type": "Ready", "status": "False", "reason": "Progressing" },
                ]);
                let items = [
                    own("behind", 1, ready.clone()),
                    own("busy", 2, busy),
                    own("done", 2, ready),
                ];
                Answer::Json(200, json!({ "items": items }))
            }
            _ => Answer::Json(404, json!({ "message": "not found" })),
        }
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let page = list(&harness, KUSTOMIZATIONS, json!({})).await;
    let ready: Vec<&Value> = rows(&page).iter().map(|row| &row["ready"]).collect();
    assert_eq!(json!(ready), json!(["progressing", "progressing", "ready"]));
    let filter = json!({ "filters": [{ "key": "ready", "value": "progressing" }] });
    let found = list(&harness, KUSTOMIZATIONS, filter).await;
    assert_eq!(names(rows(&found)), ["behind", "busy"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_kind_outside_the_chosen_namespaces_keeps_the_empty_table_of_its_section() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/apis/keda.sh/v1alpha1/namespaces/shop/triggerauthentications" => {
            table(&["Name"], &[], "")
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "[\"shop\"]").await;

    let page = list(&harness, "kube.trigger_authentication.list", json!({})).await;
    let text = words(&harness, "kube.object.refusal.outside.text", &json!({}));
    let missed = json!({ "kind": "ClusterTriggerAuthentication", "text": text });
    let missed = words(&harness, "kube.object.missed", &missed);
    assert_eq!(
        (&page["total"], &page["notice"], &page["notes"]),
        (&json!(0), &Value::Null, &json!([missed]))
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_empty_section_that_lacks_a_kind_says_why_in_place_of_the_table() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/apis/source.toolkit.fluxcd.io/v1/gitrepositories" => table(&["Name"], &[], ""),
        "/apis/source.toolkit.fluxcd.io/v1/buckets" => Answer::Json(403, json!({})),
        _ => Answer::Json(404, json!({ "message": "not found" })),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let page = list(&harness, SOURCES, json!({})).await;
    let right =
        json!({ "verb": "list", "resource": "buckets", "group": "source.toolkit.fluxcd.io" });
    let [title, text] = ["title", "text"].map(|part| {
        let key = format!("kube.object.refusal.foreign.{part}");
        words(&harness, &key, &right)
    });
    let told = json!({ "kind": "Bucket", "text": text });
    let told = words(&harness, "kube.object.missed", &told);
    assert_eq!(
        (&page["notice"]["title"], &page["notice"]["text"]),
        (&json!(title), &json!(told))
    );
    assert_eq!(page["notes"], Value::Null);
    let searched = list(&harness, SOURCES, json!({ "search": "web" })).await;
    assert_eq!(
        (&searched["notice"], &searched["notes"]),
        (&Value::Null, &json!([told]))
    );
    harness.finish().await;
}

#[tokio::test]
async fn hidden_rows_keep_the_table_of_a_section_that_lacks_a_kind() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/apis/source.toolkit.fluxcd.io/v1/buckets" => Answer::Json(403, json!({})),
        _ if !seen.query.contains("includeObject") => Answer::Json(200, json!({ "items": [] })),
        "/apis/source.toolkit.fluxcd.io/v1/gitrepositories" => table(
            &["Name"],
            &[row("kube-system", "base", json!(["base"]))],
            "",
        ),
        _ => Answer::Json(404, json!({ "message": "not found" })),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let page = list(&harness, SOURCES, json!({})).await;
    let right =
        json!({ "verb": "list", "resource": "buckets", "group": "source.toolkit.fluxcd.io" });
    let text = words(&harness, "kube.object.refusal.foreign.text", &right);
    let missed = json!({ "kind": "Bucket", "text": text });
    let missed = words(&harness, "kube.object.missed", &missed);
    let hidden = words(&harness, "kube.object.system", &json!({ "count": 1 }));
    assert_eq!(
        (&page["total"], &page["notice"], &page["notes"]),
        (&json!(0), &Value::Null, &json!([missed, hidden]))
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_address_of_a_provider_and_the_path_of_a_receiver_stay_out_of_the_list() {
    let fake = Fake::start(|seen| {
        let columns = ["Name", "Ready", "Status", "Address"];
        let cells = |name: &str| json!([name, "True", "path: /hook/hunter2", "https://c/hunter2"]);
        match seen.path.as_str() {
            "/apis/notification.toolkit.fluxcd.io/v1/providers" => {
                table(&columns, &[row("shop", "chat", cells("chat"))], "")
            }
            "/apis/notification.toolkit.fluxcd.io/v1/receivers" => {
                table(&columns, &[row("shop", "git", cells("git"))], "")
            }
            _ => Answer::Json(404, json!({ "message": "not found" })),
        }
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let page = list(&harness, "kube.notification.list", json!({})).await;
    assert_eq!(names(rows(&page)), ["chat", "git"]);
    assert_eq!(rows(&page)[1]["ready"], json!("ready"));
    assert!(!page.to_string().contains("hunter2"), "{page}");
    harness.finish().await;
}

#[tokio::test]
async fn chosen_namespaces_leave_the_classes_open_and_the_volumes_closed() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/apis/scheduling.k8s.io/v1/priorityclasses" => {
            let rows = [row("", "urgent", json!(["urgent", 1000, false, "3d"]))];
            table(&["Name", "Value", "Global-Default", "Age"], &rows, "")
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    });
    let harness = seeded().await;
    attach(&harness, &fake, "view", "[\"shop\"]").await;

    let outside = ["title", "text"].map(|part| {
        let key = format!("kube.object.refusal.outside.{part}");
        words(&harness, &key, &json!({}))
    });
    for function in ["kube.volume.list", "kube.cluster_role_binding.list"] {
        let closed = list(&harness, function, json!({})).await;
        assert_eq!(
            json!(["title", "text"].map(|part| &closed["notice"][part])),
            json!(outside),
            "{function}"
        );
    }
    assert!(fake.seen().is_empty());
    let classes = list(&harness, "kube.priority_class.list", json!({})).await;
    let object = format!("{PRODUCTION}/priority_class//urgent");
    let first = &rows(&classes)[0];
    assert_eq!(
        [&first["object"], &first["value"], &first["globalDefault"]],
        [&json!(object), &json!(1000), &json!(false)]
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_namespaces_of_one_cluster_are_offered_for_the_filter() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "work", "[\"shop\"]").await;
    let values = |choices: &Value| -> Vec<String> {
        rows(choices)
            .iter()
            .map(|choice| serde_json::from_value(choice["value"].clone()).expect("a value"))
            .collect()
    };

    let named = list(
        &harness,
        NAMESPACES,
        json!({ "values": ["shop", "Not one"] }),
    )
    .await;
    assert_eq!(values(&named), ["shop"]);
    assert!(fake.seen().is_empty());
    let first = list(&harness, NAMESPACES, json!({ "limit": 2 })).await;
    assert_eq!(values(&first), ["back", "front"]);
    assert_eq!(first["more"], json!(true));
    let next = json!({ "limit": 2, "cursor": "front" });
    let next = list(&harness, NAMESPACES, next).await;
    assert_eq!(values(&next), ["kube-system", "shop"]);
    assert_eq!(next["more"], json!(false));
    let found = list(&harness, NAMESPACES, json!({ "search": "SYS" })).await;
    assert_eq!(values(&found), ["kube-system"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_list_needs_an_admin_and_a_cluster_and_closes_with_the_clusters() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;
    let code = |reply: &Reply| reply.error().map(|error| error.code);

    for function in [
        CONFIG_MAPS,
        INGRESSES,
        PODS,
        SERVICES,
        NAMESPACES,
        "kube.node.list",
        "kube.namespace.list",
        "kube.event.list",
    ] {
        let bare = harness.call(Who::Admin, function, json!({})).await;
        assert_eq!(code(&bare), Some(ErrorCode::Validation), "{function}");
        for unknown in [json!("00000000000000000000000009"), json!("../1"), json!(7)] {
            let params = json!({ "scope": { "cluster": unknown } });
            let empty = harness.call(Who::Admin, function, params).await;
            assert_eq!(data(&empty)["data"], json!([]), "{function} {unknown}");
            assert_eq!(data(&empty)["notes"], Value::Null, "{function} {unknown}");
        }
        let params = json!({ "scope": { "cluster": PRODUCTION } });
        let reseller = harness.call(Who::Reseller, function, params).await;
        assert!(reseller.error().is_some(), "{function}");
    }
    let off = json!({ "ids": ["kube.cluster"] });
    data(&harness.call(Who::Admin, "keel.component.off", off).await);
    for function in [
        CONFIG_MAPS,
        INGRESSES,
        PODS,
        SERVICES,
        NAMESPACES,
        "kube.node.list",
        "kube.namespace.list",
        "kube.event.list",
    ] {
        let closed = asked(&harness, function, json!({})).await;
        let key = closed.error().map(|error| error.key.as_str());
        assert_eq!(key, Some("keel.error.component_off"), "{function}");
    }
    assert!(fake.seen().is_empty());
    harness.finish().await;
}
