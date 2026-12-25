use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, SoftwareHost, Who, tokio};

use crate::support::{PHP, Site, composed_software, create, data, eventually, rows, state_becomes};

const LIST: &str = "hosting.site.php.modules";
const INSTALL: &str = "hosting.site.php.module.install";
const REMOVE: &str = "hosting.site.php.module.remove";
const PREVIEW: &str = "hosting.site.php.module.preview";
const FOLLOWS: &str =
    "SELECT count(*)::text FROM task_job WHERE function = 'hosting.site.php.module.follow'";
const PACKAGES: &str = "php-gd, php-xml, php8.4-opcache";
const BUILD: &str = "8.4.29-1~deb13u1";

async fn modules(harness: &Harness) -> Value {
    data(&harness.call(Who::Admin, LIST, json!({})).await).clone()
}

fn cells(page: &Value, name: &str) -> [Value; 4] {
    let row = page["data"]
        .as_array()
        .expect("the rows")
        .iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("no module {name} in {page}"));
    ["state", "canInstall", "canRemove", "reason"].map(|key| row[key].clone())
}

fn noted(page: &Value, text: &str) -> bool {
    page["notes"]
        .as_array()
        .expect("the notes")
        .iter()
        .any(|note| note.as_str().is_some_and(|note| note.contains(text)))
}

async fn change(harness: &Harness, func: &str, names: &[&str]) -> Reply {
    harness
        .call(Who::Admin, func, json!({ "ids": names }))
        .await
}

fn refused(reply: &Reply, code: ErrorCode, key: &str) {
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("{key} was expected"));
    assert_eq!((error.code, error.key.as_str()), (code, key), "{error:?}");
}

async fn finished(harness: &Harness, software: &SoftwareHost, reply: &Reply) {
    let task = data(reply)["task"]["id"]
        .as_str()
        .expect("a task")
        .to_owned();
    assert_eq!(software.run_job().expect("the job runs"), 0);
    let state = format!("SELECT state FROM task_job WHERE id = '{task}'");
    eventually("the task of the job ends", async || {
        rows(harness, &state).await == ["done"]
    })
    .await;
}

#[tokio::test]
async fn an_administrator_installs_and_removes_php_modules_one_job_at_a_time() {
    let site = Site::new();
    let dir = tempfile::tempdir().expect("a temporary directory");
    let software = SoftwareHost::new(dir.path()).expect("the software host");
    for name in ["php8.4-gd", "php-gd"] {
        software.package(name, "ii ", BUILD).expect("a package");
    }
    let harness = composed_software(&site, &software, PACKAGES).boot().await;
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

    let page = modules(&harness).await;
    assert_eq!(page["heading"], json!("Modules of PHP 8.4"));
    assert!(noted(&page, "Sites using PHP 8.4: 1"), "{page}");
    assert!(!noted(&page, "installer is busy"), "{page}");
    assert_eq!(
        cells(&page, "gd"),
        [json!("installed"), json!(false), json!(true), Value::Null]
    );
    assert_eq!(
        cells(&page, "xml"),
        [json!("absent"), json!(true), json!(false), Value::Null]
    );
    assert_eq!(
        cells(&page, "curl"),
        [
            json!("absent"),
            json!(false),
            json!(false),
            json!("root has to add php-curl to packages.allow in /etc/keel/agent.yaml"),
        ]
    );
    assert_eq!(
        cells(&page, "opcache"),
        [
            json!("installed"),
            json!(false),
            json!(false),
            json!("A part of PHP, it cannot be removed"),
        ]
    );
    for func in [LIST, INSTALL, REMOVE, PREVIEW] {
        let params = if func == LIST {
            json!({})
        } else {
            json!({ "ids": ["xml"] })
        };
        let reply = harness.call(Who::A1, func, params).await;
        assert!(reply.error().is_some(), "a user reached {func}");
    }

    refused(
        &change(&harness, INSTALL, &["curl"]).await,
        ErrorCode::Forbidden,
        "host.error.policy",
    );
    refused(
        &change(&harness, INSTALL, &["nginx"]).await,
        ErrorCode::Validation,
        "hosting.site.error.php_module",
    );
    refused(
        &change(&harness, INSTALL, &["gd"]).await,
        ErrorCode::Conflict,
        "hosting.site.error.php_nothing",
    );
    assert!(software.run_job().is_err(), "a refusal started a job");

    let installing = change(&harness, INSTALL, &["xml"]).await;
    data(&installing);
    refused(
        &change(&harness, INSTALL, &["xml"]).await,
        ErrorCode::Conflict,
        "hosting.site.error.php_busy",
    );
    assert_eq!(rows(&harness, FOLLOWS).await, ["1"]);
    assert!(noted(&modules(&harness).await, "installer is busy"));
    finished(&harness, &software, &installing).await;
    assert_eq!(
        cells(&modules(&harness).await, "xml")[0],
        json!("installed")
    );
    let calls = software.calls().expect("the calls");
    assert!(
        calls.contains(&"systemctl restart php8.4-fpm.service".to_owned()),
        "{calls:?}"
    );

    let asked = change(&harness, PREVIEW, &["xml", "gd", "intl"]).await;
    let preview = data(&asked);
    assert_eq!(preview["items"], json!(["gd", "xml"]));
    assert_eq!(
        preview["text"],
        json!("Sites using PHP 8.4: 1. These modules are removed:")
    );

    let removing = change(&harness, REMOVE, &["xml"]).await;
    finished(&harness, &software, &removing).await;
    assert_eq!(cells(&modules(&harness).await, "xml")[0], json!("absent"));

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
        &change(&harness, INSTALL, &["xml"]).await,
        ErrorCode::Forbidden,
        "keel.error.component_off",
    );
    assert!(
        software.run_job().is_err(),
        "a part turned off started a job"
    );
    harness.finish().await;
}
