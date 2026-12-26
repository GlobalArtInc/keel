use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::types::Scope;
use keel_kube_chart_store::api::{ChartFiles, Fetched, FileFault, Login, Repository};
use keel_testkit::{Harness, Who, tokio};
use tokio::sync::Semaphore;

use crate::fake::{Answer, Fake};
use crate::flux::discovered;
use crate::objects::words;
use crate::poll::{eventually, run};
use crate::reads::{except, only, reading};
use crate::support::{
    JOURNALIST, PRODUCTION, STAGING, attach, booted_with, data, execute, journal, names, planted,
    rows,
};

const CREATE: &str = "kube.chart.repository.create";
const EDIT: &str = "kube.chart.repository.edit";
const REFRESH: &str = "kube.chart.repository.refresh";
const DELETE: &str = "kube.chart.repository.delete";
const GET: &str = "kube.chart.repository.get";
const REPOSITORIES: &str = "kube.chart.repository.list";
const CHARTS: &str = "kube.chart.list";
const CHART: &str = "kube.chart.get";
const FLUX: &str = "kube.chart.flux";
const RELEASES: &str = "kube.release.list";
const JOB: &str = "kube.chart.refresh";
const RELEASE_POLL: &str = "kube.release.poll";
const EXPORT: &str = "/api/v1/x/keel/export";
const PASSWORD: &str = "hunter2-of-the-charts";
const ETAG: &str = "\"first\"";

static SHELF: LazyLock<Arc<Shelf>> = LazyLock::new(Arc::default);
static GATE: Semaphore = Semaphore::const_new(0);

static LIBRARIAN: ModuleDef = ModuleDef {
    id: "librarian",
    version: "0.1.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.provide::<dyn ChartFiles>(SHELF.clone());
        Ok(())
    },
};

#[derive(Clone)]
enum Kept {
    Index(String),
    Chart(Vec<String>, Option<String>),
    Held(String),
    HeldSame,
    Same,
    Fault(FileFault),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Asked {
    etag: Option<String>,
    login: Option<(String, String)>,
}

#[derive(Default)]
struct Shelf {
    kept: Mutex<BTreeMap<String, Kept>>,
    asked: Mutex<Vec<(String, Asked)>>,
}

impl Shelf {
    fn asked(&self, place: String, etag: Option<&str>, login: Option<&Login>) {
        let asked = Asked {
            etag: etag.map(str::to_owned),
            login: login.map(|login| (login.user().to_owned(), login.password().to_owned())),
        };
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((place, asked));
    }

    fn kept(&self, place: &str) -> Option<Kept> {
        self.kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(place)
            .cloned()
    }
}

#[async_trait]
impl ChartFiles for Shelf {
    async fn admits(&self, url: &str) -> Result<(), FileFault> {
        if url.starts_with("https://closed.") {
            Err(FileFault::Forbidden)
        } else if url.starts_with("https://silent.") {
            Err(FileFault::Unreachable)
        } else {
            Ok(())
        }
    }

    async fn file(
        &self,
        url: &str,
        etag: Option<&str>,
        login: Option<&Login>,
    ) -> Result<Fetched, FileFault> {
        self.asked(url.to_owned(), etag, login);
        let text = match self.kept(url) {
            Some(Kept::Index(text)) => text,
            Some(Kept::Held(text)) => {
                GATE.acquire().await.expect("the gate").forget();
                text
            }
            Some(Kept::HeldSame) => {
                GATE.acquire().await.expect("the gate").forget();
                return Ok(Fetched::NotModified);
            }
            Some(Kept::Same) => return Ok(Fetched::NotModified),
            Some(Kept::Fault(fault)) => return Err(fault),
            Some(Kept::Chart(..)) | None => return Err(FileFault::NotFound),
        };
        let path = std::env::temp_dir().join(Id::generate().to_string());
        std::fs::write(&path, text).expect("the index is written");
        let body = std::fs::File::open(&path).expect("the index is opened");
        std::fs::remove_file(&path).expect("the index is unlinked");
        Ok(Fetched::File {
            etag: Some(ETAG.to_owned()),
            body,
        })
    }

    async fn tags(
        &self,
        repository: &Repository,
        login: Option<&Login>,
    ) -> Result<Vec<String>, FileFault> {
        let place = format!("oci://{repository}");
        self.asked(place.clone(), None, login);
        match self.kept(&place) {
            Some(Kept::Chart(tags, _)) => Ok(tags),
            Some(Kept::Fault(fault)) => Err(fault),
            _ => Err(FileFault::NotFound),
        }
    }

    async fn config(
        &self,
        repository: &Repository,
        tag: &str,
        login: Option<&Login>,
    ) -> Result<Option<Vec<u8>>, FileFault> {
        let place = format!("oci://{repository}");
        self.asked(format!("{place}:{tag}"), None, login);
        match self.kept(&place) {
            Some(Kept::Chart(_, config)) => Ok(config.map(String::into_bytes)),
            _ => Err(FileFault::NotFound),
        }
    }
}

fn place_of(url: &str) -> String {
    if url.starts_with("oci://") {
        url.to_owned()
    } else {
        format!("{url}/index.yaml")
    }
}

fn keeps(url: &str, kept: Kept) {
    SHELF
        .kept
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(place_of(url), kept);
}

fn asked(url: &str) -> Vec<Asked> {
    let url = place_of(url);
    SHELF
        .asked
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(place, _)| *place == url)
        .map(|(_, asked)| asked.clone())
        .collect()
}

fn index(charts: &[(&str, &[&str])]) -> Kept {
    Kept::Index(text(charts))
}

fn text(charts: &[(&str, &[&str])]) -> String {
    let mut text = "apiVersion: v1\nentries:\n".to_owned();
    for (name, versions) in charts {
        text.push_str(&format!("  {name}:\n"));
        for version in *versions {
            text.push_str(&format!(
                "    - version: {version}\n      created: \"2026-12-01T10:00:00Z\"\n"
            ));
        }
    }
    text
}

fn opened(name: &str, url: &str) -> Value {
    json!({ "name": name, "kind": "index", "url": url })
}

async fn shelved() -> Harness {
    booted_with([&JOURNALIST, &LIBRARIAN]).await
}

async fn added(harness: &Harness, name: &str, url: &str, kept: Kept) -> String {
    keeps(url, kept);
    let id = saved(harness, CREATE, opened(name, url)).await;
    settled(harness).await;
    id
}

async fn saved(harness: &Harness, func: &str, params: Value) -> String {
    let reply = harness.call(Who::Admin, func, params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

async fn settled(harness: &Harness) {
    eventually("the queue is empty", async || {
        let queued = "SELECT id FROM kube_chart_repository WHERE queued_at IS NOT NULL";
        harness.database().rows(queued).await.is_empty()
    })
    .await;
}

async fn refused(harness: &Harness, func: &str, params: Value) -> (String, String) {
    let reply = harness.call(Who::Admin, func, params).await;
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("{func} answered {:?}", reply.data()));
    let said = format!("{error:?}");
    assert!(!said.contains(PASSWORD), "{said}");
    match error.fields.as_slice() {
        [field] => (field.path.clone(), field.key.clone().unwrap_or_default()),
        _ => (String::new(), error.key.clone()),
    }
}

fn at(field: &str, key: &str) -> (String, String) {
    (
        field.to_owned(),
        format!("kube.chart.repository.error.{key}"),
    )
}

async fn standing(harness: &Harness) -> Vec<String> {
    let standing = "SELECT concat_ws('|', name, state, coalesce(error, '-'), charts)
        FROM kube_chart_repository ORDER BY name";
    harness.database().rows(standing).await
}

async fn stored(harness: &Harness) -> Vec<String> {
    let stored = "SELECT concat_ws('|', name, version, jsonb_array_length(versions),
        CASE WHEN versions_cut THEN 'cut' END)
        FROM kube_chart ORDER BY name";
    harness.database().rows(stored).await
}

#[tokio::test]
async fn a_repository_is_read_when_it_is_added_and_only_it_is_told_the_password() {
    let harness = shelved().await;
    let url = "https://told.example.com/stable";
    keeps(url, index(&[("shop", &["1.0.0", "1.1.0"])]));
    let mut given = opened("partner", &format!("{url}/"));
    given["login"] = json!("ci");
    given["password"] = json!(PASSWORD);
    let id = saved(&harness, CREATE, given).await;
    settled(&harness).await;
    assert_eq!(standing(&harness).await, ["partner|ready|-|1"]);
    assert_eq!(stored(&harness).await, ["shop|1.1.0|2"]);
    let login = Some(("ci".to_owned(), PASSWORD.to_owned()));
    assert_eq!(asked(url), [Asked { etag: None, login }]);

    let form = harness
        .call(Who::Admin, GET, json!({ "id": id.as_str() }))
        .await;
    let form = data(&form).clone();
    assert_eq!(
        form,
        json!({ "id": id, "name": "partner", "kind": "index", "url": url, "login": "ci",
                "hasPassword": true })
    );
    let mut said = vec![form.to_string(), format!("{:?}", journal())];
    let http = harness.http().await;
    for format in ["csv", "json"] {
        let body = json!({ "func": REPOSITORIES, "format": format });
        let exported = http.post(Who::Admin, EXPORT, &body).await;
        assert!(exported.body.contains(url), "{exported:?}");
        said.push(exported.body);
    }
    http.stop().await.expect("the server stops");
    let sealed = harness
        .database()
        .rows("SELECT password_sealed FROM kube_chart_repository")
        .await
        .remove(0);
    for text in said {
        assert!(!text.contains(PASSWORD), "{text}");
        assert!(!text.contains(&sealed), "{text}");
    }
    assert!(!sealed.contains(PASSWORD));
    harness.finish().await;
}

#[tokio::test]
async fn what_a_repository_may_not_be_is_said_by_its_field() {
    let harness = shelved().await;
    let url = "https://refused.example.com";
    let known = added(&harness, "known", url, index(&[])).await;
    let with = |changes: Value| {
        let mut params = opened("other", "https://other.example.com");
        for (name, value) in changes.as_object().expect("an object") {
            params[name] = value.clone();
        }
        params
    };
    for (changes, expected) in [
        (
            json!({ "kind": "oci", "url": "oci://other.example.com/shop:1.0.0" }),
            at("url", "oci"),
        ),
        (json!({ "kind": "oci" }), at("url", "oci")),
        (
            json!({ "url": "oci://other.example.com/shop" }),
            at("url", "url"),
        ),
        (
            json!({ "kind": "oci", "url": "oci://closed.example.com/shop" }),
            at("url", "forbidden"),
        ),
        (json!({ "name": " " }), at("name", "name")),
        (json!({ "name": "known" }), at("name", "name_taken")),
        (
            json!({ "url": "http://other.example.com" }),
            at("url", "url"),
        ),
        (json!({ "url": format!("{url}/") }), at("url", "url_taken")),
        (
            json!({ "url": "https://closed.example.com" }),
            at("url", "forbidden"),
        ),
        (json!({ "login": "ci" }), at("password", "password")),
        (json!({ "password": PASSWORD }), at("login", "login")),
        (
            json!({ "login": "c:i", "password": PASSWORD }),
            at("login", "login"),
        ),
    ] {
        let answer = refused(&harness, CREATE, with(changes.clone())).await;
        assert_eq!(answer, expected, "{changes}");
    }
    for url in [
        format!("https://ci:{PASSWORD}@other.example.com"),
        format!("https://ci:{PASSWORD}/#@other.example.com"),
        format!("ci:{PASSWORD}@other.example.com"),
        format!("oci://ci:{PASSWORD}@other.example.com/shop"),
    ] {
        let edited = json!({ "id": known, "name": "known", "url": url });
        for (func, params) in [(CREATE, with(json!({ "url": url }))), (EDIT, edited)] {
            assert_eq!(
                refused(&harness, func, params).await,
                at("url", "credentials")
            );
        }
    }
    let audited = format!("{:?}", journal());
    assert!(
        audited.contains("https://***@other.example.com"),
        "{audited}"
    );
    assert!(!audited.contains(PASSWORD), "{audited}");
    saved(
        &harness,
        CREATE,
        opened("silent", "https://silent.example.com"),
    )
    .await;
    execute(
        &harness,
        "INSERT INTO kube_chart_repository (id, name, kind, url, state, created_at, updated_at)
         SELECT 'filler-' || n, 'filler-' || n, 'index', 'https://filler.example.com/' || n, 'new', now(), now()
         FROM generate_series(3, 20) AS n",
    )
    .await;
    assert_eq!(
        refused(&harness, CREATE, with(json!({}))).await,
        at("", "full")
    );
    harness.finish().await;
}

#[tokio::test]
async fn another_host_takes_the_password_anew_and_another_address_forgets_the_etag() {
    let harness = shelved().await;
    let url = "https://moved.example.com/a";
    keeps(url, index(&[("shop", &["1.0.0"])]));
    let mut given = opened("moved", url);
    given["login"] = json!("ci");
    given["password"] = json!(PASSWORD);
    let id = saved(&harness, CREATE, given).await;
    settled(&harness).await;
    let edited =
        |name: &str, url: &str| json!({ "id": id, "name": name, "url": url, "login": "ci" });

    saved(&harness, EDIT, edited("renamed", url)).await;
    settled(&harness).await;
    assert_eq!(asked(url).len(), 1);

    keeps(url, Kept::Same);
    saved(&harness, REFRESH, json!({ "id": id })).await;
    settled(&harness).await;
    assert_eq!(asked(url)[1].etag.as_deref(), Some(ETAG));
    assert_eq!(stored(&harness).await, ["shop|1.0.0|1"]);

    for elsewhere in [
        "https://else.example.com/a",
        "https://moved.example.com:8443/a",
    ] {
        assert_eq!(
            refused(&harness, EDIT, edited("renamed", elsewhere)).await,
            at("password", "retype"),
            "{elsewhere}"
        );
    }

    let beside = "https://moved.example.com/b";
    keeps(beside, index(&[("shop", &["2.0.0"])]));
    saved(&harness, EDIT, edited("renamed", beside)).await;
    settled(&harness).await;
    let login = Some(("ci".to_owned(), PASSWORD.to_owned()));
    assert_eq!(asked(beside), [Asked { etag: None, login }]);
    assert_eq!(stored(&harness).await, ["shop|2.0.0|1"]);

    let mut open = edited("renamed", beside);
    open["login"] = json!("");
    saved(&harness, EDIT, open).await;
    settled(&harness).await;
    let bare = Asked {
        etag: None,
        login: None,
    };
    assert_eq!(asked(beside)[1], bare);
    harness.finish().await;
}

fn chart(tags: &[&str], config: Option<&str>) -> Kept {
    let tags = tags.iter().map(|tag| (*tag).to_owned()).collect();
    Kept::Chart(tags, config.map(str::to_owned))
}

#[tokio::test]
async fn a_chart_in_a_registry_is_read_by_its_tags_and_its_newest_version_describes_it() {
    let harness = shelved().await;
    let url = "oci://registry.example.com/charts/shop";
    let config = "{\"name\":\"shop\",\"version\":\"9.9.9\",\"appVersion\":\"v3\",\"description\":\"Takes orders\"}";
    let tags = ["1.0.0", "latest", "1.1.0_build.2", "2.0.0-rc.1"];
    keeps(url, chart(&tags, Some(config)));
    let mut given = opened("registry", "oci://Registry.example.com/charts/shop/");
    given["kind"] = json!("oci");
    given["login"] = json!("ci");
    given["password"] = json!(PASSWORD);
    let id = saved(&harness, CREATE, given).await;
    settled(&harness).await;
    assert_eq!(standing(&harness).await, ["registry|ready|-|1"]);
    assert_eq!(stored(&harness).await, ["shop|1.1.0+build.2|3"]);
    let known = Asked {
        etag: None,
        login: Some(("ci".to_owned(), PASSWORD.to_owned())),
    };
    let newest = format!("{url}:1.1.0_build.2");
    assert_eq!(asked(url), std::slice::from_ref(&known));
    assert_eq!(asked(&newest), std::slice::from_ref(&known));

    let shown = chart_of(&harness, "shop").await;
    let shown = harness
        .call(Who::Admin, CHART, json!({ "id": shown }))
        .await;
    let shown = data(&shown);
    assert_eq!(shown["chart"]["appVersion"], json!("v3"));
    assert_eq!(shown["chart"]["description"], json!("Takes orders"));
    assert_eq!(shown["chart"]["changedAt"], Value::Null);
    assert_eq!(shown["versions"][2]["version"], json!("1.0.0"));
    let command = shown["command"].as_str().expect("a command");
    let first = format!("helm upgrade --install shop {url} \\\n  --version 1.1.0+build.2 \\\n");
    assert!(command.starts_with(&first), "{command}");
    assert_eq!(shown["repository"]["kind"], json!("oci"));
    assert_eq!(shown["repository"]["needsLogin"], json!(true));
    let told = shown.to_string();
    assert!(!told.contains("\"ci\"") && !told.contains(PASSWORD));

    harness.clock().advance(TimeDelta::hours(6));
    run(&harness, JOB).await;
    settled(&harness).await;
    assert_eq!(asked(url).len(), 2);

    let edited = |url: &str| json!({ "id": id, "name": "registry", "url": url, "login": "ci" });
    for (elsewhere, expected) in [
        (
            "oci://other.example.com/charts/shop",
            at("password", "retype"),
        ),
        ("https://registry.example.com/charts/shop", at("url", "oci")),
    ] {
        assert_eq!(refused(&harness, EDIT, edited(elsewhere)).await, expected);
    }
    let beside = "oci://registry.example.com/charts/cart";
    keeps(beside, chart(&["0.1.0"], Some("{\"name\":\"cart\"}")));
    saved(&harness, EDIT, edited(beside)).await;
    settled(&harness).await;
    assert_eq!(asked(beside), [known]);
    assert_eq!(stored(&harness).await, ["cart|0.1.0|1"]);
    harness.finish().await;
}

#[tokio::test]
async fn what_is_wrong_with_a_chart_in_a_registry_is_said_by_its_code() {
    let harness = shelved().await;
    let url = "oci://unread.example.com/charts/shop";
    keeps(url, chart(&["1.0.0"], Some("{\"name\":\"shop\"}")));
    let mut given = opened("unread", url);
    given["kind"] = json!("oci");
    let id = saved(&harness, CREATE, given).await;
    settled(&harness).await;
    for (kept, code) in [
        (Kept::Fault(FileFault::NotFound), "no_chart"),
        (Kept::Fault(FileFault::NotFile), "not_registry"),
        (Kept::Fault(FileFault::TooManyTags), "too_many_tags"),
        (Kept::Fault(FileFault::LoginWrong), "login_wrong"),
        (chart(&["latest"], None), "no_versions"),
        (chart(&["1.0.0"], None), "not_chart"),
        (chart(&["1.0.0"], Some("[]")), "not_chart"),
        (chart(&["1.0.0"], Some("{\"name\":\"--set\"}")), "not_chart"),
    ] {
        keeps(url, kept);
        saved(&harness, REFRESH, json!({ "id": id })).await;
        settled(&harness).await;
        assert_eq!(standing(&harness).await, [format!("unread|error|{code}|1")]);
        assert_eq!(stored(&harness).await, ["shop|1.0.0|1"]);
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_new_index_replaces_the_former_charts_and_a_failure_keeps_them() {
    let harness = shelved().await;
    let url = "https://replaced.example.com";
    let id = added(
        &harness,
        "replaced",
        url,
        index(&[("gone", &["1.0.0"]), ("stays", &["1.0.0"])]),
    )
    .await;
    let kept = "SELECT id FROM kube_chart WHERE name = 'stays'";
    let known = harness.database().rows(kept).await;

    for (kept, state) in [
        (Kept::Fault(FileFault::LoginWrong), "login_wrong"),
        (Kept::Index("just text".to_owned()), "not_index"),
    ] {
        keeps(url, kept);
        saved(&harness, REFRESH, json!({ "id": id })).await;
        settled(&harness).await;
        assert_eq!(
            standing(&harness).await,
            [format!("replaced|error|{state}|2")]
        );
        assert_eq!(stored(&harness).await, ["gone|1.0.0|1", "stays|1.0.0|1"]);
    }

    keeps(url, index(&[("stays", &["1.0.0", "1.2.0"])]));
    saved(&harness, REFRESH, json!({ "id": id })).await;
    settled(&harness).await;
    assert_eq!(standing(&harness).await, ["replaced|ready|-|1"]);
    assert_eq!(stored(&harness).await, ["stays|1.2.0|2"]);
    assert_eq!(harness.database().rows(kept).await, known);
    harness.finish().await;
}

#[tokio::test]
async fn what_comes_for_a_deleted_or_a_moved_repository_is_not_written() {
    let harness = shelved().await;
    let [gone, left, new] =
        ["gone", "left", "new"].map(|place| format!("https://held.example.com/{place}"));
    keeps(&gone, Kept::Held(text(&[("gone", &["1.0.0"])])));
    keeps(&left, Kept::Held(text(&[("left", &["1.0.0"])])));
    keeps(&new, index(&[("new", &["1.0.0"])]));

    let id = saved(&harness, CREATE, opened("gone", &gone)).await;
    eventually("the first one is asked", async || asked(&gone).len() == 1).await;
    let reply = harness
        .call(Who::Admin, DELETE, json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&reply)["deleted"], json!(1));
    let id = saved(&harness, CREATE, opened("moved", &left)).await;
    GATE.add_permits(1);

    eventually("the second one is asked", async || asked(&left).len() == 1).await;
    assert_eq!(stored(&harness).await, Vec::<String>::new());
    let params = json!({ "id": id, "name": "moved", "url": new });
    saved(&harness, EDIT, params).await;
    GATE.add_permits(1);
    settled(&harness).await;
    assert_eq!(standing(&harness).await, ["moved|ready|-|1"]);
    assert_eq!(stored(&harness).await, ["new|1.0.0|1"]);

    keeps(&new, Kept::HeldSame);
    saved(&harness, REFRESH, json!({ "id": id })).await;
    eventually("the third one is asked", async || asked(&new).len() == 2).await;
    for url in [&left, &new] {
        let params = json!({ "id": id, "name": "moved", "url": url });
        saved(&harness, EDIT, params).await;
    }
    keeps(&new, index(&[("new", &["1.0.0"])]));
    GATE.add_permits(1);
    settled(&harness).await;
    assert_eq!(standing(&harness).await, ["moved|ready|-|1"]);
    assert_eq!(stored(&harness).await, ["new|1.0.0|1"]);
    harness.finish().await;
}

#[tokio::test]
async fn another_address_drops_the_former_charts_at_once_and_another_login_keeps_them() {
    let harness = shelved().await;
    let url = "https://dropped.example.com/a";
    let id = added(&harness, "dropped", url, index(&[("shop", &["1.0.0"])])).await;
    keeps(url, Kept::Fault(FileFault::LoginWrong));
    let given =
        json!({ "id": id, "name": "dropped", "url": url, "login": "ci", "password": PASSWORD });
    saved(&harness, EDIT, given).await;
    settled(&harness).await;
    assert_eq!(standing(&harness).await, ["dropped|error|login_wrong|1"]);
    assert_eq!(stored(&harness).await, ["shop|1.0.0|1"]);

    let elsewhere = "https://dropped.example.com/b";
    keeps(elsewhere, Kept::Fault(FileFault::NotFound));
    let given = json!({ "id": id, "name": "dropped", "url": elsewhere });
    saved(&harness, EDIT, given).await;
    assert_eq!(stored(&harness).await, Vec::<String>::new());
    settled(&harness).await;
    assert_eq!(standing(&harness).await, ["dropped|error|not_found|0"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_list_without_charts_says_whether_a_repository_is_missing_unread_or_failed() {
    let harness = shelved().await;
    let said = async |params: Value| {
        let page = data(&harness.call(Who::Admin, CHARTS, params).await).clone();
        (page["notice"].clone(), page["notes"].clone())
    };
    assert_eq!(said(json!({})).await, (Value::Null, Value::Null));

    execute(
        &harness,
        "INSERT INTO kube_chart_repository (id, name, kind, url, state, created_at, updated_at)
         VALUES ('slow', 'slow', 'index', 'https://slow.example.com', 'new', now(), now())",
    )
    .await;
    let waiting = "slow is waiting to be read.";
    let unread = json!({ "tone": "info", "title": "The charts are not read yet", "text": waiting });
    assert_eq!(said(json!({})).await, (unread, Value::Null));

    let denied = "https://broken.example.com";
    let id = added(
        &harness,
        "broken",
        denied,
        Kept::Fault(FileFault::LoginWrong),
    )
    .await;
    let failed = json!({
        "tone": "warning",
        "title": "broken was not read",
        "text": "Login not accepted",
        "open": { "label": "Edit repository", "screen": EDIT, "params": { "id": id } },
    });
    assert_eq!(said(json!({})).await, (failed, json!([waiting])));

    execute(
        &harness,
        "UPDATE kube_chart_repository SET state = 'ready', error = NULL, read_at = now()",
    )
    .await;
    let bare = json!({ "tone": "info", "title": "The repositories hold no charts" });
    assert_eq!(said(json!({})).await, (bare, Value::Null));

    let full = "https://full.example.com";
    added(&harness, "full", full, index(&[("shop", &["1.0.0"])])).await;
    let sought = json!({ "search": "nowhere" });
    assert_eq!(said(sought).await, (Value::Null, Value::Null));
    harness.finish().await;
}

#[tokio::test]
async fn every_hour_the_repositories_read_six_hours_ago_are_read_again() {
    let harness = shelved().await;
    let url = "https://hourly.example.com";
    added(&harness, "hourly", url, index(&[("shop", &["1.0.0"])])).await;
    for (hours, times) in [(5, 1), (2, 2)] {
        harness.clock().advance(TimeDelta::hours(hours));
        run(&harness, JOB).await;
        settled(&harness).await;
        assert_eq!(asked(url).len(), times, "after {hours} hours more");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_failing_repository_is_tried_after_longer_and_longer_pauses_and_at_once_when_asked() {
    let harness = shelved().await;
    let url = "https://paused.example.com";
    let id = added(&harness, "paused", url, Kept::Fault(FileFault::Unreachable)).await;
    for (step, (hours, times)) in [
        (1, 2),
        (1, 2),
        (1, 3),
        (3, 3),
        (1, 4),
        (5, 4),
        (1, 5),
        (5, 5),
        (1, 6),
    ]
    .into_iter()
    .enumerate()
    {
        harness.clock().advance(TimeDelta::hours(hours));
        run(&harness, JOB).await;
        settled(&harness).await;
        assert_eq!(asked(url).len(), times, "step {step}");
    }
    saved(&harness, REFRESH, json!({ "id": id })).await;
    settled(&harness).await;
    assert_eq!(asked(url).len(), 7);

    keeps(url, index(&[("shop", &["1.0.0"])]));
    saved(&harness, REFRESH, json!({ "id": id })).await;
    settled(&harness).await;
    let failures = "SELECT failures::text FROM kube_chart_repository";
    assert_eq!(harness.database().rows(failures).await, ["0"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_repository_that_cannot_be_saved_leaves_the_queue_and_the_next_one_is_read() {
    let harness = shelved().await;
    execute(
        &harness,
        "ALTER TABLE kube_chart ADD CONSTRAINT kube_chart_refused CHECK (name <> 'refused')",
    )
    .await;
    let refused = index(&[("fine", &["1.0.0"]), ("refused", &["1.0.0"])]);
    added(&harness, "first", "https://unsaved.example.com", refused).await;
    let kept = index(&[("shop", &["1.0.0"])]);
    added(&harness, "second", "https://saved.example.com", kept).await;
    assert_eq!(
        standing(&harness).await,
        ["first|error|unsaved|0", "second|ready|-|1"]
    );
    assert_eq!(stored(&harness).await, ["shop|1.0.0|1"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_chart_says_that_some_of_its_versions_were_left_out() {
    let harness = shelved().await;
    let many: Vec<String> = (0..=1000).map(|minor| format!("1.{minor}.0")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let charts = index(&[("few", &["1.0.0"]), ("many", &many)]);
    added(&harness, "long", "https://long.example.com", charts).await;
    assert_eq!(
        stored(&harness).await,
        ["few|1.0.0|1", "many|1.1000.0|1000|cut"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_way_to_the_form_is_shown_only_to_who_may_change_the_repository() {
    let harness = shelved().await;
    let url = "https://closed-to-me.example.com";
    added(&harness, "mine", url, Kept::Fault(FileFault::LoginWrong)).await;
    let mut reader = harness.principal(Who::Admin).clone();
    for (reach, is_shown) in [
        (Scope::Full, true),
        (Scope::ReadOnly, false),
        (Scope::Functions(vec!["kube.chart.*".to_owned()]), true),
        (
            Scope::Functions(vec![CHARTS.to_owned(), REPOSITORIES.to_owned()]),
            false,
        ),
    ] {
        reader.scope = reach;
        for list in [CHARTS, REPOSITORIES] {
            let reply = harness.call_as_principal(&reader, list, json!({})).await;
            let notice = &data(&reply)["notice"];
            assert_eq!(notice["title"], json!("mine was not read"));
            assert_eq!(notice["open"].is_object(), is_shown, "{list}");
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_charts_say_where_they_are_installed_and_which_repository_was_not_read() {
    let harness = planted(shelved().await).await;
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_release (id, cluster_id, namespace, name, chart, chart_version, revision, status, seen_at)
             VALUES ('00000000000000000000000022', '{STAGING}', 'edge', 'edge', 'traefik', '38.0.0', 1, 'deployed', now()),
                    ('00000000000000000000000023', '{PRODUCTION}', 'shop', 'odd', 'odd', '7.0.0', 1, 'deployed', now())"
        ),
    )
    .await;
    let charts: &[(&str, &[&str])] = &[
        ("odd", &["1.0.0"]),
        ("spare", &["1.0.0"]),
        ("traefik", &["37.1.0", "38.0.0"]),
    ];
    let url = "https://installed.example.com";
    let id = added(&harness, "traefik", url, index(charts)).await;
    added(
        &harness,
        "partner",
        "https://denied.example.com",
        Kept::Fault(FileFault::LoginWrong),
    )
    .await;

    let installed = async |scope: Value| {
        let found = rows(&harness, CHARTS, json!({ "scope": scope })).await;
        assert_eq!(names(&found), ["odd", "spare", "traefik"]);
        assert!(found.iter().all(|row| row["repositoryId"] == json!(id)));
        found
            .iter()
            .map(|row| json!([row["installed"], row["installedText"]]))
            .collect::<Vec<_>>()
    };
    let nowhere = json!([null, null]);
    assert_eq!(
        installed(json!({ "cluster": PRODUCTION })).await,
        [
            json!(["unknown", "7.0.0"]),
            nowhere.clone(),
            json!(["outdated", "37.1.0, outdated"]),
        ]
    );
    assert_eq!(
        installed(json!({ "cluster": STAGING })).await,
        [
            nowhere.clone(),
            nowhere.clone(),
            json!(["newest", "38.0.0"])
        ]
    );
    assert_eq!(
        installed(json!({})).await[2],
        json!(["outdated", "2 releases, 1 outdated"])
    );
    let reply = harness.call(Who::Admin, CHARTS, json!({})).await;
    let footer = data(&reply)["footer"]
        .as_str()
        .expect("a footer")
        .to_owned();
    assert!(footer.contains("Installed: 2."), "{footer}");
    assert!(footer.contains("partner: Login not accepted."), "{footer}");
    let failed = rows(&harness, REPOSITORIES, json!({})).await;
    assert_eq!(failed[0]["stateText"], json!("Login not accepted"));

    reading(&harness, &except(&["ingress", "shop"])).await;
    assert_eq!(
        installed(json!({})).await,
        [
            nowhere.clone(),
            nowhere.clone(),
            json!(["newest", "38.0.0"])
        ]
    );
    let reply = harness.call(Who::Admin, CHARTS, json!({})).await;
    let footer = data(&reply)["footer"].as_str().expect("a footer");
    assert!(footer.contains("Installed: 1."), "{footer}");
    reading(&harness, &Value::Null).await;

    let off = json!({ "ids": ["kube.release"] });
    data(&harness.call(Who::Admin, "keel.component.off", off).await);
    assert_eq!(installed(json!({})).await, [&nowhere; 3].map(Value::clone));
    harness.finish().await;
}

async fn chart_of(harness: &Harness, name: &str) -> String {
    let found = format!("SELECT id FROM kube_chart WHERE name = '{name}'");
    harness.database().rows(&found).await.remove(0)
}

async fn page(harness: &Harness, chart: &str, cluster: &str) -> Value {
    let params = json!({ "id": chart, "cluster": cluster });
    data(&harness.call(Who::Admin, CHART, params).await).clone()
}

async fn footer(harness: &Harness, scope: Value) -> String {
    let params = json!({ "scope": scope });
    let reply = harness.call(Who::Admin, CHARTS, params).await;
    let footer = data(&reply)["footer"].as_str().expect("a footer");
    footer.to_owned()
}

async fn polled(harness: &Harness) -> Fake {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/api/v1/secrets" => Answer::Json(
            200,
            json!({ "kind": "PartialObjectMetadataList", "items": [] }),
        ),
        _ => Answer::Json(404, json!({ "message": "not found" })),
    });
    attach(harness, &fake, "view", "null").await;
    let opened = "UPDATE kube_cluster SET secrets = true, state = 'connected'";
    execute(harness, opened).await;
    run(harness, RELEASE_POLL).await;
    let nothing = words(
        harness,
        "kube.object.showing.nothing",
        &json!({ "name": "shop" }),
    );
    eventually("the releases are read", async || {
        let scope = json!({ "cluster": PRODUCTION, "namespaces": "shop" });
        let params = json!({ "scope": scope });
        let reply = harness.call(Who::Admin, RELEASES, params).await;
        data(&reply)["notes"] == json!([nothing])
    })
    .await;
    fake
}

#[tokio::test]
async fn a_chart_opens_with_its_versions_its_releases_and_the_command() {
    let harness = planted(shelved().await).await;
    execute(
        &harness,
        &format!(
            "UPDATE kube_cluster SET secrets = true, state = 'connected';
             INSERT INTO kube_release (id, cluster_id, namespace, name, chart, chart_version, revision, status, managed_by, seen_at)
             VALUES ('00000000000000000000000022', '{PRODUCTION}', 'edge', 'edge', 'traefik', '38.0.0', 1, 'deployed', 'flux', now()),
                    ('00000000000000000000000023', '{PRODUCTION}', 'lab', 'odd', 'traefik', '7.0.0', 1, 'deployed', NULL, now()),
                    ('00000000000000000000000024', '{STAGING}', 'far', 'far', 'traefik', '38.0.0', 1, 'deployed', NULL, now())"
        ),
    )
    .await;
    let url = "https://opened.example.com/a;b";
    let described = "apiVersion: v1\nentries:\n  traefik:\n  - version: 38.0.0\n    appVersion: v3.6\n    \
                     description: A proxy\n    home: https://proxy.example.com/\n    \
                     kubeVersion: '>=1.30'\n    created: '2026-12-01T10:00:00Z'\n  \
                     - version: 37.1.0\n  - version: 39.0.0-rc.1\n";
    let repository = added(&harness, "opened", url, Kept::Index(described.to_owned())).await;
    let id = chart_of(&harness, "traefik").await;

    let shown = page(&harness, &id, PRODUCTION).await;
    let release =
        |name: &str, namespace: &str, version: &str, state: &str, newest: Value, by: Value| {
            json!({ "title": name, "release": name, "namespace": namespace, "version": version,
                "state": state, "newest": newest, "managedBy": by })
        };
    let version = |version: &str, releases: Value| json!({ "version": version, "appVersion": null, "createdAt": null, "releases": releases });
    let mut newest = version("38.0.0", json!(["edge"]));
    newest["appVersion"] = json!("v3.6");
    newest["createdAt"] = json!("2026-12-01T10:00:00Z");
    let command = [
        "helm upgrade --install traefik traefik \\",
        "  --repo 'https://opened.example.com/a;b' \\",
        "  --version 38.0.0 \\",
        "  --namespace traefik --create-namespace",
    ]
    .join("\n");
    let expected = json!({
        "chart": {
            "id": id, "name": "traefik", "description": "A proxy", "version": "38.0.0",
            "appVersion": "v3.6", "kubeVersion": ">=1.30", "home": "https://proxy.example.com/",
            "deprecated": false, "changedAt": "2026-12-01T10:00:00Z",
        },
        "repository": { "id": repository, "name": "opened", "kind": "index", "needsLogin": false },
        "versions": [version("39.0.0-rc.1", json!([])), newest, version("37.1.0", json!(["traefik"]))],
        "versionsCut": false,
        "cluster": { "id": PRODUCTION, "name": "production" },
        "namespaces": { "shown": null, "read": null, "total": null },
        "refusal": null,
        "installed": [
            release("edge", "edge", "38.0.0", "newest", Value::Null, json!("flux")),
            release("odd", "lab", "7.0.0", "unknown", Value::Null, Value::Null),
            release("traefik", "ingress", "37.1.0", "outdated", json!("38.0.0"), Value::Null),
        ],
        "unread": 0,
        "everywhere": true,
        "command": command,
    });
    assert_eq!(shown, expected);

    let bare = harness
        .call(Who::Admin, CHART, json!({ "id": id.as_str() }))
        .await;
    let bare = data(&bare);
    assert_eq!(bare["cluster"], Value::Null);
    assert_eq!(bare["installed"], json!([]));
    let gone = harness
        .call(Who::Admin, CHART, json!({ "id": "gone" }))
        .await;
    assert_eq!(gone.error().expect("a refusal").key, "keel.error.not_found");
    harness.finish().await;
}

#[tokio::test]
async fn the_releases_of_a_chart_are_told_only_as_far_as_keel_and_the_reader_may_see_them() {
    let harness = planted(shelved().await).await;
    let url = "https://closed-releases.example.com";
    let charts: &[(&str, &[&str])] = &[("spare", &["1.0.0"]), ("traefik", &["37.1.0"])];
    added(&harness, "closed", url, index(charts)).await;
    let traefik = chart_of(&harness, "traefik").await;
    let spare = chart_of(&harness, "spare").await;
    let seen = async |chart: &str| {
        let shown = page(&harness, chart, PRODUCTION).await;
        let installed = shown["installed"].as_array().expect("the releases").len();
        (installed, shown["refusal"]["reason"].clone())
    };
    let off = "UPDATE kube_cluster SET secrets = false, namespaces = NULL, reads = NULL, state = 'connected', error = NULL";
    for (change, chart, expected) in [
        ("", &traefik, (0, json!("secrets_off"))),
        ("secrets = true", &traefik, (1, Value::Null)),
        ("secrets = true", &spare, (0, json!("silent"))),
        (
            "secrets = true, namespaces = '[\"shop\"]'",
            &traefik,
            (0, json!("silent")),
        ),
        (
            r#"secrets = true, reads = '{"mode":"only","namespaces":["ingress"]}'"#,
            &traefik,
            (1, Value::Null),
        ),
        (
            r#"secrets = true, reads = '{"mode":"except","namespaces":["ingress"]}'"#,
            &traefik,
            (0, json!("silent")),
        ),
        (
            r#"secrets = true, namespaces = '["shop"]', reads = '{"mode":"only","namespaces":["ingress"]}'"#,
            &traefik,
            (0, json!("nothing_read")),
        ),
        (
            "secrets = true, state = 'silent', error = 'kube.cluster.error.timeout: secret text'",
            &spare,
            (0, json!("silent")),
        ),
        (
            "secrets = true, state = 'silent', error = 'kube.cluster.error.timeout: secret text'",
            &traefik,
            (1, Value::Null),
        ),
    ] {
        execute(&harness, off).await;
        if !change.is_empty() {
            execute(&harness, &format!("UPDATE kube_cluster SET {change}")).await;
        }
        assert_eq!(seen(chart.as_str()).await, expected, "{change}");
    }
    let silent = page(&harness, &spare, PRODUCTION).await;
    let said = silent["refusal"]["text"].as_str().expect("a text");
    assert!(
        said.starts_with("The cluster did not answer in time"),
        "{said}"
    );
    assert!(!said.contains("secret text"), "{said}");

    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::Functions(vec!["kube.chart.*".to_owned()]);
    let params = json!({ "id": traefik, "cluster": PRODUCTION });
    let reply = harness.call_as_principal(&reader, CHART, params).await;
    let shown = data(&reply);
    assert_eq!(shown["chart"]["name"], json!("traefik"));
    assert_eq!(shown["cluster"], Value::Null);
    assert_eq!(shown["installed"], json!([]));
    harness.finish().await;
}

#[tokio::test]
async fn a_chart_is_called_absent_only_when_every_release_is_read_everywhere() {
    let harness = planted(shelved().await).await;
    let url = "https://absent.example.com";
    let charts: &[(&str, &[&str])] = &[("spare", &["1.0.0"]), ("traefik", &["37.1.0"])];
    added(&harness, "absent", url, index(charts)).await;
    let _fake = polled(&harness).await;
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_release (id, cluster_id, namespace, name, chart, chart_version, revision, status, seen_at)
             VALUES ('00000000000000000000000021', '{PRODUCTION}', 'ingress', 'traefik', 'traefik', '37.1.0', 1, 'deployed', now()),
                    ('00000000000000000000000022', '{PRODUCTION}', 'edge', 'traefik', 'traefik', '37.1.0', 1, 'deployed', now()),
                    ('00000000000000000000000023', '{PRODUCTION}', 'lab', 'late', '', '', 1, 'deployed', now()),
                    ('00000000000000000000000024', '{PRODUCTION}', 'lab', 'gone', '', '', 1, 'uninstalled', now()),
                    ('00000000000000000000000025', '{STAGING}', 'lab', 'far', '', '', 1, 'deployed', now())"
        ),
    )
    .await;
    for (chosen, chart, titles, unread, everywhere) in [
        (Value::Null, "spare", json!([]), 1, true),
        (
            Value::Null,
            "traefik",
            json!(["edge/traefik", "ingress/traefik"]),
            1,
            true,
        ),
        (except(&["lab"]), "spare", json!([]), 0, false),
        (except(&["edge"]), "traefik", json!(["traefik"]), 1, false),
    ] {
        reading(&harness, &chosen).await;
        let id = chart_of(&harness, chart).await;
        let shown = page(&harness, &id, PRODUCTION).await;
        assert_eq!(shown["refusal"], Value::Null, "{chosen} {chart}");
        let installed = shown["installed"].as_array().expect("the releases");
        let mut found: Vec<&Value> = installed.iter().map(|one| &one["title"]).collect();
        found.sort_by_key(|title| title.to_string());
        assert_eq!(json!(found), titles, "{chosen} {chart}");
        let listed = shown["versions"][0]["releases"].as_array();
        assert_eq!(listed.map(Vec::len), Some(found.len()), "{chosen} {chart}");
        assert!(listed.is_some_and(|listed| listed.iter().all(|title| found.contains(&title))));
        assert_eq!(shown["unread"], json!(unread), "{chosen} {chart}");
        assert_eq!(shown["everywhere"], json!(everywhere), "{chosen} {chart}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_chart_is_unread_and_not_absent_until_the_releases_of_a_new_cluster_are_read() {
    let harness = planted(shelved().await).await;
    let url = "https://unread.example.com";
    added(&harness, "unread", url, index(&[("spare", &["1.0.0"])])).await;
    let spare = chart_of(&harness, "spare").await;
    execute(
        &harness,
        "DELETE FROM kube_release; UPDATE kube_cluster SET secrets = true, state = 'connected'",
    )
    .await;
    let clusters = json!({ "clusters": "production" });
    let unread = words(&harness, "kube.release.note.unread", &clusters);
    let told = async || {
        let shown = page(&harness, &spare, PRODUCTION).await;
        let footer = footer(&harness, json!({ "cluster": PRODUCTION })).await;
        let params = json!({ "scope": { "cluster": PRODUCTION } });
        let releases = harness.call(Who::Admin, RELEASES, params).await;
        (
            shown["refusal"]["reason"].clone(),
            footer.contains(&unread),
            data(&releases)["notice"]["text"].clone(),
        )
    };
    assert_eq!(told().await, (json!("silent"), true, json!(unread)));
    let _fake = polled(&harness).await;
    assert_eq!(told().await, (Value::Null, false, Value::Null));
    harness.finish().await;
}

#[tokio::test]
async fn the_charts_count_only_the_releases_of_the_namespaces_chosen_in_the_menu() {
    let harness = planted(shelved().await).await;
    let charts: &[(&str, &[&str])] = &[
        ("cilium", &["1.18.0"]),
        ("traefik", &["37.1.0"]),
        ("web", &["2.0.0"]),
    ];
    added(
        &harness,
        "chosen",
        "https://chosen.example.com",
        index(charts),
    )
    .await;
    let web = chart_of(&harness, "web").await;
    let _fake = polled(&harness).await;
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_release (id, cluster_id, namespace, name, chart, chart_version, revision, status, seen_at)
             VALUES ('00000000000000000000000021', '{PRODUCTION}', 'ingress', 'traefik', 'traefik', '37.1.0', 1, 'deployed', now()),
                    ('00000000000000000000000022', '{PRODUCTION}', 'kube-system', 'cilium', 'cilium', '1.18.0', 1, 'deployed', now()),
                    ('00000000000000000000000023', '{PRODUCTION}', 'shop', 'web', 'web', '2.0.0', 1, 'deployed', now())"
        ),
    )
    .await;
    let count = |count: usize| {
        let params = json!({ "count": count });
        words(&harness, "kube.object.showing.count", &params)
    };
    let refusal = |reason: &str| {
        let key = format!("kube.object.refusal.{reason}.text");
        words(&harness, &key, &json!({}))
    };
    let none = Value::Null;
    let own = "namespaces = '[\"ingress\"]', reads = NULL";
    let without = format!("namespaces = NULL, reads = '{}'", except(&["shop"]));
    let all = "namespaces = NULL, reads = NULL";
    for (change, chosen, charts, said, shown, installed, reason) in [
        (all, none.clone(), 3, None, none.clone(), 1, none.clone()),
        (
            all,
            json!("ingress,kube-system"),
            2,
            Some(count(2)),
            json!(2),
            0,
            none.clone(),
        ),
        (
            all,
            json!("shop"),
            1,
            Some(count(1)),
            json!(1),
            1,
            none.clone(),
        ),
        (
            own,
            json!("shop"),
            0,
            Some(refusal("outside")),
            json!(0),
            0,
            json!("outside"),
        ),
        (
            without.as_str(),
            json!("shop"),
            0,
            Some(refusal("left_out")),
            json!(0),
            0,
            json!("left_out"),
        ),
        (
            without.as_str(),
            json!("ingress,shop"),
            1,
            Some(count(1)),
            json!(1),
            0,
            none.clone(),
        ),
    ] {
        execute(&harness, &format!("UPDATE kube_cluster SET {change}")).await;
        let scope = json!({ "cluster": PRODUCTION, "namespaces": chosen });
        let told = footer(&harness, scope).await;
        let expected = match &said {
            Some(said) => format!("Installed: {charts}. {said}. "),
            None => format!("Installed: {charts}. "),
        };
        assert!(told.starts_with(&expected), "{change} {chosen}: {told}");
        assert_eq!(
            told.contains("Namespaces:"),
            expected.contains("Namespaces:")
        );
        let params = json!({ "id": web, "cluster": PRODUCTION, "namespaces": chosen });
        let page = harness.call(Who::Admin, CHART, params).await;
        let page = data(&page);
        assert_eq!(page["namespaces"]["shown"], shown, "{change} {chosen}");
        assert_eq!(page["refusal"]["reason"], reason, "{change} {chosen}");
        let found = page["installed"].as_array().map(Vec::len);
        assert_eq!(found, Some(installed), "{change} {chosen}");
        let everywhere = said.is_none();
        assert_eq!(page["everywhere"], json!(everywhere), "{change} {chosen}");
    }
    let crooked = json!({ "id": web, "cluster": PRODUCTION, "namespaces": "shop,shop" });
    assert_eq!(refused(&harness, CHART, crooked).await.0, "namespaces");
    harness.finish().await;
}

#[tokio::test]
async fn a_chart_of_two_repositories_counts_once_and_the_list_says_what_it_does_not_know() {
    let harness = planted(shelved().await).await;
    for name in ["one", "two"] {
        let url = format!("https://{name}.twice.example.com");
        added(&harness, name, &url, index(&[("traefik", &["37.1.0"])])).await;
    }
    let closed = "Keel may not see Secrets on production, so it does not read the releases there.";
    let late = "1 release is not read yet.";
    let own = json!({ "cluster": PRODUCTION });
    let said = footer(&harness, own.clone()).await;
    assert!(
        said.starts_with(&format!("Installed: 1. {closed}")),
        "{said}"
    );
    let said = footer(&harness, json!({ "cluster": STAGING })).await;
    assert!(said.starts_with("Installed: 0."), "{said}");
    assert!(!said.contains(closed), "{said}");

    execute(
        &harness,
        "UPDATE kube_cluster SET secrets = true; UPDATE kube_release SET chart = '', chart_version = ''",
    )
    .await;
    let said = footer(&harness, own).await;
    assert!(said.starts_with(&format!("Installed: 0. {late}")), "{said}");
    assert!(!said.contains(closed), "{said}");
    harness.finish().await;
}

#[tokio::test]
async fn a_release_names_its_newer_version_when_the_repositories_agree() {
    let harness = planted(shelved().await).await;
    let newer = async || {
        let row = rows(&harness, RELEASES, json!({})).await.remove(0);
        let told = json!([row["newVersion"], row["newVersionText"]]);
        (told, row["chartId"].is_string())
    };
    let footer = async |params: Value| {
        let reply = harness.call(Who::Admin, RELEASES, params).await;
        data(&reply)["footer"].clone()
    };
    let counted = |count: usize| {
        json!(format!(
            "New versions: {count}. A dash in New version: none of your repositories has this chart \
             in the installed version, or they differ on the newest one, or the chart of the release \
             is not read yet."
        ))
    };
    let nothing = json!([null, null]);
    assert_eq!(newer().await, (nothing.clone(), false));
    assert_eq!(footer(json!({})).await, counted(0));

    let first = "https://first.example.com";
    let id = added(&harness, "first", first, index(&[("traefik", &["37.1.0"])])).await;
    assert_eq!(newer().await, (json!(["newest", "Newest"]), true));
    assert_eq!(footer(json!({})).await, counted(0));

    keeps(first, index(&[("traefik", &["37.1.0", "38.0.0"])]));
    saved(&harness, REFRESH, json!({ "id": id })).await;
    settled(&harness).await;
    assert_eq!(newer().await, (json!(["outdated", "38.0.0"]), true));
    let of = |namespace: &str| json!({ "filters": [{ "key": "namespace", "value": namespace }] });
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_release (id, cluster_id, namespace, name, chart, chart_version, revision, status, seen_at)
             VALUES ('00000000000000000000000022', '{PRODUCTION}', 'shop', 'web', 'traefik', '37.1.0', 1, 'deployed', now()),
                    ('00000000000000000000000023', '{PRODUCTION}', 'shop', 'web-new', 'traefik', '38.0.0', 1, 'deployed', now())"
        ),
    )
    .await;
    assert_eq!(footer(json!({ "pageSize": 1 })).await, counted(2));
    assert_eq!(footer(of("shop")).await, counted(1));
    assert_eq!(footer(of("nowhere")).await, Value::Null);
    execute(
        &harness,
        "DELETE FROM kube_release WHERE namespace = 'shop'",
    )
    .await;

    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::Functions(vec![RELEASES.to_owned()]);
    let reply = harness
        .call_as_principal(&reader, RELEASES, json!({}))
        .await;
    let shown = data(&reply);
    assert_eq!(
        names(shown["data"].as_array().expect("the rows")),
        ["traefik"]
    );
    for hidden in ["newVersion", "newVersionText", "chartId"] {
        assert_eq!(shown["data"][0][hidden], Value::Null, "{hidden}");
    }
    assert_eq!(shown["footer"], Value::Null);

    execute(&harness, "UPDATE kube_release SET managed_by = 'flux'").await;
    let in_git = json!(["outdated", "38.0.0, change the version in Git"]);
    assert_eq!(newer().await, (in_git.clone(), true));

    let namesake = index(&[("traefik", &["99.0.0"])]);
    added(
        &harness,
        "namesake",
        "https://namesake.example.com",
        namesake,
    )
    .await;
    assert_eq!(newer().await, (in_git, true));
    let differs = index(&[("traefik", &["37.1.0", "39.0.0"])]);
    added(&harness, "second", "https://second.example.com", differs).await;
    assert_eq!(newer().await, (nothing.clone(), true));

    let off = json!({ "ids": ["kube.chart"] });
    data(&harness.call(Who::Admin, "keel.component.off", off).await);
    assert_eq!(newer().await, (nothing, false));
    assert_eq!(footer(json!({})).await, Value::Null);
    harness.finish().await;
}

fn flux_of(sources: Value, images: u16) -> Fake {
    Fake::start(move |seen| match seen.path.as_str() {
        "/apis" => discovered(
            "source.toolkit.fluxcd.io",
            "ocirepositories",
            "OCIRepository",
        ),
        "/apis/source.toolkit.fluxcd.io/v1/helmrepositories" if sources.is_array() => {
            Answer::Json(200, json!({ "items": sources }))
        }
        "/apis/source.toolkit.fluxcd.io/v1/ocirepositories" => {
            Answer::Json(images, json!({ "items": [], "message": "not for you" }))
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    })
}

#[tokio::test]
async fn the_repositories_flux_uses_are_shown_without_a_login_and_are_not_asked() {
    let harness = planted(shelved().await).await;
    let known = "https://flux.example.com/stable";
    added(&harness, "known", known, index(&[])).await;
    let source = |name: &str, url: &str| {
        json!({ "metadata": { "name": name, "namespace": "flux-system" },
                "spec": { "url": url, "secretRef": { "name": "the-login" } } })
    };
    let fresh = "https://fresh.example.com/stable";
    let given = json!([
        source("known", &format!("{known}/")),
        source(
            "fresh",
            &format!("https://ci:{PASSWORD}@fresh.example.com/stable?a={PASSWORD}")
        ),
        source("images", "oci://flux.example.com/charts"),
        source("odd", "ssh://git@flux.example.com/charts"),
    ]);
    let fake = flux_of(given, 403);
    attach(&harness, &fake, "view", "null").await;
    let params = json!({ "cluster": PRODUCTION });
    let shown = harness.call(Who::Admin, FLUX, params.clone()).await;
    let item = |name: &str, kind: &str, url: &str, added: bool| {
        json!({ "name": name, "namespace": "flux-system", "object": "HelmRepository",
                "kind": kind, "url": url, "added": added })
    };
    let expected = json!({
        "cluster": { "id": PRODUCTION, "name": "production" },
        "refusal": null,
        "items": [
            item("fresh", "index", fresh, false),
            item("images", "oci", "oci://flux.example.com/charts", false),
            item("known", "index", &format!("{known}/"), true),
        ],
        "total": 3,
        "more": false,
    });
    assert_eq!(data(&shown), &expected);
    assert_eq!(asked(fresh), Vec::<Asked>::new());
    let paths: Vec<String> = fake.seen().into_iter().map(|seen| seen.path).collect();
    assert!(
        paths.iter().all(|path| !path.contains("secrets")),
        "{paths:?}"
    );

    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::Functions(vec!["kube.chart.*".to_owned()]);
    let closed = harness.call_as_principal(&reader, FLUX, params).await;
    assert_eq!(
        closed.error().expect("a refusal").key,
        "keel.error.token_scope"
    );
    harness.finish().await;
}

#[tokio::test]
async fn sources_of_one_name_are_told_apart_by_the_kind_of_their_object() {
    let harness = planted(shelved().await).await;
    let fake = Fake::start(|seen| {
        let source = json!({ "metadata": { "name": "shop", "namespace": "flux-system" },
                             "spec": { "url": "oci://registry.example.com/shop" } });
        match seen.path.rsplit('/').next() {
            Some("helmrepositories" | "ocirepositories") => {
                Answer::Json(200, json!({ "items": [source] }))
            }
            _ => Answer::Json(404, json!({ "message": "not found" })),
        }
    });
    attach(&harness, &fake, "view", "null").await;
    let params = json!({ "cluster": PRODUCTION });
    let shown = harness.call(Who::Admin, FLUX, params).await;
    let items = data(&shown)["items"].as_array().expect("the sources");
    let told: Vec<Value> = items
        .iter()
        .map(|item| json!([item["name"], item["object"], item["kind"]]))
        .collect();
    assert_eq!(
        told,
        [
            json!(["shop", "HelmRepository", "oci"]),
            json!(["shop", "OCIRepository", "oci"]),
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_repositories_of_flux_in_a_namespace_left_out_are_not_shown() {
    let harness = planted(shelved().await).await;
    let source = |home: &str| {
        json!({ "metadata": { "name": home, "namespace": home },
                "spec": { "url": format!("https://{home}.example.com") } })
    };
    let fake = flux_of(json!([source("bank"), source("shop")]), 200);
    let mut many: Vec<String> = (0..20).map(|place| format!("n{place}")).collect();
    many.push("shop".to_owned());
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    for (chosen, namespaces, expected, reason) in [
        (Value::Null, "null", &["bank", "shop"][..], Value::Null),
        (except(&["bank"]), "null", &["shop"], Value::Null),
        (only(&many), "null", &["shop"], Value::Null),
        (only(&["bank"]), "[\"shop\"]", &[], json!("nothing_read")),
    ] {
        attach(&harness, &fake, "view", namespaces).await;
        reading(&harness, &chosen).await;
        let params = json!({ "cluster": PRODUCTION });
        let shown = harness.call(Who::Admin, FLUX, params).await;
        let shown = data(&shown);
        let items = shown["items"].as_array().expect("the sources");
        assert_eq!(names(items), expected, "{chosen}");
        assert_eq!(shown["refusal"]["reason"], reason, "{chosen}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn no_repositories_of_flux_are_told_from_those_that_cannot_be_seen() {
    let harness = planted(shelved().await).await;
    for (sources, images, reason) in [
        (json!([]), 200, Value::Null),
        (json!([]), 404, Value::Null),
        (json!([]), 403, json!("foreign")),
        (Value::Null, 403, json!("foreign")),
        (Value::Null, 404, json!("absent")),
    ] {
        let told = format!("{sources} {images}");
        let fake = flux_of(sources, images);
        attach(&harness, &fake, "view", "null").await;
        let params = json!({ "cluster": PRODUCTION });
        let shown = harness.call(Who::Admin, FLUX, params).await;
        let shown = data(&shown);
        assert_eq!(shown["refusal"]["reason"], reason, "{told}");
        assert_eq!(shown["items"], json!([]), "{told}");
    }
    let gone = json!({ "cluster": "00000000000000000000000009" });
    let gone = harness.call(Who::Admin, FLUX, gone).await;
    assert_eq!(gone.error().expect("a refusal").key, "keel.error.not_found");
    harness.finish().await;
}
