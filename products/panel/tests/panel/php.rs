use std::fs;
use std::path::Path;

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, SoftwareHost, Who, tokio};
use tempfile::TempDir;

use crate::support::{PHP, Site, composed_software, create, data, eventually, rows, state_becomes};

const PAGE: &str = "hosting.site.php.modules";
const SAVE: &str = "hosting.site.php.module.save";
const MODULES: &str = "hosting.site.php.module.options";
const RELEASES: &str = "hosting.site.php.release.options";
const FOLLOWS: &str =
    "SELECT state FROM task_job WHERE function = 'hosting.site.php.module.follow' ORDER BY id";
const PACKAGES: &str = "php-gd, php-xml, php8.4-opcache";
const NOT_INSTALLED: &str = "Not installed so far: xml.";
const LOOKS_OF_ONE_ORDER: usize = 10;
const BUILD: &str = "8.4.29-1~deb13u1";

struct Server {
    site: Site,
    dir: TempDir,
    software: SoftwareHost,
}

impl Server {
    fn new() -> Self {
        let site = Site::new();
        let dir = tempfile::tempdir().expect("a temporary directory");
        let software = SoftwareHost::new(dir.path()).expect("the software host");
        for name in ["php8.4-gd", "php-gd"] {
            software.package(name, "ii ", BUILD).expect("a package");
        }
        Self {
            site,
            dir,
            software,
        }
    }

    async fn boot(&self) -> Harness {
        composed_software(&self.site, &self.software, PACKAGES)
            .boot()
            .await
    }

    async fn restart(&self, harness: Harness) -> Harness {
        self.restart_with(harness, |_| {}).await
    }

    async fn restart_with(&self, harness: Harness, before: impl FnOnce(&SoftwareHost)) -> Harness {
        let policy = policy_of_the_job(self.dir.path()).expect("the policy of the job");
        let key = harness.key().clone();
        let database = harness.stop().await;
        let status = self.software.run_job_under(&policy).expect("the job runs");
        assert_eq!(status, 0);
        before(&self.software);
        composed_software(&self.site, &self.software, PACKAGES)
            .key(key)
            .database(database)
            .boot()
            .await
    }

    fn jobs(&self) -> usize {
        self.software
            .calls()
            .expect("the calls")
            .iter()
            .filter(|call| call.starts_with("systemd-run "))
            .count()
    }

    async fn run_next(&self) {
        eventually("the software job is started", async || {
            self.software
                .run_job()
                .map(|status| assert_eq!(status, 0))
                .is_ok()
        })
        .await;
    }
}

fn policy_of_the_job(root: &Path) -> Option<String> {
    let argv = fs::read_to_string(root.join("job")).ok()?;
    fs::read_to_string(argv.lines().nth(3)?).ok()
}

async fn page(harness: &Harness) -> Value {
    data(&harness.call(Who::Admin, PAGE, json!({})).await).clone()
}

async fn installed(harness: &Harness) -> Vec<String> {
    let mut names: Vec<String> = page(harness).await["modules"]
        .as_array()
        .expect("the modules")
        .iter()
        .map(|module| module["name"].as_str().expect("a name").to_owned())
        .collect();
    names.sort();
    names
}

async fn save(harness: &Harness, ticked: &[&str]) -> Reply {
    let modules: Vec<Value> = ticked
        .iter()
        .map(|name| json!({ "name": name, "installed": true }))
        .collect();
    let versions = page(harness).await["versions"].clone();
    let params = json!({ "versions": versions, "modules": modules });
    harness.call(Who::Admin, SAVE, params).await
}

async fn change_one(harness: &Harness, name: &str, installed: bool) -> Reply {
    let modules = json!([{ "name": name, "installed": installed }]);
    harness
        .call(Who::Admin, SAVE, json!({ "modules": modules }))
        .await
}

async fn ask_the_task(harness: &Harness, function: &str) -> Value {
    let one = "SELECT id FROM task_job WHERE function = 'hosting.site.php.module.follow'";
    let id = rows(harness, one).await;
    let reply = harness
        .call(Who::Admin, function, json!({ "id": id[0] }))
        .await;
    data(&reply).clone()
}

async fn log_of_the_task(harness: &Harness) -> String {
    ask_the_task(harness, "task.get").await["logTail"].to_string()
}

async fn follows_become(harness: &Harness, states: &[&str]) {
    eventually(&format!("the tasks are {states:?}"), async || {
        rows(harness, FOLLOWS).await == states
    })
    .await;
}

fn refused(reply: &Reply, code: ErrorCode, key: &str) {
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("{key} was expected"));
    assert_eq!((error.code, error.key.as_str()), (code, key), "{error:?}");
}

fn choice<'a>(choices: &'a Value, value: &str) -> &'a Value {
    choices["data"]
        .as_array()
        .expect("the choices")
        .iter()
        .find(|choice| choice["value"] == value)
        .unwrap_or_else(|| panic!("no choice {value} in {choices}"))
}

fn says(text: &Value, part: &str) -> bool {
    text.as_str().is_some_and(|text| text.contains(part))
}

#[tokio::test]
async fn the_page_ticks_what_is_installed_and_refuses_what_it_cannot_save() {
    let server = Server::new();
    let harness = server.boot().await;
    let user = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &user, "active").await;
    let created = harness
        .call(
            Who::A1,
            "hosting.site.create",
            json!({ "user": user, "domain": "example.com", "php": PHP }),
        )
        .await;
    let served = format!(
        "SELECT state FROM hosting_site WHERE id = '{}'",
        data(&created)["id"].as_str().expect("an id")
    );
    eventually("the site is served", async || {
        rows(&harness, &served).await == ["active"]
    })
    .await;

    let view = page(&harness).await;
    assert_eq!(installed(&harness).await, ["gd", "opcache"]);
    assert_eq!(
        view["versions"],
        json!([{ "version": "8.4", "installed": true, "seen": ["gd", "opcache"] }])
    );
    assert_eq!(view["used"], json!("1 site uses PHP 8.4"));
    assert!(
        says(&view["only"], "carries PHP 8.4 only. Other versions"),
        "{view}"
    );
    assert_eq!(
        view["restart"],
        json!("Version 8.4. PHP restarts after saving")
    );

    let asked = harness.call(Who::Admin, RELEASES, json!({})).await;
    let release = choice(data(&asked), "8.4");
    assert_eq!(release["locked"], json!(["installed"]));
    assert!(says(&release["hint"], "8.4.29"), "{release}");
    let asked = harness.call(Who::Admin, MODULES, json!({})).await;
    let modules = data(&asked);
    assert_eq!(choice(modules, "gd")["locked"], Value::Null);
    assert_eq!(choice(modules, "xml")["locked"], Value::Null);
    for (name, reason) in [
        (
            "curl",
            "root has to add php-curl to packages.allow in /etc/keel/agent.yaml",
        ),
        ("opcache", "A part of PHP, it cannot be removed"),
    ] {
        let module = choice(modules, name);
        assert_eq!(module["locked"], json!(["installed"]), "{module}");
        assert!(says(&module["hint"], reason), "{module}");
    }

    for who in [Who::A1, Who::Reseller] {
        for (func, params) in [
            (PAGE, json!({})),
            (RELEASES, json!({})),
            (MODULES, json!({})),
            (SAVE, json!({ "modules": [] })),
        ] {
            let reply = harness.call(who, func, params).await;
            refused(&reply, ErrorCode::Forbidden, "keel.error.level");
        }
    }

    let unknown = save(&harness, &["gd", "opcache", "nginx"]).await;
    refused(&unknown, ErrorCode::Validation, "keel.error.validation");
    let field = &unknown.error().expect("an error").fields[0];
    assert_eq!(field.key.as_deref(), Some("hosting.site.error.php_module"));
    refused(
        &save(&harness, &["gd", "opcache"]).await,
        ErrorCode::Conflict,
        "hosting.site.error.php_nothing",
    );
    refused(
        &harness.call(Who::Admin, SAVE, json!({})).await,
        ErrorCode::Conflict,
        "hosting.site.error.php_nothing",
    );
    refused(
        &save(&harness, &["gd", "opcache", "curl"]).await,
        ErrorCode::Forbidden,
        "host.error.policy",
    );
    refused(
        &save(&harness, &["opcache", "curl"]).await,
        ErrorCode::Forbidden,
        "hosting.site.error.php_denied",
    );
    assert_eq!(server.jobs(), 0, "a refusal started a job");

    data(
        &harness
            .call(
                Who::Admin,
                "keel.component.off",
                json!({ "ids": ["hosting.site"], "hide": true }),
            )
            .await,
    );
    refused(
        &change_one(&harness, "xml", true).await,
        ErrorCode::Forbidden,
        "keel.error.component_off",
    );
    assert_eq!(server.jobs(), 0, "a part turned off started a job");
    harness.finish().await;
}

#[tokio::test]
async fn one_save_removes_and_then_installs_only_the_difference_in_one_task() {
    let server = Server::new();
    let harness = server.boot().await;

    data(&save(&harness, &["opcache", "xml"]).await);
    assert_eq!(server.jobs(), 1);
    refused(
        &save(&harness, &["opcache", "xml"]).await,
        ErrorCode::Conflict,
        "hosting.site.error.php_busy",
    );
    assert!(says(&page(&harness).await["restart"], "installer is busy"));
    server.run_next().await;
    assert_eq!(installed(&harness).await, ["opcache"]);
    server.run_next().await;
    follows_become(&harness, &["done"]).await;
    assert_eq!(installed(&harness).await, ["opcache", "xml"]);
    assert_eq!(server.jobs(), 2);
    let calls = server.software.calls().expect("the calls");
    assert!(
        calls.contains(&"systemctl try-restart php8.4-fpm.service".to_owned()),
        "{calls:?}"
    );

    data(&save(&harness, &["opcache", "xml", "gd"]).await);
    server.run_next().await;
    follows_become(&harness, &["done", "done"]).await;
    assert_eq!(installed(&harness).await, ["gd", "opcache", "xml"]);
    assert_eq!(server.jobs(), 3);
    harness.finish().await;
}

#[tokio::test]
async fn a_call_without_the_page_leaves_the_modules_it_does_not_name() {
    let server = Server::new();
    let harness = server.boot().await;
    refused(
        &change_one(&harness, "gd", true).await,
        ErrorCode::Conflict,
        "hosting.site.error.php_nothing",
    );
    data(&change_one(&harness, "xml", true).await);
    server.run_next().await;
    follows_become(&harness, &["done"]).await;
    assert_eq!(installed(&harness).await, ["gd", "opcache", "xml"]);
    assert_eq!(server.jobs(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_call_without_the_page_removes_the_module_it_names_as_not_installed() {
    let server = Server::new();
    let harness = server.boot().await;
    data(&change_one(&harness, "gd", false).await);
    server.run_next().await;
    follows_become(&harness, &["done"]).await;
    assert_eq!(installed(&harness).await, ["opcache"]);
    assert_eq!(server.jobs(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_page_opened_before_the_modules_changed_saves_nothing() {
    let server = Server::new();
    let harness = server.boot().await;
    let opened = page(&harness).await;
    server
        .software
        .package("php8.4-xml", "ii ", BUILD)
        .expect("a package");
    let ticked = json!([{ "name": "opcache", "installed": true }]);
    let stale = json!({ "versions": opened["versions"], "modules": ticked });
    refused(
        &harness.call(Who::Admin, SAVE, stale).await,
        ErrorCode::Conflict,
        "hosting.site.error.php_changed",
    );
    assert_eq!(server.jobs(), 0, "a stale page started a job");

    let reopened = page(&harness).await;
    let fresh = json!({ "versions": reopened["versions"], "modules": ticked });
    data(&harness.call(Who::Admin, SAVE, fresh).await);
    assert_eq!(server.jobs(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_task_resumed_after_a_restart_installs_the_second_part_once() {
    let server = Server::new();
    let harness = server.boot().await;
    data(&save(&harness, &["opcache", "xml"]).await);

    let harness = server.restart(harness).await;
    eventually("the second job is started", async || {
        server.jobs() == 2 && policy_of_the_job(server.dir.path()).is_some()
    })
    .await;

    let harness = server.restart(harness).await;
    follows_become(&harness, &["done"]).await;
    assert_eq!(installed(&harness).await, ["opcache", "xml"]);
    assert_eq!(server.jobs(), 2);
    harness.finish().await;
}

#[tokio::test]
async fn a_second_part_started_without_a_recorded_job_is_installed_again() {
    let server = Server::new();
    let harness = server.boot().await;
    data(&save(&harness, &["opcache", "xml"]).await);
    server.run_next().await;
    let recorded = "SELECT coalesce(checkpoint_json->>'job', '') FROM task_job WHERE function = 'hosting.site.php.module.follow'";
    eventually("the second job is recorded", async || {
        rows(&harness, recorded)
            .await
            .iter()
            .any(|job| !job.is_empty())
    })
    .await;
    let forget = "UPDATE task_job SET checkpoint_json = '{\"job\": null}' WHERE function = 'hosting.site.php.module.follow' RETURNING state";
    assert_eq!(rows(&harness, forget).await, ["running"]);

    let harness = server.restart(harness).await;
    server.run_next().await;
    follows_become(&harness, &["done"]).await;
    assert_eq!(installed(&harness).await, ["opcache", "xml"]);
    assert_eq!(server.jobs(), 3);
    harness.finish().await;
}

#[tokio::test]
async fn a_failed_removal_ends_the_task_and_nothing_is_installed() {
    let server = Server::new();
    server
        .software
        .refuses("E: Unable to correct problems, you have held broken packages.")
        .expect("the refusal");
    let harness = server.boot().await;
    data(&save(&harness, &["opcache", "xml"]).await);
    assert_ne!(server.software.run_job().expect("the job runs"), 0);
    follows_become(&harness, &["failed"]).await;
    assert_eq!(server.jobs(), 1);
    assert_eq!(installed(&harness).await, ["gd", "opcache"]);
    let log = log_of_the_task(&harness).await;
    assert!(log.contains(NOT_INSTALLED), "{log}");
    harness.finish().await;
}

#[tokio::test]
async fn a_task_cancelled_before_the_second_part_names_the_modules_it_leaves_out() {
    let server = Server::new();
    let harness = server.boot().await;
    data(&save(&harness, &["opcache", "xml"]).await);
    follows_become(&harness, &["running"]).await;
    ask_the_task(&harness, "task.cancel").await;
    follows_become(&harness, &["cancelled"]).await;
    let log = log_of_the_task(&harness).await;
    assert!(log.contains(NOT_INSTALLED), "{log}");
    assert_eq!(server.jobs(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn the_second_part_waits_while_the_agent_is_busy() {
    let server = Server::new();
    let harness = server.boot().await;
    data(&save(&harness, &["opcache", "xml"]).await);
    let looks = || {
        let calls = server.software.calls().expect("the calls");
        let unit = |call: &&String| {
            call.starts_with("systemctl show") && call.ends_with("keel-software.service")
        };
        calls.iter().filter(unit).count()
    };
    let mut before = 0;
    let harness = server
        .restart_with(harness, |software| {
            software
                .unit("keel-software.service", "active")
                .expect("a busy unit");
            before = looks();
        })
        .await;
    eventually("the agent refuses the second part", async || {
        looks() > before + LOOKS_OF_ONE_ORDER
    })
    .await;
    assert_eq!(server.jobs(), 1);
    server
        .software
        .unit("keel-software.service", "inactive")
        .expect("a free unit");
    server.run_next().await;
    follows_become(&harness, &["done"]).await;
    assert_eq!(installed(&harness).await, ["opcache", "xml"]);
    harness.finish().await;
}
