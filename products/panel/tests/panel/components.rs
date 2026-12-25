use std::collections::BTreeSet;
use std::fs;

use keel::prelude::*;
use keel::sdk::runtime::CallBuilder;
use keel::sdk::{ServiceKindDef, serde_json};
use keel::types::Via;
use keel_kernel::http::Projection;
use keel_system::cron::api::CronJob;
use keel_testkit::{Harness, Who, tokio};

use crate::bridge::with_dns;
use crate::support::{Site, create, data, eventually, panel, rows, run_job, state_becomes};

const OFF: &str = "keel.component.off";
const SITE_CREATE: &str = "hosting.site.create";
const SOFTWARE: &str = "hosting.service.software";
const PROVISION: &str = "hosting.user.provision";
const PASSWORD: &str = "kV7r-p2Qx-9mTz-LwE4";
const LIMITS: &str = "SELECT account_id || ' ' || key || ' ' || value::text FROM keel_limit WHERE key LIKE 'hosting.%.max' OR key = 'dns.zones' ORDER BY 1";
const OPEN_DOWN: &str = "SELECT subject FROM notify_problem WHERE key = 'hosting.service.down' AND open ORDER BY subject";
const REMOTE: &str = "INSERT INTO hosting_database_server (id, name, kind, via, host, port, login, password_enc, tls, state, created_at, updated_at) VALUES ('remote', 'Remote', 'postgresql', 'network', 'db.example.net', 5432, 'keel', 'sealed', 'off', 'connected', now(), now()) RETURNING id";
const ALWAYS: [&str; 2] = ["hosting.users", "import.secret.prune"];
const SYSTEMCTL: &str = r#"#!/bin/sh
case $1 in
  list-unit-files) printf 'php8.4-fpm.service enabled enabled\n' ;;
  show)
    shift
    sep=
    for unit; do
      case $unit in -*) continue ;; esac
      [ -n "$sep" ] && echo
      sep=1
      case $unit in
        nginx*|postfix*) printf 'LoadState=not-found\nActiveState=inactive\nMemoryCurrent=[not set]\nActiveEnterTimestamp=\n' ;;
        dovecot*|named*) printf 'LoadState=loaded\nActiveState=inactive\nMemoryCurrent=[not set]\nActiveEnterTimestamp=@1789000000\n' ;;
        *) printf 'LoadState=loaded\nActiveState=active\nMemoryCurrent=7340032\nActiveEnterTimestamp=@1790000000\n' ;;
      esac
    done
    ;;
esac
exit 0
"#;

async fn switched(site: &Site) -> Harness {
    with_dns(site).boot().await
}

async fn turn_off(harness: &Harness, ids: &[&str]) {
    data(&harness.call(Who::Admin, OFF, json!({ "ids": ids })).await);
    let components = harness.registry().components();
    eventually("the components are off", async || {
        ids.iter().all(|id| components.off().contains(*id))
    })
    .await;
}

async fn boot_of(harness: &Harness) -> Value {
    let http = harness.http().await;
    let answer = http.get(Who::Admin, "/api/v1/boot").await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let boot = answer.json();
    http.stop().await.expect("the server stops");
    boot
}

fn listed(value: &Value, field: &str) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| item[field].as_str().expect("a string").to_owned())
        .collect()
}

fn descriptor(harness: &Harness, name: &str) -> Value {
    let projection = Projection::new(harness.registry(), harness.principal(Who::Admin));
    let function = harness
        .registry()
        .function(name)
        .unwrap_or_else(|| panic!("{name} is not registered"));
    serde_json::to_value(projection.project(function)).expect("a descriptor")
}

fn properties(harness: &Harness, name: &str, side: &str) -> Vec<String> {
    descriptor(harness, name)[side]["properties"]
        .as_object()
        .unwrap_or_else(|| panic!("{name} has no {side} properties"))
        .keys()
        .cloned()
        .collect()
}

async fn gathered(harness: &Harness, id: &str) -> ComponentFacts {
    let call = CallBuilder::new(harness.principal(Who::Admin).clone(), "facts")
        .services(harness.registry().services().clone())
        .read(harness.db().clone())
        .call(());
    harness
        .registry()
        .components()
        .definition(id)
        .unwrap_or_else(|| panic!("{id} is not declared"))
        .gather(call)
        .await
        .unwrap_or_else(|error| panic!("{id}: {error:?}"))
        .expect("facts")
}

async fn active_user(harness: &Harness, name: &str) -> String {
    let id = create(harness, Who::A1, name).await;
    state_becomes(harness, &id, "active").await;
    id
}

async fn provisioned(harness: &Harness, params: Value) -> (String, String) {
    let reply = harness.call(Who::Reseller, PROVISION, params).await;
    let row = data(&reply);
    let id = row["id"].as_str().expect("an id").to_owned();
    state_becomes(harness, &id, "active").await;
    (
        id,
        row["accountId"].as_str().expect("an account").to_owned(),
    )
}

#[tokio::test]
async fn the_panel_declares_seven_components_and_each_says_what_it_runs_on_and_holds() {
    let site = Site::new();
    let harness = switched(&site).await;
    active_user(&harness, "alice").await;
    let components = harness.registry().components();
    let declared: Vec<(&str, Vec<String>)> = components
        .definitions()
        .iter()
        .map(|def| (def.id(), def.needed().to_vec()))
        .collect();
    let web = vec!["hosting.site".to_owned()];
    assert_eq!(
        declared,
        [
            ("hosting.site", vec![]),
            ("hosting.file", vec![]),
            ("hosting.ftp", web.clone()),
            ("hosting.database", vec![]),
            ("dns", vec![]),
            ("hosting.mail", vec![]),
            ("hosting.backup", web),
        ]
    );
    let found = |version: &str| Some(version.to_owned());
    for (id, facts) in [
        (
            "hosting.site",
            ComponentFacts::new()
                .package("nginx", found("1.26.3"))
                .package("PHP", found("8.4"))
                .holds("hosting.site.component.sites", 0),
        ),
        (
            "hosting.file",
            ComponentFacts::new().holds("hosting.file.component.homes", 1),
        ),
        (
            "hosting.ftp",
            ComponentFacts::new()
                .package("vsftpd", None)
                .holds("hosting.ftp.component.accounts", 0),
        ),
        (
            "hosting.database",
            ComponentFacts::new()
                .package("MariaDB", found("11.8.3"))
                .holds("hosting.database.component.servers", 1)
                .holds("hosting.database.component.databases", 0),
        ),
        (
            "dns",
            ComponentFacts::new()
                .package("BIND", None)
                .holds("dns.component.zones", 0),
        ),
        (
            "hosting.mail",
            ComponentFacts::new()
                .package("Postfix", found("3.10.5"))
                .package("Dovecot", found("2.4.1"))
                .holds("hosting.mail.component.mailboxes", 0),
        ),
        (
            "hosting.backup",
            ComponentFacts::new()
                .holds("hosting.backup.component.backups", 0)
                .holds("hosting.backup.component.schedules", 0),
        ),
    ] {
        assert_eq!(gathered(&harness, id).await, facts, "{id}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn every_job_service_kind_limit_and_setting_has_a_component_or_is_always_shown() {
    let site = Site::new();
    let harness = switched(&site).await;
    let registry = harness.registry();
    let contributions = registry.contributions();
    let jobs: Vec<&str> = contributions.of::<CronJob>().map(CronJob::id).collect();
    let kinds: Vec<&str> = contributions
        .of::<ServiceKindDef>()
        .map(ServiceKindDef::kind)
        .collect();
    let limits: Vec<&str> = contributions.of::<LimitDef>().map(LimitDef::key).collect();
    let settings: Vec<&str> = contributions
        .of::<SettingDef>()
        .map(SettingDef::key)
        .collect();
    let ours: BTreeSet<&str> = [&keel_panel::MANIFEST, &keel_dns::MANIFEST]
        .into_iter()
        .flat_map(|product| {
            let bridged = product
                .bridges
                .iter()
                .flat_map(|bridge| [bridge.local, bridge.remote]);
            product.modules.iter().copied().chain(bridged)
        })
        .map(|module| module.id)
        .collect();
    let mut always = BTreeSet::new();
    for keys in [jobs, kinds, limits, settings] {
        assert!(!keys.is_empty());
        for key in keys {
            let module = key.split('.').next().expect("a module prefix");
            if ours.contains(module) && registry.components().covering(key).is_none() {
                always.insert(key);
            }
        }
    }
    assert_eq!(always.into_iter().collect::<Vec<_>>(), ALWAYS);
    harness.finish().await;
}

#[tokio::test]
async fn the_components_screen_and_its_dialog_say_what_keeps_working() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = active_user(&harness, "alice").await;
    data(
        &harness
            .call(
                Who::A1,
                SITE_CREATE,
                json!({ "user": alice, "domain": "example.net" }),
            )
            .await,
    );
    let listed = harness
        .call(
            Who::Admin,
            "keel.component.list",
            json!({ "page": 1, "pageSize": 50 }),
        )
        .await;
    let web = data(&listed)["data"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["id"] == "hosting.site")
        .expect("the web server");
    assert_eq!(web["facts"], json!("1 site"));
    let programs: Vec<String> = data(&listed)["data"]
        .as_array()
        .expect("rows")
        .iter()
        .filter(|row| row["program"] == true)
        .map(|row| {
            format!(
                "{} {} {}",
                row["id"].as_str().expect("an id"),
                row["state"].as_str().unwrap_or("unknown"),
                row["facts"].as_str().unwrap_or("-")
            )
        })
        .collect();
    assert_eq!(
        programs,
        [
            "hosting.site:nginx installed 1.26.3",
            "hosting.site:php running 8.4.29",
            "hosting.ftp:vsftpd absent -",
            "hosting.database:mariadb installed 11.8.3",
            "hosting.database:postgresql absent -",
            "hosting.mail:postfix installed 3.10.5",
            "hosting.mail:dovecot stopped 2.4.1",
        ]
    );
    let preview = harness
        .call(
            Who::Admin,
            "keel.component.preview",
            json!({ "ids": ["hosting.site"] }),
        )
        .await;
    let banner = data(&preview)["banner"].as_str().expect("a banner");
    assert!(
        banner.contains("1 site keeps working, its certificate is renewed."),
        "{banner}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn what_a_component_holds_is_still_said_when_the_server_cannot_name_its_package() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = active_user(&harness, "alice").await;
    data(
        &harness
            .call(
                Who::A1,
                SITE_CREATE,
                json!({ "user": alice, "domain": "example.net" }),
            )
            .await,
    );
    site.silence("dpkg-query", true);
    let database = ComponentFacts::new()
        .holds("hosting.database.component.servers", 1)
        .holds("hosting.database.component.databases", 0);
    assert_eq!(gathered(&harness, "hosting.database").await, database);
    let listed = harness
        .call(
            Who::Admin,
            "keel.component.list",
            json!({ "page": 1, "pageSize": 50 }),
        )
        .await;
    let web = data(&listed)["data"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["id"] == "hosting.site")
        .expect("the web server");
    assert_eq!(web["facts"], json!("1 site"));
    harness.finish().await;
}

#[tokio::test]
async fn the_hint_under_the_login_speaks_of_sites_only_while_the_web_server_is_on() {
    let site = Site::new();
    let harness = switched(&site).await;
    let hint = async || {
        let reply = harness
            .call(Who::Reseller, "hosting.user.defaults", json!({}))
            .await;
        data(&reply)["loginHint"]
            .as_str()
            .expect("a hint")
            .to_owned()
    };
    let home = "Home: /var/www/keel-panel-<login>";
    let on = hint().await;
    assert!(
        on.ends_with(&format!(
            "{home}, sites go to /var/www/keel-panel-<login>/<domain>"
        )),
        "{on}"
    );
    turn_off(&harness, &["hosting.site"]).await;
    let off = hint().await;
    assert!(off.ends_with(home), "{off}");
    harness.finish().await;
}

#[tokio::test]
async fn a_remote_database_server_counts_as_holding_when_the_local_one_is_not_installed() {
    let site = Site::new();
    fs::write(site.path("bin/dpkg-query"), "#!/bin/sh\nexit 1\n").expect("no package");
    let harness = panel(&site).await;
    let nothing = ComponentFacts::new()
        .package("MariaDB", None)
        .holds("hosting.database.component.servers", 0)
        .holds("hosting.database.component.databases", 0);
    assert_eq!(gathered(&harness, "hosting.database").await, nothing);
    rows(&harness, REMOTE).await;
    let remote = ComponentFacts::new()
        .package("MariaDB", None)
        .holds("hosting.database.component.servers", 1)
        .holds("hosting.database.component.databases", 0);
    assert_eq!(gathered(&harness, "hosting.database").await, remote);
    harness.finish().await;
}

#[tokio::test]
async fn with_web_mail_and_files_off_an_administrator_keeps_databases_dns_users_and_the_server() {
    let site = Site::new();
    let harness = switched(&site).await;
    let before = boot_of(&harness).await;
    turn_off(&harness, &["hosting.site", "hosting.mail", "hosting.file"]).await;
    let after = boot_of(&harness).await;
    let others = |boot: &Value| -> Vec<Value> {
        boot["menu"]
            .as_array()
            .expect("groups")
            .iter()
            .filter(|group| group["id"] != "panel")
            .cloned()
            .collect()
    };
    let group = after["menu"]
        .as_array()
        .expect("groups")
        .iter()
        .find(|group| group["id"] == "panel")
        .expect("the panel group");
    assert_eq!(
        listed(&group["items"], "path"),
        ["panel/db", "panel/users", "panel/server"]
    );
    assert_eq!(others(&after), others(&before));
    assert!(listed(&before["shortcuts"], "screen").contains(&SITE_CREATE.to_owned()));
    assert!(!listed(&after["shortcuts"], "screen").contains(&SITE_CREATE.to_owned()));
    let sites = "hosting.site.widget".to_owned();
    assert!(listed(&before["dashboard"], "func").contains(&sites));
    assert!(!listed(&after["dashboard"], "func").contains(&sites));
    assert!(listed(&after["dashboard"], "func").contains(&"hosting.database.widget".to_owned()));
    harness.finish().await;
}

#[tokio::test]
async fn the_user_screens_and_the_site_form_lose_what_belongs_to_a_component_that_is_off() {
    let site = Site::new();
    let harness = switched(&site).await;
    turn_off(&harness, &["hosting.site", "hosting.mail", "dns"]).await;
    let gone = [
        "sites",
        "mailDomains",
        "mailboxes",
        "dnsZones",
        "ftpAccounts",
        "certificates",
    ];
    for (name, side) in [
        (PROVISION, "params"),
        ("hosting.user.edit", "params"),
        ("hosting.user.values", "result"),
        ("hosting.user.defaults", "result"),
    ] {
        let shown = properties(&harness, name, side);
        for field in gone {
            assert!(!shown.contains(&field.to_owned()), "{name}: {shown:?}");
            let hint = format!("{field}Hint");
            assert!(!shown.contains(&hint), "{name}: {shown:?}");
        }
        assert!(shown.contains(&"databases".to_owned()), "{name}: {shown:?}");
    }
    let columns = listed(
        &descriptor(&harness, "hosting.user.list")["ui"]["columns"],
        "key",
    );
    assert!(!columns.contains(&"siteCount".to_owned()), "{columns:?}");
    assert!(columns.contains(&"databaseCount".to_owned()), "{columns:?}");
    harness.finish().await;
}

#[tokio::test]
async fn the_site_form_offers_no_zone_and_no_zone_is_made_while_dns_is_off() {
    let site = Site::new();
    let harness = switched(&site).await;
    let alice = active_user(&harness, "alice").await;
    turn_off(&harness, &["dns"]).await;
    let mut internal = harness.principal(Who::A1).clone();
    internal.via = Via::Internal;
    data(
        &harness
            .call_as_principal(
                &internal,
                SITE_CREATE,
                json!({ "user": alice, "domain": "example.net", "dnsZone": true }),
            )
            .await,
    );
    assert!(rows(&harness, "SELECT name FROM dns_zone").await.is_empty());
    let offered = properties(&harness, SITE_CREATE, "params");
    assert!(!offered.contains(&"dnsZone".to_owned()), "{offered:?}");
    harness.finish().await;
}

#[tokio::test]
async fn saving_a_user_keeps_the_limits_of_a_component_that_is_off_and_a_new_one_stores_none() {
    let site = Site::new();
    let harness = switched(&site).await;
    let (id, _) = provisioned(
        &harness,
        json!({ "login": "first", "password": PASSWORD, "sites": 3, "databases": 4 }),
    )
    .await;
    let stored = rows(&harness, LIMITS).await;
    assert_eq!(stored.len(), 2, "{stored:?}");
    turn_off(&harness, &["hosting.site", "hosting.database"]).await;
    data(
        &harness
            .call(
                Who::Reseller,
                "hosting.user.edit",
                json!({ "id": id, "shell": true, "comment": "kept" }),
            )
            .await,
    );
    provisioned(&harness, json!({ "login": "second", "password": PASSWORD })).await;
    assert_eq!(rows(&harness, LIMITS).await, stored);
    harness.finish().await;
}

#[tokio::test]
async fn a_user_with_a_site_is_not_deleted_and_the_refusal_says_where_the_hidden_site_is() {
    let site = Site::new();
    let harness = switched(&site).await;
    let alice = active_user(&harness, "alice").await;
    data(
        &harness
            .call(
                Who::A1,
                SITE_CREATE,
                json!({ "user": alice, "domain": "example.net" }),
            )
            .await,
    );
    let note = async || {
        let reply = harness
            .call(Who::A1, "hosting.user.delete", json!({ "ids": [alice] }))
            .await;
        let error = reply.error().expect("the user still serves a site").clone();
        assert_eq!(
            error.fields[0].key.as_deref(),
            Some("hosting.site.error.user_busy"),
            "{error:?}"
        );
        error.fields[0].params["note"].clone()
    };
    assert_eq!(note().await, json!(""));
    turn_off(&harness, &["hosting.site"]).await;
    assert_eq!(
        note().await,
        json!(". Web server is turned off, turn it on in Installation → Components to see them.")
    );
    harness.finish().await;
}

#[tokio::test]
async fn certificates_are_still_renewed_on_schedule_while_the_web_server_is_off() {
    let site = Site::new();
    let harness = switched(&site).await;
    turn_off(&harness, &["hosting.site"]).await;
    run_job(&harness, "hosting.certificate.renew").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_service_of_a_component_that_is_off_shows_only_when_installed_and_raises_nothing() {
    let site = Site::new();
    fs::write(site.path("bin/systemctl"), SYSTEMCTL).expect("the units of the test");
    let harness = switched(&site).await;
    turn_off(&harness, &["hosting.site", "hosting.mail"]).await;
    let reply = harness
        .call(
            Who::Admin,
            "hosting.service.list",
            json!({ "page": 1, "pageSize": 50 }),
        )
        .await;
    assert_eq!(
        listed(&data(&reply)["data"], "name"),
        ["dovecot", "named", "php8.4-fpm"]
    );
    let fields = |shown: &Value| -> BTreeSet<String> {
        shown
            .as_object()
            .expect("an object")
            .keys()
            .cloned()
            .collect()
    };
    let left: BTreeSet<String> = ["bind", "kernel", "mariadb"].map(str::to_owned).into();
    let called = harness.call(Who::Admin, SOFTWARE, json!({})).await;
    assert_eq!(fields(data(&called)), left);
    let schema: BTreeSet<String> = properties(&harness, SOFTWARE, "result")
        .into_iter()
        .collect();
    assert_eq!(schema, left);
    let http = harness.http().await;
    let home = http.get(Who::Admin, "/api/v1/home?wait=true").await.json();
    http.stop().await.expect("the server stops");
    let card = home["cards"]
        .as_array()
        .expect("cards")
        .iter()
        .find(|card| card["func"] == SOFTWARE)
        .expect("the software card");
    assert_eq!(fields(&card["state"]["body"]["data"]), left);
    run_job(&harness, "notify.problems.poll").await;
    assert_eq!(rows(&harness, OPEN_DOWN).await, ["named"]);
    harness.finish().await;
}
