use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel::sdk::serde_json;
use keel::sdk::system::Texts;
use keel::sdk::{ProgramOffer, SetupWords};
use keel::types::{DESCRIPTOR_VERSION, ErrorCode};
use keel_kernel::http::Projection;
use keel_testkit::{Builder, Harness, Who, tokio};

use crate::bridge::with_dns;
use crate::components::turn_off;
use crate::support::{Site, composed, create, data, eventually, panel};

const CATALOG: &str = "hosting.app.catalog";
const OFFER: &str = "hosting.app.offer";
const ZONE: &str = "hosting.app.zone";
const APPS: [&str; 3] = ["wordpress", "nextcloud", "gitea"];
const MEBIBYTE: u64 = 1024 * 1024;

const HELD: Duration = Duration::from_secs(60);

static NONE_INSTALLED: ModuleDef = ModuleDef {
    id: "containers_app",
    version: "0.0.1",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| installed(r, || Ok(json!({ "data": [], "total": 0 }))),
};

static ONE_INSTALLED: ModuleDef = ModuleDef {
    id: "containers_app",
    version: "0.0.1",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| installed(r, || Ok(json!({ "data": [], "total": 1 }))),
};

static LIST_REFUSED: ModuleDef = ModuleDef {
    id: "containers_app",
    version: "0.0.1",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| installed(r, || Err(KeelError::forbidden("keel.error.permission"))),
};

static LIST_FAILED: ModuleDef = ModuleDef {
    id: "containers_app",
    version: "0.0.1",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| installed(r, || Err(KeelError::unavailable("keel.error.unavailable"))),
};

static BARE: ProductManifest = containers(&[&NONE_INSTALLED]);
static USED: ProductManifest = containers(&[&ONE_INSTALLED]);
static REFUSED: ProductManifest = containers(&[&LIST_REFUSED]);
static FAILED: ProductManifest = containers(&[&LIST_FAILED]);

const fn containers(modules: &'static [&'static ModuleDef]) -> ProductManifest {
    ProductManifest {
        id: "containers",
        name: "product.containers.brand",
        version: "0.0.1",
        api: DESCRIPTOR_VERSION,
        brand: Brand {
            logo: "product.containers.logo",
            hue: 30,
            chroma: 0.12,
        },
        modules,
        companion: false,
        bridges: &[],
        menu: &[],
        levels: LevelLabels {
            labels: &[],
            disabled: &[],
        },
        account_kinds: &[],
        i18n: &[(
            "en",
            r#"{ "product": { "containers": { "brand": "KeelContainers" } } }"#,
        )],
        assets: &[],
        setup: Some(ProductSetup {
            programs: &["podman"],
            through: &keel_host::MODULE,
            tell,
        }),
    }
}

fn tell(_: &[ProgramOffer]) -> SetupWords {
    SetupWords::default()
}

fn installed(r: &mut Registrar, answer: fn() -> Result<Value>) -> Result<()> {
    r.function(
        function::<ListQuery, Value>("containers.app.list")
            .kind(Kind::Get)
            .level(Level::Admin)
            .unowned()
            .handler(move |_: Call<ListQuery>| async move { answer() }),
    );
    Ok(())
}

fn beside(site: &Site, containers: &'static ProductManifest) -> Builder {
    composed(site).product(containers)
}

fn switched_off(site: &Site) -> Builder {
    beside(site, &BARE).enabled([keel_panel::MANIFEST.id])
}

fn measured(site: &Site, memory: Option<u64>) -> (Builder, Sender<()>) {
    let socket = site.path("measured.sock");
    let (release, held) = mpsc::channel();
    answering(&socket, memory, held);
    let builder = Harness::new()
        .product(&keel_panel::MANIFEST)
        .product(&BARE)
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::settings::MODULE)
        .module(&keel_system::stats::MODULE)
        .module(&keel_system::backup::MODULE)
        .section(
            "hosting",
            json!({ "transfer_dir": site.path("transfer").display().to_string() }),
        )
        .section("host", json!({ "socket": socket }))
        .enabled([keel_panel::MANIFEST.id]);
    (builder, release)
}

fn answering(socket: &Path, memory: Option<u64>, held: Receiver<()>) {
    let listener = UnixListener::bind(socket).expect("the socket of the measured server");
    let held = Arc::new(Mutex::new(held));
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let held = Arc::clone(&held);
            thread::spawn(move || answer(&stream, memory, &held));
        }
    });
}

fn answer(mut stream: &UnixStream, memory: Option<u64>, held: &Mutex<Receiver<()>>) {
    let mut line = String::new();
    BufReader::new(stream)
        .read_line(&mut line)
        .expect("a request");
    if line.is_empty() {
        return;
    }
    let request: Value = serde_json::from_str(&line).expect("a request in JSON");
    if request["op"] == "host.software.preview" {
        held.lock()
            .expect("the gate of the measured server")
            .recv_timeout(HELD)
            .expect("the preview is released");
    }
    let answer = if request["op"] == "host.system.info" {
        let memory = memory.map(|total| json!({ "total": total, "used": 0 }));
        json!({ "id": request["id"], "ok": true, "data": { "memory": memory } })
    } else {
        json!({ "id": request["id"], "ok": false, "error": { "key": "host.error.args", "detail": "not measured" } })
    };
    if let Err(error) = writeln!(stream, "{answer}") {
        eprintln!("the panel did not wait for the answer: {error}");
    }
}

fn said(harness: &Harness, key: &str) -> String {
    let texts = harness
        .registry()
        .services()
        .get::<dyn Texts>()
        .expect("the texts");
    let lang = harness.principal(Who::Admin).lang.clone();
    let text = texts.text(&lang, key, &json!({})).expect("a text");
    assert_ne!(text, key);
    text
}

async fn asked(harness: &Harness, function: &str) -> Value {
    data(&harness.call(Who::Admin, function, json!({})).await).clone()
}

async fn standing(harness: &Harness) -> (Value, Value) {
    let catalog = asked(harness, CATALOG).await;
    (catalog["containers"].clone(), catalog["task"].clone())
}

#[tokio::test]
async fn the_catalog_says_where_containers_stand_and_an_enabling_or_failed_one_names_its_task() {
    let site = Site::new();
    let harness = panel(&site).await;
    assert_eq!(standing(&harness).await, (json!("missing"), Value::Null));
    assert_eq!(asked(&harness, OFFER).await, json!({ "items": [] }));
    harness.finish().await;

    let site = Site::new();
    let (builder, release) = measured(&site, None);
    let harness = builder.boot().await;
    assert_eq!(standing(&harness).await, (json!("off"), Value::Null));
    let offer = asked(&harness, OFFER).await;
    assert_eq!(offer["text"], said(&harness, "hosting.app.offer.text_off"));
    assert_eq!(offer["items"].as_array().expect("items").len(), 3);
    let started = harness
        .call(
            Who::Admin,
            "keel.product.enable",
            json!({ "id": "containers" }),
        )
        .await;
    let task = data(&started)["task"].clone();
    assert!(task["id"].is_string(), "{task}");
    assert_eq!(standing(&harness).await, (json!("enabling"), task.clone()));
    release.send(()).expect("the measured server still listens");
    eventually("the enabling has failed", async || {
        standing(&harness).await.0 == "failed"
    })
    .await;
    assert_eq!(standing(&harness).await, (json!("failed"), task));
    harness.finish().await;

    let site = Site::new();
    let harness = beside(&site, &BARE).boot().await;
    assert_eq!(standing(&harness).await, (json!("on"), Value::Null));
    let offer = asked(&harness, OFFER).await;
    assert_eq!(offer["text"], said(&harness, "hosting.app.offer.text"));
    assert_eq!(offer["more"], said(&harness, "hosting.app.offer.more"));
    assert_eq!(offer["items"].as_array().expect("items").len(), 3);
    harness.finish().await;
}

#[tokio::test]
async fn a_list_of_products_that_cannot_be_read_is_an_error_and_never_reads_as_containers_off() {
    let site = Site::new();
    let harness = switched_off(&site).boot().await;
    assert_eq!(standing(&harness).await, (json!("off"), Value::Null));
    harness
        .db()
        .execute_unprepared(
            "INSERT INTO keel_kv (key, value) VALUES ('products', '\"broken\"') ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        )
        .await
        .expect("the enabled set is spoiled");
    for function in [CATALOG, OFFER] {
        let reply = harness.call(Who::Admin, function, json!({})).await;
        let error = reply.error().unwrap_or_else(|| {
            panic!("{function} answered {:?}", reply.data());
        });
        assert_eq!(error.code, ErrorCode::Internal, "{function}: {error:?}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_application_fits_a_server_with_at_least_its_least_memory_and_none_fits_an_unknown_one()
{
    for (memory, reasons) in [
        (Some(1536 * MEBIBYTE), [None, Some("memory"), None]),
        (
            Some(1536 * MEBIBYTE - 1),
            [Some("memory"), Some("memory"), None],
        ),
        (None, [Some("unknown"); 3]),
    ] {
        let site = Site::new();
        let (builder, _release) = measured(&site, memory);
        let harness = builder.boot().await;
        let catalog = asked(&harness, CATALOG).await;
        let offer = asked(&harness, OFFER).await;
        let first = reasons.iter().position(Option::is_none);
        for (index, (id, reason)) in APPS.into_iter().zip(reasons).enumerate() {
            let app = &catalog["apps"][index];
            assert_eq!(app["id"], id);
            assert_eq!(app["reason"], json!(reason), "{id} with {memory:?}");
            assert_eq!(app["fits"], reason.is_none(), "{id} with {memory:?}");
            let note = match reason {
                None => format!("hosting.app.kind.{id}"),
                Some("memory") => "hosting.app.offer.unfit".to_owned(),
                Some(_) => "hosting.app.offer.unknown".to_owned(),
            };
            let item = &offer["items"][index];
            assert_eq!(item["id"], id);
            assert_eq!(item["note"], said(&harness, &note), "{id} with {memory:?}");
            assert_eq!(item["disabled"], reason.is_some(), "{id} with {memory:?}");
            assert_eq!(item["main"], first == Some(index), "{id} with {memory:?}");
            assert_eq!(item["action"], said(&harness, "hosting.app.install"));
            assert_eq!(item["screen"], "hosting.app.install");
            assert_eq!(item["params"], json!({ "app": id }));
        }
        harness.finish().await;
    }
}

#[tokio::test]
async fn the_offer_is_empty_once_an_application_is_installed_or_when_the_list_is_refused() {
    for manifest in [&USED, &REFUSED] {
        let site = Site::new();
        let harness = beside(&site, manifest).boot().await;
        assert_eq!(asked(&harness, OFFER).await, json!({ "items": [] }));
        harness.finish().await;
    }

    let site = Site::new();
    let harness = beside(&site, &FAILED).boot().await;
    let reply = harness.call(Who::Admin, OFFER, json!({})).await;
    let error = reply.error().expect("the list cannot be read");
    assert_eq!(error.code, ErrorCode::Unavailable, "{error:?}");
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_is_named_only_when_the_account_of_the_user_holds_it() {
    let site = Site::new();
    let harness = with_dns(&site).boot().await;
    let alice = create(&harness, Who::A1, "alice").await;
    for (who, name) in [(Who::A1, "own.example"), (Who::A2, "theirs.example")] {
        let zone = harness
            .call(who, "dns.zone.create", json!({ "name": name }))
            .await;
        data(&zone);
    }
    let zone = async |domain: &str, user: &str| {
        let params = json!({ "domain": domain, "user": user });
        data(&harness.call(Who::Admin, ZONE, params).await)["zone"].clone()
    };
    for (domain, expected) in [
        ("own.example", json!("own.example")),
        ("Blog.Own.Example", json!("own.example")),
        ("theirs.example", Value::Null),
        ("nowhere.example", Value::Null),
        ("not a domain", Value::Null),
    ] {
        assert_eq!(zone(domain, &alice).await, expected, "{domain}");
    }
    let nobody = Id::generate().to_string();
    assert_eq!(zone("own.example", &nobody).await, Value::Null);
    turn_off(&harness, &["dns"]).await;
    assert_eq!(zone("own.example", &alice).await, Value::Null);
    harness.finish().await;
}

async fn booted(harness: &Harness, who: Who) -> (Vec<String>, Vec<Value>) {
    let http = harness.http().await;
    let answer = http.get(who, "/api/v1/boot").await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let boot = answer.json();
    http.stop().await.expect("the server stops");
    let paths = boot["menu"]
        .as_array()
        .expect("groups")
        .iter()
        .flat_map(|group| group["items"].as_array().into_iter().flatten())
        .map(|item| item["path"].as_str().expect("a path").to_owned())
        .collect();
    let offers = boot["dashboard"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|widget| widget["func"] == OFFER)
        .cloned()
        .collect();
    (paths, offers)
}

fn site_actions(harness: &Harness, who: Who) -> Vec<String> {
    let function = harness
        .registry()
        .function("hosting.site.list")
        .expect("the list of sites");
    let descriptor = Projection::new(harness.registry(), harness.principal(who)).project(function);
    descriptor
        .ui
        .expect("a screen")
        .actions
        .into_iter()
        .map(|action| action.id)
        .collect()
}

#[tokio::test]
async fn only_an_administrator_finds_the_applications_and_a_server_without_sites_hides_them() {
    let site = Site::new();
    let harness = panel(&site).await;
    let nobody = Id::generate().to_string();
    for who in [Who::Reseller, Who::A1] {
        for (function, params) in [
            (CATALOG, json!({})),
            (OFFER, json!({})),
            (ZONE, json!({ "domain": "own.example", "user": nobody })),
        ] {
            let refused = harness.call(who, function, params).await;
            assert_eq!(refused.status(), 403, "{who} {function}");
        }
        let (paths, offers) = booted(&harness, who).await;
        assert!(!paths.iter().any(|path| path == "panel/apps"), "{paths:?}");
        assert!(offers.is_empty(), "{who}: {offers:?}");
        let actions = site_actions(&harness, who);
        assert!(
            !actions.iter().any(|action| action == "install_app"),
            "{who}: {actions:?}"
        );
    }
    let (paths, offers) = booted(&harness, Who::Admin).await;
    assert!(paths.iter().any(|path| path == "panel/apps"), "{paths:?}");
    assert_eq!(offers.len(), 1, "{offers:?}");
    assert_eq!(offers[0]["kind"], "offer");
    assert_eq!(offers[0]["screen"], CATALOG);
    let actions = site_actions(&harness, Who::Admin);
    assert_eq!(actions[..2], ["create", "install_app"], "{actions:?}");

    turn_off(&harness, &["hosting.site"]).await;
    let (paths, offers) = booted(&harness, Who::Admin).await;
    assert!(!paths.iter().any(|path| path == "panel/apps"), "{paths:?}");
    assert!(offers.is_empty(), "{offers:?}");
    for function in [CATALOG, OFFER] {
        let refused = harness.call(Who::Admin, function, json!({})).await;
        assert!(refused.error().is_some(), "{function}");
    }
    harness.finish().await;
}
