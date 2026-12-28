use std::fs;

use keel::prelude::*;
use keel::sdk::system::SecretCipher;
use keel::types::{ErrorCode, Via};
use keel_testkit::{Harness, Who, tokio};

use crate::backup::{DATABASE, SCHEDULED_JOB, archive, created, finished, hosted, state_is};
use crate::backup_rules::{CONNECTED, arrived, instant, neighbour, refused, ruled, started, taken};
use crate::mail::mail_again;
use crate::remote::execute;
use crate::restored::{forget_as_the_restore_does, lose};
use crate::stops::source;
use crate::support::{
    FIRST_UID, PHP, Site, composed, create, data, eventually, rows, run_job, state_becomes,
};

const REPAIR: &str = "hosting.user.repair";
const AWAITED: &str = "SELECT name || ' ' || state || ' ' || (site_id IS NULL)::text || ' ' || (backup_id IS NOT NULL)::text FROM hosting_backup_rebuild ORDER BY name";
const COPIES: &str = "SELECT source_id || ' ' || state FROM backup_copy ORDER BY created_at, id";
const RUNS: &str = "SELECT count(*)::text FROM task_job WHERE function = 'hosting.backup.run'";
const LOST: &str = "UPDATE hosting_user SET state = 'error', error = 'hosting.user.error.missing', on_host = false";
const BEGUN: &str = "INSERT INTO hosting_backup_rebuild (id, account_id, user_id, site_id, name, state, step, task_id, created_at, updated_at) SELECT id, account_id, user_id, id, domain, 'running', 'fetching', id, now(), now() FROM hosting_site";
const UNBEGUN: &str = "SELECT name || ' ' || state FROM hosting_backup_rebuild WHERE step IS NULL AND task_id IS NULL";

async fn inside(harness: &Harness, who: Who, function: &str, params: Value) -> Value {
    let mut module = harness.principal(who).clone();
    module.via = Via::Internal;
    let reply = harness.call_as_principal(&module, function, params).await;
    data(&reply).clone()
}

async fn planned(harness: &Harness) -> Vec<String> {
    let plan = inside(
        harness,
        Who::Admin,
        "hosting.backup.rebuild.plan",
        json!({}),
    )
    .await;
    let told = |row: &Value| {
        let reasons: Vec<String> = row["reasons"]
            .as_array()
            .expect("the reasons")
            .iter()
            .map(|reason| {
                let key = reason["key"].as_str().expect("a key");
                let key = key.rsplit('.').next().unwrap_or_default();
                format!(" {key}{}", reason["params"])
            })
            .collect();
        let name = row["name"].as_str().expect("a name");
        let outlook = row["outlook"].as_str().expect("an outlook");
        let databases = &row["copy"]["share"]["databases"];
        format!("{name} {outlook} {databases}{}", reasons.concat())
    };
    let rows = plan["rows"].as_array().expect("the rows");
    rows.iter().map(told).collect()
}

async fn unsealed(harness: &Harness) {
    let secret = harness
        .registry()
        .services()
        .get::<dyn SecretCipher>()
        .expect("the kernel seals with the data key")
        .seal(b"hunter2-hunter2")
        .expect("a sealed secret");
    let sql = format!("UPDATE backup_storage SET secret_sealed = '{secret}'");
    execute(harness, &sql).await;
}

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

#[tokio::test]
async fn a_database_comes_back_once_and_only_from_the_newest_copy_that_has_it() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, _) = hosted(&harness, &site).await;
    let old = neighbour(&harness, "old.example.org").await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    let earlier = taken(&harness, &old).await;
    taken(&harness, &shop).await;
    execute(&harness, LOST).await;
    lose(&site, "shop");
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        planned(&harness).await,
        [
            "old.example.org ready []",
            "shop.example.org ready [\"hp_shop_wp\"]"
        ]
    );

    let changes = [
        "UPDATE hosting_site SET php = '8.2' WHERE domain = 'old.example.org'".to_owned(),
        format!("UPDATE hosting_site SET php = '{PHP}' WHERE domain = 'shop.example.org'"),
        "UPDATE hosting_backup SET postgres = '[\"hp_shop_pg\"]'".to_owned(),
    ];
    for change in changes {
        execute(&harness, &change).await;
    }
    let short = "shop.example.org short [\"hp_shop_wp\"] postgres{\"names\":\"hp_shop_pg\"}";
    assert_eq!(
        planned(&harness).await,
        ["old.example.org short [] php{\"version\":\"8.2\"}", short]
    );

    let user = rows(&harness, "SELECT id FROM hosting_user").await.concat();
    data(&harness.call(Who::A1, REPAIR, json!({ "id": user })).await);
    state_becomes(&harness, &user, "active").await;
    let share = json!({ "databases": [], "postgres": [] });
    let share = json!({ "id": earlier, "share": share });
    let back = inside(&harness, Who::A1, "hosting.backup.apply", share.clone()).await;
    assert_eq!(back["databases"], json!([]));
    let states = "SELECT name || ' ' || state FROM hosting_backup_rebuild ORDER BY name";
    assert_eq!(
        rows(&harness, states).await,
        ["old.example.org partial", "shop.example.org waiting"]
    );
    assert_eq!(planned(&harness).await, [short]);
    let returned = format!(
        "UPDATE hosting_backup_rebuild SET databases = '[\"{DATABASE}\"]', postgres = '[\"hp_shop_pg\"]' WHERE state = 'partial'"
    );
    execute(&harness, &returned).await;
    assert_eq!(planned(&harness).await, ["shop.example.org ready []"]);
    inside(&harness, Who::A1, "hosting.backup.apply", share).await;
    assert_eq!(planned(&harness).await, ["shop.example.org ready []"]);

    let gone = json!({ "ids": [old] });
    data(&harness.call(Who::A1, "hosting.site.delete", gone).await);
    assert_eq!(planned(&harness).await, ["shop.example.org ready []"]);
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(planned(&harness).await, ["shop.example.org ready []"]);
    let settled = "UPDATE hosting_backup_rebuild SET state = 'done' WHERE state = 'waiting'";
    execute(&harness, settled).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(rows(&harness, states).await, ["shop.example.org done"]);
    harness.finish().await;
}

#[tokio::test]
async fn the_databases_of_a_newer_copy_that_does_not_open_wait_for_its_site() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, _) = hosted(&harness, &site).await;
    let old = neighbour(&harness, "old.example.org").await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    let earlier = taken(&harness, &old).await;
    arrived(&harness, &earlier).await;
    let newest = taken(&harness, &shop).await;
    arrived(&harness, &newest).await;
    execute(&harness, LOST).await;
    lose(&site, "shop");
    run_job(&harness, SCHEDULED_JOB).await;
    fs::remove_file(archive(&site, &newest)).expect("the archive goes");
    let short = "old.example.org short [] held{\"names\":\"hp_shop_wp\"}";
    assert_eq!(
        planned(&harness).await,
        [short, "shop.example.org barred null sealed{}"]
    );
    unsealed(&harness).await;
    assert_eq!(
        planned(&harness).await,
        [
            short,
            "shop.example.org barred null storage{\"name\":\"Cellar\"}"
        ]
    );
    execute(&harness, "UPDATE backup_storage SET state = 'works'").await;
    assert_eq!(
        planned(&harness).await,
        [
            "old.example.org ready []",
            "shop.example.org ready [\"hp_shop_wp\"]"
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_site_that_cannot_come_back_says_why() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    let backup = taken(&harness, &site_id).await;
    arrived(&harness, &backup).await;
    execute(&harness, LOST).await;
    lose(&site, "shop");
    run_job(&harness, SCHEDULED_JOB).await;
    fs::remove_file(archive(&site, &backup)).expect("the archive goes");
    assert_eq!(
        planned(&harness).await,
        ["shop.example.org barred null sealed{}"]
    );
    unsealed(&harness).await;
    let account = harness.fixtures().accounts.a1;
    let steps = [
        (
            "SELECT 1".to_owned(),
            "barred null storage{\"name\":\"Cellar\"}",
        ),
        (
            "UPDATE backup_storage SET state = 'works'".to_owned(),
            "ready []",
        ),
        (
            "UPDATE backup_copy SET key_id = 'gone'".to_owned(),
            "barred null sealed{}",
        ),
        ("DELETE FROM backup_copy".to_owned(), "barred null none{}"),
        (
            "DELETE FROM hosting_backup_rebuild".to_owned(),
            "barred null none{}",
        ),
        (
            format!("UPDATE keel_account SET state = 'suspended' WHERE id = '{account}'"),
            "barred null suspended{}",
        ),
    ];
    for (change, told) in steps {
        execute(&harness, &change).await;
        assert_eq!(
            planned(&harness).await,
            [format!("shop.example.org {told}")]
        );
    }
    site.add_account("hp_shop", FIRST_UID + 7, &site.path("elsewhere"));
    assert_eq!(
        planned(&harness).await,
        ["shop.example.org barred null taken{\"name\":\"hp_shop\"}"]
    );
    harness.finish().await;
}
