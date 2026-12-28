use std::fs;

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::backup::{SCHEDULED_JOB, archive, finished, hosted};
use crate::backup_rules::{CONNECTED, arrived, instant, refused, ruled, started, taken};
use crate::mail::mail_again;
use crate::remote::execute;
use crate::restored::{forget_as_the_restore_does, lose};
use crate::stops::source;
use crate::support::{Site, composed, create, data, eventually, rows, run_job, state_becomes};

const REPAIR: &str = "hosting.user.repair";
const AWAITED: &str = "SELECT name || ' ' || state || ' ' || (site_id IS NULL)::text || ' ' || (backup_id IS NOT NULL)::text FROM hosting_backup_rebuild ORDER BY name";
const COPIES: &str = "SELECT source_id || ' ' || state FROM backup_copy ORDER BY created_at, id";
const RUNS: &str = "SELECT count(*)::text FROM task_job WHERE function = 'hosting.backup.run'";
const LOST: &str = "UPDATE hosting_user SET state = 'error', error = 'hosting.user.error.missing', on_host = false";
const BEGUN: &str = "INSERT INTO hosting_backup_rebuild (id, account_id, user_id, site_id, name, state, step, task_id, created_at, updated_at) SELECT id, account_id, user_id, id, domain, 'running', 'fetching', id, now(), now() FROM hosting_site";
const UNBEGUN: &str = "SELECT name || ' ' || state FROM hosting_backup_rebuild WHERE step IS NULL AND task_id IS NULL";

async fn restarted(harness: Harness, site: &Site) -> Harness {
    let database = harness.stop().await;
    mail_again(site, composed(site))
        .section(
            "hosting_backup",
            json!({ "archives_dir": site.path("backups").display().to_string() }),
        )
        .clock(instant("2026-09-26T03:00:00Z"))
        .database(database)
        .boot()
        .await
}

#[tokio::test]
async fn a_site_of_an_absent_user_is_neither_backed_up_nor_counted_until_it_is_restored() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, root) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    let one = taken(&harness, &site_id).await;
    let two = taken(&harness, &site_id).await;
    arrived(&harness, &one).await;
    arrived(&harness, &two).await;
    ruled(&harness, 5, 1).await;
    let three = taken(&harness, &site_id).await;
    arrived(&harness, &three).await;
    forget_as_the_restore_does(&harness).await;
    lose(&site, "shop");

    let harness = restarted(harness, &site).await;
    eventually("the site waits for its restore", async || {
        rows(&harness, AWAITED).await == ["shop.example.org waiting false false"]
    })
    .await;
    let user = rows(&harness, "SELECT id FROM hosting_user").await.concat();
    data(&harness.call(Who::A1, REPAIR, json!({ "id": user })).await);
    state_becomes(&harness, &user, "active").await;
    run_job(&harness, SCHEDULED_JOB).await;
    let run = json!({ "ids": ["sites"] });
    let run = harness
        .call(Who::Admin, "hosting.backup.rules.run", run)
        .await;
    assert_eq!(data(&run)["started"], 0);
    assert_eq!(rows(&harness, RUNS).await, ["0"]);
    let stored = [&one, &two, &three].map(|id| format!("{id} stored"));
    assert_eq!(rows(&harness, COPIES).await, stored);
    let by_hand = json!({ "site": site_id });
    assert_eq!(
        refused(&harness, Who::A1, "hosting.backup.create", by_hand).await,
        (ErrorCode::Conflict, "hosting.backup.error.waits".to_owned())
    );

    let back = json!({ "id": three });
    let back = harness.call(Who::A1, "hosting.backup.restore", back).await;
    finished(&harness, &back).await;
    assert!(root.join("index.php").exists());
    assert_eq!(
        rows(&harness, AWAITED).await,
        ["shop.example.org done false true"]
    );
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        rows(&harness, COPIES).await,
        [
            format!("{one} deleting"),
            format!("{two} deleting"),
            format!("{three} stored")
        ]
    );
    taken(&harness, &site_id).await;
    harness.finish().await;
}

#[tokio::test]
async fn nothing_waits_while_every_user_is_there_and_what_waits_goes_with_its_site_and_user() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let idle = create(&harness, Who::A1, "idle").await;
    state_becomes(&harness, &idle, "active").await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert!(rows(&harness, AWAITED).await.is_empty());

    execute(&harness, &format!("{LOST} WHERE id = '{idle}'")).await;
    data(&harness.call(Who::A1, REPAIR, json!({ "id": idle })).await);
    assert_eq!(
        rows(&harness, AWAITED).await,
        ["hp_idle waiting true false"]
    );
    state_becomes(&harness, &idle, "active").await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(rows(&harness, AWAITED).await, ["hp_idle done true false"]);

    taken(&harness, &site_id).await;
    execute(&harness, BEGUN).await;
    let kept = site.path("sources");
    let (of_the_module, dir) = source(&harness, &kept, "hosting_backup.rebuild");
    let restore = of_the_module.restore_hook().expect("a hook of the restore");
    restore(dir).await.expect("the settled rows go");
    assert_eq!(
        rows(&harness, AWAITED).await,
        ["shop.example.org waiting false false"]
    );
    assert_eq!(rows(&harness, UNBEGUN).await, ["shop.example.org waiting"]);

    execute(&harness, LOST).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        rows(&harness, AWAITED).await,
        [
            "hp_idle waiting true false",
            "shop.example.org waiting false false"
        ]
    );
    let gone = json!({ "ids": [site_id] });
    data(&harness.call(Who::A1, "hosting.site.delete", gone).await);
    assert_eq!(
        rows(&harness, AWAITED).await,
        ["hp_idle waiting true false"]
    );
    let gone = json!({ "ids": [idle] });
    data(&harness.call(Who::A1, "hosting.user.delete", gone).await);
    assert!(rows(&harness, AWAITED).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_site_without_a_copy_does_not_wait_and_one_with_a_copy_only_in_a_storage_does() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let only = taken(&harness, &site_id).await;
    fs::remove_file(archive(&site, &only)).expect("the archive goes");
    execute(&harness, LOST).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert!(rows(&harness, AWAITED).await.is_empty());

    execute(&harness, "UPDATE hosting_backup SET local = false").await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        rows(&harness, AWAITED).await,
        ["shop.example.org waiting false false"]
    );

    execute(&harness, "DELETE FROM hosting_backup").await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert!(rows(&harness, AWAITED).await.is_empty());
    let user = rows(&harness, "SELECT id FROM hosting_user").await.concat();
    data(&harness.call(Who::A1, REPAIR, json!({ "id": user })).await);
    state_becomes(&harness, &user, "active").await;
    taken(&harness, &site_id).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_restore_without_a_mailbox_of_the_copy_is_partial() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let backup = taken(&harness, &site_id).await;
    let mailbox = "UPDATE hosting_backup SET mailboxes = '[\"info@shop.example.org\"]'";
    execute(&harness, mailbox).await;
    execute(&harness, BEGUN).await;
    let back = json!({ "id": backup });
    let back = harness.call(Who::A1, "hosting.backup.restore", back).await;
    finished(&harness, &back).await;
    assert_eq!(
        rows(&harness, AWAITED).await,
        ["shop.example.org partial false true"]
    );
    harness.finish().await;
}
