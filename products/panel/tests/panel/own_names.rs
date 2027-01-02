use keel::prelude::*;
use keel::types::{ErrorCode, Via};
use keel_system::auth::SETTING_SHELL_URL;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::remote::execute;
use crate::sites::problems_become;
use crate::support::{Site, composed, create, data, eventually, rows, state_becomes};

const CREATE: &str = "hosting.site.create";
const EDIT: &str = "hosting.site.edit";
const PUBLISH: &str = "hosting.site.publish";
const SET: &str = "settings.set";
const REFUSED: &str = "hosting.site.error.own_name";
const PANEL: &str = "panel.example.net";
const CONSOLE: &str = "xn--k1ahkc0c.example.net";
const SITES: &str = "SELECT domain || ' ' || aliases::text FROM hosting_site ORDER BY domain";
const STORED: &str = "SELECT value::text FROM settings_value WHERE key = 'auth.shell_url'";
const OPEN: &str = "SELECT key || ' ' || severity || ' ' || coalesce(account_id, '-') || ' ' || (params_json->>'domain') || ' ' || (params_json->>'name') FROM notify_problem WHERE cleared_at IS NULL AND source = 'hosting.site.own_name' ORDER BY 1";

async fn user(harness: &Harness, who: Who, name: &str) -> String {
    let id = create(harness, who, name).await;
    state_becomes(harness, &id, "active").await;
    id
}

async fn served(harness: &Harness, who: Who, params: Value) -> String {
    let reply = harness.call(who, CREATE, params).await;
    let id = data(&reply)["id"].as_str().expect("an id").to_owned();
    active(harness, &id).await;
    id
}

async fn active(harness: &Harness, id: &str) {
    let sql = format!("SELECT state FROM hosting_site WHERE id = '{id}'");
    eventually(&format!("the site {id} is active"), async || {
        rows(harness, &sql).await == ["active"]
    })
    .await;
}

async fn address(harness: &Harness, value: &str) -> Reply {
    let params = json!({ "key": SETTING_SHELL_URL, "value": value });
    harness.call(Who::Admin, SET, params).await
}

fn refusal(reply: &Reply) -> (ErrorCode, String, String, Value) {
    let error = reply.error().expect("a refusal");
    let [field] = error.fields.as_slice() else {
        panic!("one field was expected, got {error:?}");
    };
    let key = field.key.clone().unwrap_or_else(|| error.key.clone());
    (error.code, field.path.clone(), key, json!(field.params))
}

fn of_the_panel(field: &str, name: &str) -> (ErrorCode, String, String, Value) {
    (
        ErrorCode::Validation,
        field.to_owned(),
        REFUSED.to_owned(),
        json!({ "domain": name }),
    )
}

#[tokio::test]
async fn a_name_of_the_panel_serves_only_a_site_of_the_account_of_the_administrator() {
    let site = Site::new();
    let harness = composed(&site)
        .certificate_names(&["Panel.Example.NET", "*.apps.example.net"])
        .boot()
        .await;
    data(&address(&harness, "https://Пульт.example.net.:1500/").await);
    let alice = user(&harness, Who::A1, "alice").await;
    let resold = user(&harness, Who::Reseller, "resold").await;

    for (who, owner) in [
        (Who::A1, &alice),
        (Who::Reseller, &resold),
        (Who::Admin, &alice),
    ] {
        for (domain, aliases, field, name) in [
            ("PANEL.example.net", json!([]), "domain", PANEL),
            (CONSOLE, json!([]), "domain", CONSOLE),
            (
                "a.apps.example.net",
                json!([]),
                "domain",
                "a.apps.example.net",
            ),
            (
                "a.example",
                json!(["www.a.example", PANEL]),
                "aliases",
                PANEL,
            ),
        ] {
            let params = json!({ "user": owner, "domain": domain, "aliases": aliases });
            let reply = harness.call(who, CREATE, params).await;
            assert_eq!(refusal(&reply), of_the_panel(field, name), "{who:?}");
        }
    }

    let mut module = harness.principal(Who::A1).clone();
    module.via = Via::Internal;
    let published = json!({
        "account": harness.fixtures().accounts.a1,
        "domain": PANEL,
        "target": "http://127.0.0.1:3000",
        "origin": "containers:web",
    });
    let reply = harness.call_as_principal(&module, PUBLISH, published).await;
    assert_eq!(refusal(&reply), of_the_panel("domain", PANEL));
    assert!(rows(&harness, SITES).await.is_empty());

    let id = served(
        &harness,
        Who::A1,
        json!({ "user": alice, "domain": "a.example" }),
    )
    .await;
    let named = json!({ "id": id, "aliases": [CONSOLE] });
    let reply = harness.call(Who::A1, EDIT, named).await;
    assert_eq!(refusal(&reply), of_the_panel("aliases", CONSOLE));

    let master = user(&harness, Who::Admin, "master").await;
    served(
        &harness,
        Who::Admin,
        json!({ "user": master, "domain": PANEL, "aliases": [CONSOLE] }),
    )
    .await;
    assert_eq!(
        rows(&harness, SITES).await,
        [
            "a.example []".to_owned(),
            format!("{PANEL} [\"{CONSOLE}\"]")
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn no_site_of_a_client_is_made_while_the_names_of_the_panel_are_not_known() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    data(&address(&harness, "https://panel.example.net").await);
    execute(
        &harness,
        "UPDATE settings_value SET value = '\"our panel\"' WHERE key = 'auth.shell_url'",
    )
    .await;
    let alice = user(&harness, Who::A1, "alice").await;
    let params = json!({ "user": alice, "domain": "a.example" });
    let reply = harness.call(Who::A1, CREATE, params.clone()).await;
    let error = reply.error().expect("a refusal");
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert_eq!(error.key, "hosting.site.error.own_names_unknown");
    assert!(rows(&harness, SITES).await.is_empty());

    data(&address(&harness, "").await);
    served(&harness, Who::A1, params).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_panel_does_not_move_to_a_name_a_site_of_a_client_holds() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    data(&address(&harness, "https://panel.example.net").await);
    let alice = user(&harness, Who::A1, "alice").await;
    let master = user(&harness, Who::Admin, "master").await;
    for (who, owner, domain) in [
        (Who::A1, &alice, "a.example"),
        (Who::Admin, &master, "m.example"),
    ] {
        let aliases = json!([format!("www.{domain}")]);
        let params = json!({ "user": owner, "domain": domain, "aliases": aliases });
        served(&harness, who, params).await;
    }

    for value in ["https://WWW.a.example.:1500/", "www.a.example"] {
        assert_eq!(
            refusal(&address(&harness, value).await),
            (
                ErrorCode::Validation,
                "value".to_owned(),
                "hosting.site.error.panel_address_held".to_owned(),
                json!({ "domain": "a.example", "name": "www.a.example" }),
            ),
            "{value}"
        );
    }
    let (code, _, key, _) = refusal(&address(&harness, "our panel").await);
    assert_eq!(
        (code, key.as_str()),
        (ErrorCode::Validation, "hosting.site.error.panel_address")
    );
    assert_eq!(
        rows(&harness, STORED).await,
        ["\"https://panel.example.net\""]
    );
    data(&address(&harness, "https://m.example").await);
    harness.finish().await;
}

#[tokio::test]
async fn a_site_of_a_client_already_at_a_name_of_the_panel_stays_and_is_a_problem() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let alice = user(&harness, Who::A1, "alice").await;
    let master = user(&harness, Who::Admin, "master").await;
    let id = served(
        &harness,
        Who::A1,
        json!({ "user": alice, "domain": "a.example", "aliases": [PANEL] }),
    )
    .await;
    served(
        &harness,
        Who::Admin,
        json!({ "user": master, "domain": CONSOLE }),
    )
    .await;
    problems_become(&harness, OPEN, &[]).await;
    let database = harness.stop().await;

    let harness = composed(&site)
        .certificate_names(&[PANEL, CONSOLE])
        .database(database)
        .boot()
        .await;
    let problem = format!("hosting.site.own_name critical - a.example {PANEL}");
    problems_become(&harness, OPEN, std::slice::from_ref(&problem)).await;
    active(&harness, &id).await;
    assert!(site.vhost("a.example").exists());

    let kept = json!({ "id": id, "aliases": [PANEL, "www.a.example"] });
    data(&harness.call(Who::A1, EDIT, kept).await);
    problems_become(&harness, OPEN, &[problem]).await;
    let moved = json!({ "id": id, "aliases": ["www.a.example"] });
    data(&harness.call(Who::A1, EDIT, moved).await);
    problems_become(&harness, OPEN, &[]).await;
    harness.finish().await;
}
