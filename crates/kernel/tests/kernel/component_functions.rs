use std::future;
use std::time::{Duration, Instant};

use keel_sdk::prelude::*;
use keel_sdk::{FunctionBuilder, Registrar};
use keel_testkit::{Harness, Who, tokio};
use keel_types::ErrorCode;
use serde_json::json;

const EN: &str = r#"{ "yard": {
    "brand": "Yard",
    "menu": { "sites": "Sites", "certificates": "Certificates", "ftp": "FTP accounts", "copy": "Copies", "db": "Databases", "mail": "Mail", "dns": "Zones", "cron": "Schedules" },
    "component": {
        "site": "Web server", "ftp": "FTP server", "copy": "Site copies", "db": "Database server", "mail": "Mail server", "dns": "Name server", "cron": "Scheduler",
        "sites": "{count} sites", "sites_one": "1 site", "sites_zero": "no sites",
        "sites_kept": "{count} sites keep working, their certificates are renewed",
        "accounts": "{count} accounts", "accounts_zero": "no accounts",
        "copies": "{count} copies", "schedules": "{count} schedules", "schedules_one": "1 schedule",
        "schedules_kept": "scheduled copies are made",
        "servers": "{count} servers"
    }
} }"#;
const RU: &str =
    r#"{ "yard": { "component": { "site": "Веб-сервер", "sites": "сайтов: {count}" } } }"#;

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

static YARD: ModuleDef = ModuleDef {
    id: "yard",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: yard_init,
};

fn part(name: &str) -> ComponentDef {
    ComponentDef::new(&format!("yard.{name}"), &format!("yard.component.{name}"))
}

fn yard_init(r: &mut Registrar) -> Result<()> {
    for (order, (key, function)) in [
        ("sites", "yard.site.list"),
        ("certificates", "yard.certificate.list"),
        ("ftp", "yard.ftp.list"),
        ("copy", "yard.copy.list"),
        ("db", "yard.db.list"),
        ("mail", "yard.mail.list"),
        ("dns", "yard.dns.list"),
        ("cron", "yard.cron.list"),
    ]
    .into_iter()
    .enumerate()
    {
        r.function(function_of(function).handler(|_: Call<Nothing>| async { Ok(Nothing {}) }))
            .menu(
                MenuNode::new(&format!("monitor/yard-{key}"), function)
                    .order(100 + order as i32)
                    .label(&format!("yard.menu.{key}")),
            );
    }
    r.contribute(
        part("site")
            .icon("globe")
            .order(10)
            .covers(["yard.certificate"])
            .facts(|_| async {
                Ok(ComponentFacts::new()
                    .package("nginx", "1.26.3".to_owned())
                    .holds("yard.component.sites", 2))
            }),
    )
    .contribute(
        part("ftp")
            .icon("upload")
            .order(20)
            .needs(["yard.site"])
            .facts(|_| async {
                Ok(ComponentFacts::new()
                    .package("vsftpd", None::<String>)
                    .holds("yard.component.accounts", 0))
            }),
    )
    .contribute(
        part("copy")
            .order(30)
            .needs(["yard.site"])
            .facts(|_| async {
                Ok(ComponentFacts::new()
                    .holds("yard.component.copies", 5)
                    .holds("yard.component.schedules", 1))
            }),
    )
    .contribute(part("db").order(40).facts(|_| async {
        Ok(ComponentFacts::new()
            .package("MariaDB", None::<String>)
            .holds("yard.component.servers", 2))
    }))
    .contribute(
        part("mail")
            .order(50)
            .facts(|_| future::pending::<Result<ComponentFacts>>()),
    )
    .contribute(
        part("dns")
            .order(60)
            .facts(|_| async { Err(KeelError::unavailable("yard.error.silent")) }),
    )
    .contribute(
        part("cron")
            .order(70)
            .facts(|_| async { panic!("the crontab is broken") }),
    )
    .i18n("en", EN)
    .i18n("ru", RU);
    Ok(())
}

fn function_of(name: &str) -> FunctionBuilder<Nothing, Nothing> {
    function::<Nothing, Nothing>(name)
        .kind(Kind::Get)
        .level(Level::User)
        .unowned()
}

static PRODUCT: ProductManifest = ProductManifest {
    id: "yard",
    name: "yard.brand",
    version: "0.1.0",
    api: keel_types::DESCRIPTOR_VERSION,
    brand: Brand {
        logo: "yard.logo",
        hue: 200,
        chroma: 0.1,
    },
    modules: &[&YARD],
    companion: false,
    bridges: &[],
    menu: &[],
    levels: LevelLabels {
        labels: &[],
        disabled: &[],
    },
    account_kinds: &["user"],
    i18n: &[],
    assets: &[],
    setup: None,
};

async fn boot() -> Harness {
    Harness::new().product(&PRODUCT).boot().await
}

async fn ask(harness: &Harness, func: &str, params: Value) -> Value {
    let reply = harness.call(Who::Admin, func, params).await;
    assert!(reply.error().is_none(), "{func}: {:?}", reply.error());
    reply.data().expect("the data").clone()
}

fn row<'a>(page: &'a Value, id: &str) -> &'a Value {
    page["data"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == id))
        .unwrap_or_else(|| panic!("no row {id} in {page}"))
}

#[tokio::test]
async fn the_list_tells_what_each_component_hides_needs_and_holds_even_when_one_does_not_answer() {
    let harness = boot().await;
    let started = Instant::now();
    let page = ask(&harness, "keel.component.list", json!({})).await;
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(page["total"], 7);
    assert_eq!(
        row(&page, "yard.site"),
        &json!({
            "id": "yard.site",
            "name": "Web server",
            "icon": "globe",
            "state": "on",
            "sections": "Sites, Certificates",
            "facts": "nginx 1.26.3, 2 sites",
            "needs": null,
            "blocked": false,
            "startable": false,
            "stoppable": true,
        })
    );
    for (id, facts) in [
        ("yard.ftp", "vsftpd is not installed"),
        ("yard.copy", "5 copies, 1 schedule"),
        ("yard.db", "MariaDB is not installed, 2 servers"),
        ("yard.mail", "Unknown"),
        ("yard.dns", "Unknown"),
        ("yard.cron", "Unknown"),
    ] {
        assert_eq!(row(&page, id)["facts"], facts, "{id}");
    }
    assert_eq!(row(&page, "yard.ftp")["needs"], "Web server");
    assert_eq!(
        page["notes"],
        json!([
            "vsftpd is not installed on this server, so FTP accounts cannot work. Turn FTP server off to take it out of the menu."
        ])
    );

    let mut russian = harness.principal(Who::Admin).clone();
    russian.lang = "ru".into();
    let reply = harness
        .call_as_principal(&russian, "keel.component.list", json!({}))
        .await;
    let page = reply.data().expect("the data");
    assert_eq!(row(page, "yard.site")["name"], "Веб-сервер");
    assert_eq!(row(page, "yard.site")["facts"], "nginx 1.26.3, сайтов: 2");
    harness.finish().await;
}

#[tokio::test]
async fn an_admin_turns_components_off_and_on_again_and_nobody_below_may() {
    let harness = boot().await;
    for func in [
        "keel.component.list",
        "keel.component.on",
        "keel.component.off",
        "keel.component.preview",
    ] {
        let reply = harness
            .call(Who::Reseller, func, json!({ "ids": ["yard.site"] }))
            .await;
        assert_eq!(
            reply.error().map(|error| error.code),
            Some(ErrorCode::Forbidden),
            "{func}"
        );
    }

    let site = json!({ "ids": ["yard.site"] });
    for changed in [true, false] {
        assert_eq!(
            ask(&harness, "keel.component.off", site.clone()).await,
            json!({ "ids": ["yard.site"], "changed": changed })
        );
    }
    assert_eq!(
        harness
            .database()
            .rows("SELECT count(*)::text FROM keel_outbox WHERE type = 'keel.component.changed'")
            .await,
        ["1"]
    );

    let page = ask(&harness, "keel.component.list", json!({})).await;
    let turned = row(&page, "yard.site");
    assert_eq!(
        (&turned["state"], &turned["stateText"]),
        (&json!("hidden"), &Value::Null)
    );
    assert_eq!(
        (&turned["startable"], &turned["stoppable"]),
        (&json!(true), &json!(false))
    );
    let taken = row(&page, "yard.ftp");
    assert_eq!(taken["state"], "hidden");
    assert_eq!(taken["stateText"], "Hidden with Web server");
    assert_eq!(taken["startable"], false);
    assert_eq!(taken["blocked"], true);
    assert_eq!(page["notes"], Value::Null);

    let refused = harness
        .call(
            Who::Admin,
            "keel.component.on",
            json!({ "ids": ["yard.ftp"] }),
        )
        .await;
    let error = refused.error().expect("a refusal");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.key, "keel.component.error.needs");
    assert_eq!(
        json!(error.params),
        json!({ "component": "yard.site", "name": "FTP server", "needs": "Web server" })
    );
    assert_eq!(
        ask(
            &harness,
            "keel.component.on",
            json!({ "ids": ["yard.ftp", "yard.site"] })
        )
        .await["changed"],
        true
    );

    for func in [
        "keel.component.on",
        "keel.component.off",
        "keel.component.preview",
    ] {
        for (ids, key) in [
            (json!(["yard.gone"]), "keel.component.error.unknown"),
            (json!([]), "keel.schema.minItems"),
        ] {
            let reply = harness.call(Who::Admin, func, json!({ "ids": ids })).await;
            let error = reply.error().expect("a refusal");
            assert_eq!(error.code, ErrorCode::Validation, "{func}");
            assert_eq!(error.fields[0].path, "ids", "{func}");
            assert_eq!(error.fields[0].key.as_deref(), Some(key), "{func}");
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_preview_says_what_keeps_working_and_what_goes_with_the_chosen_ones() {
    let harness = boot().await;
    for (ids, preview) in [
        (
            json!(["yard.site"]),
            json!({
                "title": "Turn off Web server",
                "banner": "Nothing is stopped or deleted. 2 sites keep working, their certificates are renewed and scheduled copies are made. Turn it on again here at any time.",
                "text": "Hidden from everyone in the menu, on the home page and in forms. Problems about them are no longer reported.",
                "items": [
                    "Sites, Certificates",
                    "FTP accounts, they need Web server",
                    "Copies, they need Web server",
                ],
            }),
        ),
        (
            json!(["yard.db", "yard.ftp"]),
            json!({
                "title": "Turn off 2 components",
                "banner": "Nothing is stopped or deleted. Turn them on again here at any time.",
                "text": "Hidden from everyone in the menu, on the home page and in forms. Problems about them are no longer reported.",
                "items": ["FTP accounts", "Databases"],
            }),
        ),
    ] {
        assert_eq!(
            ask(&harness, "keel.component.preview", json!({ "ids": ids })).await,
            preview
        );
    }
    harness.finish().await;
}
