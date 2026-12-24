use std::fs;

use keel::prelude::*;
use keel_system::tasks::log_path;
use keel_testkit::{Who, tokio};

use crate::db_network::{made, state_of};
use crate::mail::mail;
use crate::remote::{clean, on_postgres};
use crate::support::{Site, composed, create, data, eventually, rows, state_becomes};

#[tokio::test]
async fn a_backup_says_which_databases_of_other_servers_it_left_out_and_why() {
    let site = Site::new();
    let harness = mail(&site, composed(&site))
        .section(
            "hosting_backup",
            json!({ "archives_dir": site.path("backups").display().to_string() }),
        )
        .boot()
        .await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let web = made(
        &harness,
        Who::A1,
        "hosting.site.create",
        json!({ "user": user, "domain": "shop.example.org", "root": "public" }),
    )
    .await;
    state_of(&harness, "hosting_site", &web, "active").await;
    let remote = on_postgres(&harness).await;
    let far = remote.name("far");
    let base = made(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": far, "server": remote.server }),
    )
    .await;
    state_of(&harness, "hosting_database", &base, "active").await;

    let reply = harness
        .call(Who::A1, "hosting.backup.create", json!({ "site": web }))
        .await;
    let task = data(&reply)["task"]["id"]
        .as_str()
        .expect("a task")
        .to_owned();
    let ended = format!("SELECT state FROM task_job WHERE id = '{task}'");
    eventually("the backup ends", async || {
        rows(&harness, &ended).await == ["done"]
    })
    .await;
    let id: Id = task.parse().expect("a task id");
    let log = fs::read_to_string(log_path(harness.data_dir(), id)).expect("the task log");
    assert!(
        log.contains(&format!(
            "skipped 1 database(s) on other database servers, since a backup copies only the databases of the local server: {far}"
        )),
        "{log}"
    );
    let archived = format!("SELECT databases::text FROM hosting_backup WHERE site_id = '{web}'");
    assert_eq!(rows(&harness, &archived).await, ["[]"]);
    clean(&harness, &remote).await;
    harness.finish().await;
}
