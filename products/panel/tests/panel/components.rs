use std::collections::BTreeSet;
use std::fs;

use keel::prelude::*;
use keel::sdk::runtime::CallBuilder;
use keel::sdk::{ServiceKindDef, serde_json};
use keel::types::{ErrorCode, Via};
use keel_kernel::http::Projection;
use keel_system::cron::api::CronJob;
use keel_testkit::{Harness, Who, tokio};

use crate::bridge::with_dns;
use crate::db_drops::gone_from;
use crate::db_network::{refused, state_of};
use crate::stops::{preview, switch};
use crate::support::{
    Site, composed_data, composed_ftp, create, data, eventually, panel, rows, run_job,
    state_becomes,
};

const OFF: &str = "keel.component.off";
const ON: &str = "keel.component.on";
const RENEW: &str = "hosting.certificate.renew";
const BACKUPS: &str = "hosting.backup.scheduled";
const SETTLED: &str =
    "SELECT count(*)::text FROM keel_outbox WHERE type = 'keel.component.settled'";
const ORDERED: &str =
    "SELECT count(*)::text FROM task_job WHERE function = 'hosting.certificate.issue'";
const SITE_CREATE: &str = "hosting.site.create";
const SOFTWARE: &str = "hosting.service.software";
const MARIADB: &str = "hosting.database:mariadb";
const DATABASE_CREATE: &str = "hosting.database.create";
const DATABASE_USER_CREATE: &str = "hosting.database.user.create";
const PROVISION: &str = "hosting.user.provision";
const PASSWORD: &str = "kV7r-p2Qx-9mTz-LwE4";
const LIMITS: &str = "SELECT account_id || ' ' || key || ' ' || value::text FROM keel_limit WHERE key LIKE 'hosting.%.max' OR key = 'dns.zones' ORDER BY 1";
const OPEN_DOWN: &str = "SELECT subject FROM notify_problem WHERE key = 'hosting.service.down' AND open ORDER BY subject";
pub(crate) const REMOTE: &str = "INSERT INTO hosting_database_server (id, name, kind, via, host, port, login, password_enc, tls, state, created_at, updated_at) VALUES ('remote', 'Remote', 'postgresql', 'network', 'db.example.net', 5432, 'keel', 'sealed', 'off', 'connected', now(), now()) RETURNING id";
const ALWAYS: [&str; 4] = [
    "host.address.main",
    "host.address.outside",
    "hosting.users",
    "import.secret.prune",
];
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

pub(crate) async fn turn_off(harness: &Harness, ids: &[&str]) {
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

pub(crate) fn descriptor(harness: &Harness, name: &str) -> Value {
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
async fn the_panel_declares_its_components_and_each_says_what_it_runs_on_and_holds() {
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
            #[cfg(feature = "access")]
            ("hosting.schedule", vec![]),
            #[cfg(feature = "access")]
            ("hosting.access", vec![]),
        ]
    );
    let found = |version: &str| Some(version.to_owned());
    for (id, facts) in [
        (
            "hosting.site",
            ComponentFacts::new()
                .package("nginx", found("1.26.3"))
                .package("PHP", found("8.4"))
                .holds("hosting.site.component.sites", 0)
                .affects("hosting.site.component.certificates", 0),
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
                .holds("hosting.database.component.databases", 0)
                .affects("hosting.database.component.here", 0)
                .affects("hosting.database.component.outside", 1)
                .affects("hosting.database.component.copies", 0)
                .affects("hosting.database.component.dumps", 0),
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
                .holds("hosting.mail.component.mailboxes", 0)
                .affects("hosting.mail.component.queue", 1),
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
    #[cfg(feature = "access")]
    assert_eq!(
        gathered(&harness, "hosting.schedule").await,
        ComponentFacts::new().holds("hosting.schedule.component.tasks", 0)
    );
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
async fn the_components_screen_says_what_the_web_server_runs_on_and_holds() {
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
            "hosting.site:nginx running 1.26.3",
            "hosting.site:php running 8.4.29, no modules",
            "hosting.ftp:vsftpd absent -",
            "hosting.database:mariadb installed 11.8.3",
            "hosting.database:postgresql absent Install",
            "hosting.mail:postfix running 3.10.5",
            "hosting.mail:dovecot running 2.4.1",
            #[cfg(feature = "access")]
            "hosting.access:ssh absent -",
        ]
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
        .holds("hosting.database.component.databases", 0)
        .affects("hosting.database.component.here", 0)
        .affects("hosting.database.component.outside", 1)
        .affects("hosting.database.component.copies", 0)
        .affects("hosting.database.component.dumps", 0);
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
        .holds("hosting.database.component.databases", 0)
        .affects("hosting.database.component.here", 0)
        .affects("hosting.database.component.outside", 0)
        .affects("hosting.database.component.copies", 0)
        .affects("hosting.database.component.dumps", 0);
    assert_eq!(gathered(&harness, "hosting.database").await, nothing);
    rows(&harness, REMOTE).await;
    let remote = ComponentFacts::new()
        .package("MariaDB", None)
        .holds("hosting.database.component.servers", 1)
        .holds("hosting.database.component.databases", 0)
        .affects("hosting.database.component.here", 0)
        .affects("hosting.database.component.outside", 0)
        .affects("hosting.database.component.copies", 0)
        .affects("hosting.database.component.dumps", 0);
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
        [
            "panel/db",
            "panel/backup/storages",
            #[cfg(feature = "access")]
            "panel/schedule",
            "panel/users",
        ]
    );
    let mut kept = others(&before);
    for group in &mut kept {
        let items = group["items"].as_array_mut().expect("items");
        items.retain(|item| item["path"] != "monitor/config");
    }
    assert_ne!(kept, others(&before));
    assert_eq!(others(&after), kept);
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
                json!({ "id": id, "comment": "kept" }),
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

async fn made(harness: &Harness, function: &str, params: Value) -> String {
    let reply = harness.call(Who::A1, function, params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

async fn certified(harness: &Harness, site: &str, days: i64) -> String {
    let sql = format!(
        "INSERT INTO hosting_certificate (id, account_id, site_id, domain, kind, state, installed, not_after, created_at, updated_at) SELECT s.id, s.account_id, s.id, s.domain, 'acme', 'active', 'keel-panel-old', timestamptz '{}' + interval '{days} days', now(), now() FROM hosting_site s WHERE s.id = '{site}' RETURNING id",
        harness.clock().now().to_rfc3339()
    );
    rows(harness, &sql).await.remove(0)
}

async fn settled(harness: &Harness, times: usize) {
    eventually(&format!("{times} settled"), async || {
        rows(harness, SETTLED).await == [times.to_string()]
    })
    .await;
}

fn unprepared() -> Vec<(String, Value)> {
    let state = json!(["unfinished", "On, but its programs are not ready"]);
    let ssh = cfg!(feature = "access").then(|| ("hosting.access".to_owned(), state));
    ssh.into_iter().collect()
}

async fn states_of(harness: &Harness) -> Vec<(String, Value)> {
    let page = harness
        .call(Who::Admin, "keel.component.list", json!({}))
        .await;
    let rows = data(&page)["data"].as_array().expect("rows").clone();
    rows.iter()
        .filter(|row| row["program"] != true && row["state"] != "on")
        .map(|row| {
            let id = row["id"].as_str().expect("an id").to_owned();
            (id, json!([row["state"], row["stateText"]]))
        })
        .collect()
}

#[tokio::test]
async fn the_web_server_stops_with_ftp_and_php_and_its_dialog_counts_what_that_changes() {
    let site = Site::new();
    let harness = composed_ftp(&site).boot().await;
    let alice = active_user(&harness, "alice").await;
    let first = json!({ "user": alice, "domain": "a.example", "root": "public" });
    let first = made(&harness, SITE_CREATE, first).await;
    let second = json!({ "user": alice, "domain": "b.example" });
    made(&harness, SITE_CREATE, second).await;
    certified(&harness, &first, 60).await;
    for name in ["one", "two"] {
        let account =
            json!({ "site": first, "name": name, "directory": "uploads", "password": PASSWORD });
        made(&harness, "hosting.ftp.create", account).await;
    }
    let nightly = json!({ "site": first, "schedule": "0 3 * * *" });
    made(&harness, "hosting.backup.schedule.create", nightly).await;
    let preview = async |id: &str| {
        let ids = json!({ "ids": [id] });
        let reply = harness
            .call(Who::Admin, "keel.component.preview", ids)
            .await;
        data(&reply).clone()
    };
    let mut told = preview("hosting.site").await;
    let option = told.as_object_mut().and_then(|told| told.remove("option"));
    let option = option.expect("the choice to only hide it");
    assert_eq!(option["param"], "hide");
    assert_eq!(
        option["label"],
        "Only hide it, keep nginx, PHP 8.3, PHP 8.4 and vsftpd running"
    );
    assert_eq!(
        option["hint"],
        "2 sites keep working, their certificates are renewed, FTP accounts keep signing in and scheduled backups are made"
    );
    assert_eq!(
        option["content"]["banner"],
        "Nothing is stopped or deleted. 2 sites keep working, their certificates are renewed, 2 FTP accounts keep working and scheduled backups are made. Turn it on again here at any time."
    );
    assert_eq!(
        told,
        json!({
            "title": "Turn off Web server",
            "banner": "nginx, PHP 8.3, PHP 8.4 and vsftpd stop now and stay stopped after a restart of the server. Sites, files and settings are kept.",
            "banner_status": "warning",
            "text": "What this changes",
            "items": [
                "2 sites no longer open",
                "Certificates are not renewed until it is on again",
                "2 FTP accounts can no longer sign in, they need Web server",
                "1 backup schedule is paused, it needs Web server",
                "WWW, FTP accounts, Copies, Rules, Schedules and Config files leave the menu for everyone",
                "Problems about them are no longer reported",
            ],
        })
    );
    let backups = preview("hosting.backup").await;
    assert_eq!(backups["banner"], "Backups and schedules are kept.");
    assert_eq!(
        (&backups["banner_status"], &backups["option"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(backups["items"][0], "1 backup schedule is paused");

    let ids = json!({ "ids": ["hosting.site"] });
    let stopped = ["vsftpd", "nginx", "php8.3-fpm", "php8.4-fpm"];
    let pressed = json!({ "ids": ["hosting.site"], "changed": true, "services": stopped });
    let commands = || -> Vec<String> {
        let mut calls = site.calls();
        calls.retain(|call| call.contains("--now"));
        calls
    };
    let off = harness.call(Who::Admin, OFF, ids.clone()).await;
    assert_eq!(data(&off), &pressed);
    settled(&harness, 1).await;
    assert_eq!(
        commands(),
        stopped.map(|unit| format!("systemctl disable --now {unit}"))
    );
    let with = json!(["off", "Off with Web server"]);
    let mut expected = vec![
        ("hosting.site".to_owned(), json!(["off", null])),
        ("hosting.ftp".to_owned(), with.clone()),
        ("hosting.backup".to_owned(), with),
    ];
    expected.extend(unprepared());
    assert_eq!(states_of(&harness).await, expected);
    let record =
        "SELECT (value->'hosting.site'->'stopped')::text FROM keel_kv WHERE key = 'components'";
    assert_eq!(
        rows(&harness, record).await,
        [json!(stopped).to_string().replace(',', ", ")]
    );

    let on = harness.call(Who::Admin, ON, ids).await;
    assert_eq!(data(&on), &pressed);
    settled(&harness, 2).await;
    let mut started = stopped;
    started.reverse();
    assert_eq!(
        commands()[4..],
        started.map(|unit| format!("systemctl enable --now {unit}"))
    );
    assert_eq!(states_of(&harness).await, unprepared());
    harness.finish().await;
}

#[tokio::test]
async fn certificates_and_scheduled_backups_wait_while_the_web_server_is_off_and_not_while_it_is_hidden()
 {
    let site = Site::new();
    let start = "2026-09-26T02:30:00Z".parse().expect("an instant");
    let harness = composed_ftp(&site).clock(start).boot().await;
    let nowhere =
        json!({ "key": "hosting.certificate.directory", "value": "https://127.0.0.1:9/directory" });
    data(&harness.call(Who::Admin, "settings.set", nowhere).await);
    let alice = active_user(&harness, "alice").await;
    let mut sites = Vec::new();
    for domain in ["a.example", "b.example"] {
        let params = json!({ "user": alice, "domain": domain });
        sites.push(made(&harness, SITE_CREATE, params).await);
    }
    certified(&harness, &sites[0], 10).await;
    let far = certified(&harness, &sites[1], 60).await;
    let nightly = json!({ "site": sites[0], "schedule": "0 3 * * *" });
    made(&harness, "hosting.backup.schedule.create", nightly).await;
    let ordered = async || -> u64 {
        let count = rows(&harness, ORDERED).await.remove(0);
        count.parse().expect("a count")
    };

    let hide = json!({ "ids": ["hosting.site"], "hide": true });
    data(&harness.call(Who::Admin, OFF, hide).await);
    run_job(&harness, RENEW).await;
    eventually("the certificate that is due is ordered", async || {
        ordered().await == 1
    })
    .await;

    turn_off(&harness, &["hosting.site"]).await;
    settled(&harness, 1).await;
    run_job(&harness, RENEW).await;
    assert_eq!(ordered().await, 1);
    let mut internal = harness.principal(Who::Admin).clone();
    internal.via = Via::Internal;
    let order = harness
        .call_as_principal(&internal, "hosting.certificate.issue", json!({ "id": far }))
        .await;
    let paused = "hosting.certificate.error.paused";
    assert_eq!(order.error().expect("a refusal").key, paused);
    let kept = format!(
        "SELECT state || ' ' || error || ' ' || installed FROM hosting_certificate WHERE id = '{far}'"
    );
    assert_eq!(
        rows(&harness, &kept).await,
        [format!("error {paused} keel-panel-old")]
    );
    harness
        .clock()
        .set("2026-09-28T03:00:00Z".parse().expect("an instant"));
    run_job(&harness, BACKUPS).await;
    let next =
        "SELECT to_char(next_at AT TIME ZONE 'UTC', 'MM-DD HH24:MI') FROM hosting_backup_schedule";
    assert_eq!(rows(&harness, next).await, ["09-29 03:00"]);

    let on = json!({ "ids": ["hosting.site"] });
    data(&harness.call(Who::Admin, ON, on).await);
    eventually("both certificates are ordered at once", async || {
        ordered().await >= 3
    })
    .await;
    run_job(&harness, BACKUPS).await;
    let taken = "SELECT count(*)::text FROM task_job WHERE function = 'hosting.backup.run'";
    assert_eq!(rows(&harness, taken).await, ["0"]);
    harness.finish().await;
}

#[tokio::test]
async fn accounts_and_users_are_managed_while_the_web_server_is_off_and_it_starts_with_what_was_written()
 {
    let site = Site::new();
    let harness = composed_ftp(&site).boot().await;
    let alice = active_user(&harness, "alice").await;
    let bob = active_user(&harness, "bob").await;
    let params = json!({ "user": alice, "domain": "a.example" });
    made(&harness, SITE_CREATE, params).await;
    eventually("the site is served", async || {
        rows(&harness, "SELECT state FROM hosting_site").await == ["active"]
    })
    .await;
    turn_off(&harness, &["hosting.site"]).await;
    settled(&harness, 1).await;
    let gone = json!({ "ids": [bob] });
    data(&harness.call(Who::A1, "hosting.user.delete", gone).await);
    eventually("bob is removed", async || {
        site.passwd_line("hp_bob").is_none()
    })
    .await;
    let account = json!({ "id": harness.fixtures().accounts.a1 });
    for (verb, refused) in [("suspend", true), ("resume", false), ("suspend", true)] {
        let function = format!("keel.account.{verb}");
        data(
            &harness
                .call(Who::Reseller, &function, account.clone())
                .await,
        );
        eventually(&format!("the site after {verb}"), async || {
            fs::read_to_string(site.vhost("a.example"))
                .is_ok_and(|text| text.contains("return 403;") == refused)
                && site.locked("hp_alice") == refused
        })
        .await;
    }
    let sites = "SELECT state || coalesce(error, '') FROM hosting_site";
    eventually("the site has no error", async || {
        rows(&harness, sites).await == ["active"]
    })
    .await;
    let before = site.calls().len();
    let on = json!({ "ids": ["hosting.site"] });
    data(&harness.call(Who::Admin, ON, on).await);
    settled(&harness, 2).await;
    assert_eq!(states_of(&harness).await, unprepared());
    let started = site.calls()[before..].to_vec();
    assert!(
        started.contains(&"systemctl enable --now nginx".to_owned()),
        "{started:?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_web_server_in_front_of_the_panel_is_hidden_but_not_stopped() {
    let site = Site::new();
    let harness = composed_ftp(&site)
        .trusted_proxies(&["127.0.0.1/32"])
        .boot()
        .await;
    let ids = json!({ "ids": ["hosting.site"] });
    let refused = async |function: &str| {
        let reply = harness.call(Who::Admin, function, ids.clone()).await;
        let error = reply.error().expect("a refusal");
        assert_eq!(error.key, "keel.component.error.carries_panel");
        assert_eq!(
            json!(error.params),
            json!({ "name": "Web server", "id": "hosting.site", "proxy": "127.0.0.1/32" })
        );
    };
    let preview = "keel.component.preview";
    let told = harness.call(Who::Admin, preview, ids.clone()).await;
    let told = data(&told);
    assert_eq!(
        told["banner"],
        "Web server cannot be stopped: the panel itself opens through it, since trusted_proxies in its configuration names 127.0.0.1/32, and that is this server. The panel would close with it. Web server will only be hidden. Nothing is stopped or deleted. Turn it on again here at any time."
    );
    assert_eq!(
        (&told["option"]["param"], &told["option"]["always"]),
        (&json!("hide"), &json!(true))
    );
    for content in [told, &told["option"]["content"]] {
        assert_eq!(content["banner_status"], "warning", "{content}");
    }
    refused(OFF).await;
    let hide = json!({ "ids": ["hosting.site"], "hide": true });
    data(&harness.call(Who::Admin, OFF, hide).await);
    for function in [preview, OFF] {
        refused(function).await;
    }
    turn_off(&harness, &["hosting.ftp"]).await;
    settled(&harness, 1).await;
    let calls = site.calls();
    assert!(!calls.iter().any(|call| call.ends_with("--now nginx")));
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

#[tokio::test]
async fn mariadb_turns_off_alone_without_databases_of_the_panel_and_leaves_the_other_servers() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    active_user(&harness, "alice").await;
    rows(&harness, REMOTE).await;
    let held = async |databases: u64, logins: u64| {
        for function in ["keel.component.preview", OFF] {
            let ids = json!({ "ids": [MARIADB] });
            let reply = harness.call(Who::Admin, function, ids).await;
            let error = reply
                .error()
                .expect("MariaDB still holds rows of the panel");
            assert_eq!(error.key, "hosting.database.engine.mariadb.in_use");
            assert_eq!(error.params["databases"], json!(databases));
            assert_eq!(error.params["logins"], json!(logins));
        }
    };
    let delete = async |function: &str, id: &str| {
        data(
            &harness
                .call(Who::A1, function, json!({ "ids": [id] }))
                .await,
        );
    };
    let base = json!({ "name": "hp_alice_wp" });
    let id = made(&harness, DATABASE_CREATE, base.clone()).await;
    state_of(&harness, "hosting_database", &id, "active").await;
    held(1, 0).await;
    delete("hosting.database.delete", &id).await;
    gone_from(&harness, "hosting_database", &id).await;
    let login = json!({ "name": "hp_alice_app", "password": PASSWORD });
    let id = made(&harness, DATABASE_USER_CREATE, login.clone()).await;
    state_of(&harness, "hosting_database_user", &id, "active").await;
    held(0, 1).await;
    delete("hosting.database.user.delete", &id).await;
    gone_from(&harness, "hosting_database_user", &id).await;

    let marked = "UPDATE hosting_database_server SET unassigned_count = 2, state = 'error' WHERE id = 'local' RETURNING id";
    rows(&harness, marked).await;
    let told = preview(&harness, MARIADB).await;
    assert_eq!(told["title"], "Turn off MariaDB");
    assert_eq!(
        told["banner"],
        "mariadb stops now and stays stopped after a restart of the server. The data and settings of MariaDB are kept. Databases on other servers and the database of the panel keep working."
    );
    assert_eq!(
        told["items"],
        json!([
            "New databases and database users cannot be created on this server",
            "MariaDB leaves the list of database servers until it is turned on",
            "Databases on this server that are not in the panel stop too",
        ])
    );
    let servers = async |function: &str, field: &str| {
        let reply = harness.call(Who::Admin, function, json!({})).await;
        listed(&data(&reply)["data"], field)
    };
    let named = async |id: &str| {
        let search = json!({ "search": id });
        let function = "hosting.database.server.options";
        let reply = harness.call(Who::A1, function, search).await;
        listed(&data(&reply)["data"], "value")
    };
    let proposed = async || {
        let function = "hosting.database.defaults";
        let reply = harness.call(Who::A1, function, json!({})).await;
        data(&reply)["server"].clone()
    };
    assert_eq!(proposed().await, "local");
    assert_eq!(named("local").await, ["local"]);
    assert_eq!(switch(&harness, "off", MARIADB).await, json!(["mariadb"]));
    assert_eq!(proposed().await, "remote");
    assert!(named("local").await.is_empty());
    let mut commands = site.calls();
    commands.retain(|call| call.contains("--now"));
    assert_eq!(commands, ["systemctl disable --now mariadb"]);
    for (function, field) in [
        ("hosting.database.server.list", "id"),
        ("hosting.database.server.options", "value"),
    ] {
        assert_eq!(servers(function, field).await, ["remote"], "{function}");
    }
    let facts = ComponentFacts::new()
        .package("MariaDB", "11.8.3".to_owned())
        .holds("hosting.database.component.servers", 1)
        .holds("hosting.database.component.databases", 0)
        .affects("hosting.database.component.here", 0)
        .affects("hosting.database.component.outside", 0)
        .affects("hosting.database.component.copies", 0)
        .affects("hosting.database.component.dumps", 0);
    assert_eq!(gathered(&harness, "hosting.database").await, facts);
    let counted = harness
        .call(Who::Admin, "hosting.database.unassigned.count", json!({}))
        .await;
    assert_eq!(data(&counted)["count"], Value::Null);
    run_job(&harness, "notify.problems.poll").await;
    let down = "SELECT subject FROM notify_problem WHERE key = 'hosting.database.server.down'";
    assert!(rows(&harness, down).await.is_empty());
    for (function, params) in [(DATABASE_CREATE, &base), (DATABASE_USER_CREATE, &login)] {
        let reply = harness.call(Who::A1, function, params.clone()).await;
        assert_eq!(
            refused(&reply),
            (
                ErrorCode::Validation,
                "hosting.database.error.engine_off".to_owned(),
                Some("server".to_owned())
            )
        );
    }

    let unreached =
        "UPDATE hosting_database_server SET state = 'error' WHERE id = 'remote' RETURNING id";
    rows(&harness, unreached).await;
    assert_eq!(proposed().await, Value::Null);

    assert_eq!(switch(&harness, "on", MARIADB).await, json!(["mariadb"]));
    let on = servers("hosting.database.server.options", "value").await;
    assert_eq!(on, ["local", "remote"]);
    made(&harness, DATABASE_CREATE, base).await;
    harness.finish().await;
}
