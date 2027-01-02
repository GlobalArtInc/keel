use std::fs;
use std::os::unix::fs::symlink;

use keel::prelude::*;
use keel::sdk::chrono::Duration;
use keel::sdk::system::SecretCipher;
use keel::types::{ErrorCode, Via};
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::backup::{DATABASE, SCHEDULED_JOB, archive, created, finished, hosted, state_is};
use crate::backup_rules::{
    CONNECTED, DELETE, arrived, instant, neighbour, refused, ruled, started, taken,
};
use crate::mail::mail_again;
use crate::remote::execute;
use crate::restored::{forget_as_the_restore_does, lose};
use crate::stops::source;
use crate::support::{
    FIRST_UID, PHP, Site, composed, create, data, eventually, rows, run_job, state_becomes,
};

const REPAIR: &str = "hosting.user.repair";
const AWAITED: &str = "SELECT name || ' ' || state || ' ' || (site_id IS NULL)::text || ' ' || (backup_id IS NOT NULL)::text FROM hosting_backup_rebuild WHERE NOT lost ORDER BY name";
const COPIES: &str = "SELECT source_id || ' ' || state FROM backup_copy ORDER BY created_at, id";
const RUNS: &str = "SELECT count(*)::text FROM task_job WHERE function = 'hosting.backup.run'";
pub(crate) const LOST: &str = "UPDATE hosting_user SET state = 'error', error = 'hosting.user.error.missing', on_host = false";
const BEGUN: &str = "INSERT INTO hosting_backup_rebuild (id, account_id, user_id, site_id, name, state, step, task_id, created_at, updated_at) SELECT id, account_id, user_id, id, domain, 'running', 'fetching', id, now(), now() FROM hosting_site";
pub(crate) const REBUILD: &str = "hosting.backup.rebuild";
pub(crate) const STATES: &str = "SELECT name || ' ' || state || CASE WHEN lost THEN ' lost' ELSE '' END || coalesce(' ' || error, '') FROM hosting_backup_rebuild ORDER BY name";
const ACCEPT: &str = "hosting.backup.rebuild.accept";
const RETURNED: &str = "SELECT name FROM hosting_backup_rebuild WHERE returned_at IS NOT NULL";
const DATABASES: &str =
    "SELECT name || ' ' || databases::text FROM hosting_backup_rebuild ORDER BY name";
const UNBEGUN: &str = "SELECT name || ' ' || state FROM hosting_backup_rebuild WHERE step IS NULL AND task_id IS NULL";
const LIST: &str = "hosting.backup.rebuild.list";
const WINDOW: &str = "hosting.backup.rebuild.preview";
const OVERVIEW: &str = "hosting.backup.overview";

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

async fn pressed(harness: &Harness) -> Reply {
    harness.call(Who::Admin, REBUILD, json!({})).await
}

async fn pressed_for_partial(harness: &Harness) -> Reply {
    let asked = json!({ "partial": true });
    harness.call(Who::Admin, REBUILD, asked).await
}

async fn missing(harness: &Harness, picked: &Value) -> Value {
    let preview = "hosting.backup.rebuild.accept.preview";
    let told = harness.call(Who::Admin, preview, picked.clone()).await;
    data(&told)["items"].clone()
}

async fn holding(harness: &Harness, site: &Site) {
    eventually("the task loads a database", async || site.held("mariadb")).await;
    let step = "SELECT state || ' ' || step FROM hosting_backup_rebuild WHERE step IS NOT NULL";
    assert_eq!(rows(harness, step).await, ["running importing"]);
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
    let in_part = "UPDATE hosting_backup_rebuild SET state = 'partial', databases = '[\"hp_shop_wp\"]', live = true, missing = '{}', returned_at = (SELECT max(created_at) FROM hosting_backup)";
    execute(&harness, in_part).await;
    let (of_the_module, dir) = source(&harness, &kept, "hosting_backup.rebuild");
    let restore = of_the_module.restore_hook().expect("a hook of the restore");
    restore(dir).await.expect("the partial row stays");
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(rows(&harness, UNBEGUN).await, ["shop.example.org partial"]);
    assert_eq!(rows(&harness, RETURNED).await, ["shop.example.org"]);
    assert_eq!(
        rows(&harness, DATABASES).await,
        ["shop.example.org [\"hp_shop_wp\"]"]
    );

    execute(&harness, LOST).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        rows(&harness, AWAITED).await,
        [
            "hp_idle waiting true false",
            "shop.example.org waiting false false"
        ]
    );
    assert_eq!(
        rows(&harness, DATABASES).await,
        ["hp_idle []", "shop.example.org []"]
    );
    assert_eq!(rows(&harness, RETURNED).await, ["shop.example.org"]);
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
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        planned(&harness).await,
        ["shop.example.org barred null none{}"]
    );
    let nothing = "hosting.backup.rebuild.error.none".to_owned();
    assert_eq!(
        refused(&harness, Who::Admin, REBUILD, json!({})).await,
        (ErrorCode::Conflict, nothing)
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_copies_from_before_a_partial_return_stay_uncounted_until_an_administrator_accepts_it()
{
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    let one = taken(&harness, &site_id).await;
    let two = taken(&harness, &site_id).await;
    arrived(&harness, &one).await;
    arrived(&harness, &two).await;
    execute(&harness, BEGUN).await;
    execute(
        &harness,
        "UPDATE hosting_backup_rebuild SET state = 'waiting'",
    )
    .await;
    let mailbox = "UPDATE hosting_backup SET mailboxes = '[\"info@shop.example.org\"]'";
    execute(&harness, mailbox).await;
    let back = json!({ "id": two });
    let back = harness.call(Who::A1, "hosting.backup.restore", back).await;
    finished(&harness, &back).await;
    assert_eq!(
        rows(&harness, AWAITED).await,
        ["shop.example.org partial false true"]
    );

    harness.clock().advance(Duration::minutes(1));
    ruled(&harness, 1, 1).await;
    let run = json!({ "ids": ["sites"] });
    let run = harness
        .call(Who::Admin, "hosting.backup.rules.run", run)
        .await;
    assert_eq!(data(&run)["started"], 1);
    let queued = "SELECT source_id FROM backup_copy ORDER BY created_at, id";
    eventually("the backup of the rule is on its way", async || {
        rows(&harness, queued).await.len() == 3
    })
    .await;
    let three = rows(&harness, queued).await.remove(2);
    arrived(&harness, &three).await;
    harness.clock().advance(Duration::minutes(1));
    let four = taken(&harness, &site_id).await;
    arrived(&harness, &four).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        rows(&harness, COPIES).await,
        [
            format!("{one} stored"),
            format!("{two} stored"),
            format!("{three} deleting"),
            format!("{four} stored")
        ]
    );
    let here = "SELECT id || ' ' || local::text FROM hosting_backup ORDER BY created_at, id";
    let here = rows(&harness, here).await;
    assert_eq!(here, [&one, &two, &four].map(|id| format!("{id} true")));

    let kept = "UPDATE hosting_backup_rebuild SET databases = '[\"hp_shop_wp\"]'";
    execute(&harness, kept).await;
    let row = json!({ "site": site_id });
    assert_eq!(
        missing(&harness, &row).await,
        json!(["Mailbox info@shop.example.org"])
    );
    let (code, _) = refused(&harness, Who::A1, ACCEPT, row.clone()).await;
    assert_eq!(code, ErrorCode::Forbidden);
    data(&harness.call(Who::Admin, ACCEPT, row.clone()).await);
    assert_eq!(rows(&harness, STATES).await, ["shop.example.org done"]);
    assert_eq!(
        rows(&harness, DATABASES).await,
        ["shop.example.org [\"hp_shop_wp\"]"]
    );
    let settled = "hosting.backup.rebuild.error.not_partial".to_owned();
    assert_eq!(
        refused(&harness, Who::Admin, ACCEPT, row).await,
        (ErrorCode::Conflict, settled)
    );
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        rows(&harness, COPIES).await,
        [
            format!("{one} deleting"),
            format!("{two} deleting"),
            format!("{three} deleting"),
            format!("{four} stored")
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_site_at_a_name_of_the_panel_does_not_come_back_and_the_others_do() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, _) = hosted(&harness, &site).await;
    let old = neighbour(&harness, "old.example.org").await;
    for id in [&old, &shop] {
        taken(&harness, id).await;
    }
    execute(&harness, LOST).await;
    lose(&site, "shop");
    run_job(&harness, SCHEDULED_JOB).await;
    let both = ["old.example.org ready []", "shop.example.org ready []"];
    assert_eq!(planned(&harness).await, both);

    let named = "INSERT INTO settings_value (scope_id, key, value, updated_at, updated_by) SELECT id, 'auth.shell_url', '\"https://old.example.org\"', now(), 'test' FROM keel_account WHERE kind = 'system'";
    execute(&harness, named).await;
    assert_eq!(
        planned(&harness).await,
        [
            "old.example.org barred null own_name{\"domain\":\"old.example.org\"}",
            "shop.example.org ready []"
        ]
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

    let newer_in_part = "UPDATE hosting_backup_rebuild SET state = 'partial', live = true, missing = '{}' WHERE name = 'shop.example.org'";
    execute(&harness, newer_in_part).await;
    assert_eq!(
        planned(&harness).await,
        [
            "old.example.org short [] held{\"names\":\"hp_shop_wp\"}",
            "shop.example.org ready null"
        ]
    );
    let waits = "UPDATE hosting_backup_rebuild SET state = 'waiting', live = false, missing = NULL";
    execute(&harness, waits).await;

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
    let in_part = "old.example.org ready null";
    assert_eq!(planned(&harness).await, [in_part, short]);
    let returned = format!(
        "UPDATE hosting_backup_rebuild SET databases = '[\"{DATABASE}\"]', postgres = '[\"hp_shop_pg\"]' WHERE state = 'partial'"
    );
    execute(&harness, &returned).await;
    let settled = [in_part, "shop.example.org ready []"];
    assert_eq!(planned(&harness).await, settled);
    inside(&harness, Who::A1, "hosting.backup.apply", share).await;
    assert_eq!(planned(&harness).await, settled);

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
    execute(&harness, "UPDATE backup_storage SET state = 'down'").await;
    let task = pressed(&harness).await;
    assert_eq!(
        finished(&harness, &task).await,
        json!({ "done": 0, "partial": 1, "failed": 0 })
    );
    assert_eq!(
        rows(&harness, STATES).await,
        ["old.example.org partial", "shop.example.org waiting"]
    );

    fs::remove_file(archive(&site, &earlier)).expect("the older archive goes");
    let task = pressed_for_partial(&harness).await;
    finished(&harness, &task).await;
    assert_eq!(
        rows(&harness, STATES).await,
        ["old.example.org partial", "shop.example.org waiting"]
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

#[tokio::test]
async fn one_press_makes_the_user_and_the_database_again_and_brings_the_site_back() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, root) = hosted(&harness, &site).await;
    neighbour(&harness, "blank.example.org").await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    let copy = taken(&harness, &shop).await;
    execute(&harness, LOST).await;
    lose(&site, "shop");
    assert!(!root.exists());
    let unmade = "UPDATE hosting_database SET state = 'error', error = 'hosting.database.error.no_dump', on_host = false";
    execute(&harness, unmade).await;

    let (code, _) = refused(&harness, Who::A1, REBUILD, json!({})).await;
    assert_eq!(code, ErrorCode::Forbidden);
    site.hold("mariadb");
    let first = pressed(&harness).await;
    data(&first);
    let underway = "hosting.backup.rebuild.error.running".to_owned();
    assert_eq!(
        refused(&harness, Who::Admin, REBUILD, json!({})).await,
        (ErrorCode::Conflict, underway)
    );
    site.release("mariadb");
    assert_eq!(
        finished(&harness, &first).await,
        json!({ "done": 1, "partial": 0, "failed": 0 })
    );
    assert!(root.join("index.php").exists());
    let settled = ["blank.example.org waiting lost", "shop.example.org done"];
    assert_eq!(rows(&harness, STATES).await, settled);
    let theirs = [
        "blank.example.org []".to_owned(),
        format!("shop.example.org [\"{DATABASE}\"]"),
    ];
    assert_eq!(rows(&harness, DATABASES).await, theirs);

    let forgotten = "UPDATE hosting_backup_rebuild SET databases = '[]'";
    execute(&harness, forgotten).await;
    let back = json!({ "id": copy });
    let back = harness.call(Who::A1, "hosting.backup.restore", back).await;
    finished(&harness, &back).await;
    assert_eq!(rows(&harness, STATES).await, settled);
    assert_eq!(rows(&harness, DATABASES).await, theirs);
    harness.finish().await;
}

#[tokio::test]
async fn a_site_that_fails_stops_no_other_and_the_next_press_takes_it_alone() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, root) = hosted(&harness, &site).await;
    let old = neighbour(&harness, "old.example.org").await;
    taken(&harness, &old).await;
    let newest = archive(&site, &taken(&harness, &shop).await);
    execute(&harness, LOST).await;
    lose(&site, "shop");
    let whole = fs::read(&newest).expect("the archive");
    fs::write(&newest, "broken").expect("a broken archive");

    let first = pressed(&harness).await;
    assert_eq!(
        finished(&harness, &first).await,
        json!({ "done": 1, "partial": 0, "failed": 1 })
    );
    let states = "SELECT name || ' ' || state || ' ' || (error IS NOT NULL)::text FROM hosting_backup_rebuild ORDER BY name";
    assert_eq!(
        rows(&harness, states).await,
        ["old.example.org done false", "shop.example.org failed true"]
    );

    fs::write(&newest, whole).expect("the archive is whole again");
    assert!(!root.join("index.php").exists());
    let second = pressed(&harness).await;
    assert_eq!(
        finished(&harness, &second).await,
        json!({ "done": 1, "partial": 0, "failed": 0 })
    );
    assert!(root.join("index.php").exists());
    assert_eq!(
        rows(&harness, STATES).await,
        ["old.example.org done", "shop.example.org done"]
    );
    harness.finish().await;
}

async fn shown(harness: &Harness, who: Who, function: &str) -> (Vec<String>, Value) {
    let page = harness.call(who, function, json!({})).await;
    let page = data(&page);
    let told = |row: &Value| {
        let domain = row["domain"].as_str().expect("a domain");
        let state = row["state"].as_str().expect("a state");
        format!("{domain} {state}")
    };
    let rows = page["data"].as_array().expect("the rows");
    (
        rows.iter().map(told).collect(),
        page["notice"]["open"].clone(),
    )
}

#[tokio::test]
async fn the_screens_of_a_restore_are_for_administrators_and_follow_what_is_back() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, _) = hosted(&harness, &site).await;
    neighbour(&harness, "blank.example.org").await;
    taken(&harness, &shop).await;
    execute(&harness, LOST).await;
    lose(&site, "shop");
    run_job(&harness, SCHEDULED_JOB).await;

    for function in [LIST, WINDOW] {
        let (code, _) = refused(&harness, Who::A1, function, json!({})).await;
        assert_eq!(code, ErrorCode::Forbidden);
    }
    let away = ["blank.example.org lost", "shop.example.org absent"];
    let (rows_of_all, open) = shown(&harness, Who::Admin, OVERVIEW).await;
    assert_eq!(rows_of_all, away);
    assert_eq!(open["screen"], LIST);
    let (rows_of_one, open) = shown(&harness, Who::A1, OVERVIEW).await;
    assert_eq!(rows_of_one, away);
    assert!(open.is_null());

    let (planned, open) = shown(&harness, Who::Admin, LIST).await;
    assert_eq!(
        planned,
        ["blank.example.org barred", "shop.example.org ready"]
    );
    assert_eq!(open["action"], "rebuild");
    let window = harness.call(Who::Admin, WINDOW, json!({})).await;
    let window = data(&window);
    assert_eq!(window["items"].as_array().map(Vec::len), Some(3));
    assert_eq!(window["items"][0], "Backups of Sep 26, 2026");
    assert!(window["option"].is_null());

    let first = pressed(&harness).await;
    finished(&harness, &first).await;
    let (back, open) = shown(&harness, Who::Admin, LIST).await;
    assert_eq!(back, ["shop.example.org done", "blank.example.org barred"]);
    assert_eq!(open["screen"], "hosting.site.list");
    let page = harness.call(Who::Admin, LIST, json!({})).await;
    let page = data(&page);
    assert_eq!(page["data"][0]["reason"], Value::Null);
    let text = page["notice"]["text"].as_str().expect("a text");
    assert!(!text.contains("volumes"), "{text}");
    let none = "hosting.backup.rebuild.error.none".to_owned();
    assert_eq!(
        refused(&harness, Who::Admin, WINDOW, json!({})).await,
        (ErrorCode::Conflict, none)
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_site_served_by_a_container_comes_back_with_the_word_that_its_volumes_did_not() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, _) = hosted(&harness, &site).await;
    let old = neighbour(&harness, "old.example.org").await;
    let blank = neighbour(&harness, "blank.example.org").await;
    taken(&harness, &shop).await;
    taken(&harness, &old).await;
    let forwarded = format!(
        "UPDATE hosting_site SET php = NULL, target = 'http://127.0.0.1:3000', origin = 'containers:' || domain WHERE id IN ('{shop}', '{blank}')"
    );
    execute(&harness, &forwarded).await;
    execute(&harness, LOST).await;
    lose(&site, "shop");
    run_job(&harness, SCHEDULED_JOB).await;

    let page = harness.call(Who::Admin, OVERVIEW, json!({})).await;
    let away = &data(&page)["data"];
    assert_eq!(
        json!([
            away[0]["state"],
            away[1]["state"],
            away[2]["state"],
            away[2]["reason"]
        ]),
        json!(["lost", "absent", "absent", null])
    );
    let none = away[0]["reason"].as_str().expect("a reason");
    assert!(!none.contains("volumes"), "{none}");

    let first = pressed(&harness).await;
    assert_eq!(
        finished(&harness, &first).await,
        json!({ "done": 2, "partial": 0, "failed": 0 })
    );
    let (back, _) = shown(&harness, Who::Admin, LIST).await;
    assert_eq!(
        back,
        [
            "old.example.org done",
            "shop.example.org done",
            "blank.example.org barred"
        ]
    );
    let page = harness.call(Who::Admin, LIST, json!({})).await;
    let page = data(&page);
    let rows = &page["data"];
    assert_eq!(rows[0]["reason"], Value::Null);

    let volumes = "The data in the volumes of the container that serves the site is not backed up";
    let ended = "Now point the domains to this server. The panel issues a certificate by itself once its domain points here.";
    assert_eq!(
        json!([rows[1]["reason"], page["notice"]["text"]]),
        json!([volumes, format!("{ended} {volumes}")])
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_plan_is_shown_without_the_free_room_when_the_disk_does_not_tell_it() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, _) = hosted(&harness, &site).await;
    taken(&harness, &shop).await;
    execute(&harness, LOST).await;
    lose(&site, "shop");
    run_job(&harness, SCHEDULED_JOB).await;
    let transfer = site.path("transfer");
    fs::remove_dir_all(&transfer).expect("the directory goes");
    symlink(&transfer, &transfer).expect("a link to itself");

    let page = harness.call(Who::Admin, LIST, json!({})).await;
    let page = data(&page);
    assert_eq!(page["data"][0]["state"], "ready");
    let notice = &page["notice"];
    assert_eq!(notice["open"]["action"], "rebuild");
    let text = notice["text"].as_str().expect("a text");
    assert!(
        text.starts_with("The panel takes the newest backup of each site: ")
            && !text.contains("free on the disk"),
        "{text}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_press_on_a_partial_site_takes_it_alone_and_leaves_the_databases_of_the_others_held() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, root) = hosted(&harness, &site).await;
    let old = neighbour(&harness, "old.example.org").await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    taken(&harness, &old).await;
    taken(&harness, &shop).await;
    execute(&harness, BEGUN).await;
    let in_part = format!(
        "UPDATE hosting_backup_rebuild SET state = 'partial', live = true, missing = '{{\"databases\": [\"{DATABASE}\"]}}', returned_at = (SELECT max(created_at) FROM hosting_backup)"
    );
    execute(&harness, &in_part).await;
    let index = root.join("index.php");
    fs::write(&index, "newer").expect("the live site changes");
    let (of_old, of_shop) = (json!({ "site": old }), json!({ "site": shop }));

    let window = harness.call(Who::Admin, WINDOW, of_old.clone()).await;
    let window = data(&window);
    assert_eq!(window["title"], "Restore old.example.org again?");
    assert_eq!(window["items"].as_array().map(Vec::len), Some(1));
    assert!(window["option"].is_null());
    let first = harness.call(Who::Admin, REBUILD, of_old).await;
    assert_eq!(
        finished(&harness, &first).await,
        json!({ "done": 0, "partial": 1, "failed": 0 })
    );
    assert_eq!(
        rows(&harness, DATABASES).await,
        ["old.example.org []", "shop.example.org []"]
    );
    assert_eq!(fs::read(&index).expect("the live index"), b"newer");

    let second = harness.call(Who::Admin, REBUILD, of_shop.clone()).await;
    assert_eq!(
        finished(&harness, &second).await,
        json!({ "done": 1, "partial": 0, "failed": 0 })
    );
    assert_eq!(
        rows(&harness, STATES).await,
        ["old.example.org partial", "shop.example.org done"]
    );
    assert_ne!(fs::read(&index).expect("the index of the copy"), b"newer");
    let list = harness.call(Who::Admin, LIST, json!({})).await;
    assert_eq!(
        data(&list)["notice"]["title"],
        "Back in full: 1 of 2, in part: 1"
    );
    let unknown = json!({ "site": Id::generate() });
    for function in [WINDOW, REBUILD] {
        for (row, code, key) in [
            (&of_shop, ErrorCode::Conflict, "none"),
            (&unknown, ErrorCode::NotFound, "gone"),
        ] {
            assert_eq!(
                refused(&harness, Who::Admin, function, row.clone()).await,
                (code, format!("hosting.backup.rebuild.error.{key}"))
            );
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_list_of_backups_leads_to_the_partial_sites_until_they_are_accepted() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, _) = hosted(&harness, &site).await;
    execute(&harness, BEGUN).await;
    let in_part =
        "UPDATE hosting_backup_rebuild SET state = 'partial', live = true, returned_at = now()";
    execute(&harness, in_part).await;

    let page = harness.call(Who::Admin, OVERVIEW, json!({})).await;
    let notice = &data(&page)["notice"];
    assert_eq!(notice["title"], "Back in part: sites 1");
    assert_eq!(notice["open"]["screen"], LIST);
    let (_, open) = shown(&harness, Who::A1, OVERVIEW).await;
    assert!(open.is_null());

    let accepted = harness
        .call(Who::Admin, ACCEPT, json!({ "site": shop }))
        .await;
    data(&accepted);
    let (_, open) = shown(&harness, Who::Admin, OVERVIEW).await;
    assert_ne!(open["screen"], LIST);
    harness.finish().await;
}

#[tokio::test]
async fn a_site_is_partial_when_the_newer_one_with_its_database_does_not_come_back() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, _) = hosted(&harness, &site).await;
    let old = neighbour(&harness, "old.example.org").await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    taken(&harness, &old).await;
    let newest = archive(&site, &taken(&harness, &shop).await);
    execute(&harness, LOST).await;
    lose(&site, "shop");
    let whole = fs::read(&newest).expect("the archive");
    fs::write(&newest, "broken").expect("a broken archive");

    let first = pressed(&harness).await;
    assert_eq!(
        finished(&harness, &first).await,
        json!({ "done": 0, "partial": 1, "failed": 1 })
    );
    let states = "SELECT name || ' ' || state || ' ' || databases::text FROM hosting_backup_rebuild ORDER BY name";
    assert_eq!(
        rows(&harness, states).await,
        ["old.example.org partial []", "shop.example.org failed []"]
    );
    let task = json!({ "id": data(&first)["task"]["id"] });
    let task = harness.call(Who::Admin, "task.get", task).await;
    let log = data(&task)["logTail"].to_string();
    assert!(log.contains("it has not come back from there yet"), "{log}");
    harness.clock().advance(Duration::minutes(1));
    taken(&harness, &old).await;
    let row = json!({ "site": old });
    let lacking = json!([format!("Database {DATABASE}")]);
    assert_eq!(missing(&harness, &row).await, lacking);

    fs::write(&newest, whole).expect("the archive is whole again");
    let second = pressed(&harness).await;
    assert_eq!(
        finished(&harness, &second).await,
        json!({ "done": 1, "partial": 0, "failed": 0 })
    );
    let newer = format!("shop.example.org done [\"{DATABASE}\"]");
    assert_eq!(
        rows(&harness, states).await,
        ["old.example.org partial []", newer.as_str()]
    );
    let third = pressed_for_partial(&harness).await;
    assert_eq!(
        finished(&harness, &third).await,
        json!({ "done": 1, "partial": 0, "failed": 0 })
    );
    assert_eq!(
        rows(&harness, states).await,
        ["old.example.org done []", newer.as_str()]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_press_takes_a_partial_site_only_when_asked_and_from_a_copy_made_before_its_return() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, root) = hosted(&harness, &site).await;
    let copy = archive(&site, &taken(&harness, &site_id).await);
    execute(&harness, BEGUN).await;
    let in_part = "UPDATE hosting_backup_rebuild SET state = 'partial', live = true, missing = '{}', returned_at = (SELECT max(created_at) FROM hosting_backup)";
    execute(&harness, in_part).await;
    for (state, was) in [("queued", "partial"), ("running", "queued")] {
        let taken =
            format!("UPDATE hosting_backup_rebuild SET state = '{state}' WHERE state = '{was}'");
        execute(&harness, &taken).await;
        let by_hand = json!({ "site": site_id });
        assert_eq!(
            refused(&harness, Who::A1, "hosting.backup.create", by_hand).await,
            (ErrorCode::Conflict, "hosting.backup.error.waits".to_owned())
        );
    }
    execute(
        &harness,
        "UPDATE hosting_backup_rebuild SET state = 'partial'",
    )
    .await;
    let index = root.join("index.php");
    fs::write(&index, "newer").expect("the live site changes");
    let none = "hosting.backup.rebuild.error.none".to_owned();
    let left_alone = (ErrorCode::Conflict, none);
    assert_eq!(
        refused(&harness, Who::Admin, REBUILD, json!({})).await,
        left_alone
    );

    let whole = fs::read(&copy).expect("the archive");
    fs::write(&copy, "broken").expect("a broken archive");
    let repeat = pressed_for_partial(&harness).await;
    assert_eq!(
        finished(&harness, &repeat).await,
        json!({ "done": 0, "partial": 0, "failed": 1 })
    );
    assert_eq!(
        refused(&harness, Who::Admin, REBUILD, json!({})).await,
        left_alone
    );
    assert_eq!(fs::read(&index).expect("the live index"), b"newer");
    ruled(&harness, 1, 0).await;
    taken(&harness, &site_id).await;
    taken(&harness, &site_id).await;
    let kept = "SELECT count(*)::text FROM hosting_backup";
    assert_eq!(rows(&harness, kept).await, ["3"]);

    fs::write(&copy, whole).expect("the archive is whole again");
    let repeat = pressed_for_partial(&harness).await;
    assert_eq!(
        finished(&harness, &repeat).await,
        json!({ "done": 1, "partial": 0, "failed": 0 })
    );
    assert_ne!(fs::read(&index).expect("the index of the copy"), b"newer");
    harness.finish().await;
}

#[tokio::test]
async fn a_site_that_lacks_only_its_php_is_backed_up_and_no_plain_press_takes_it() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let copy = taken(&harness, &site_id).await;
    execute(&harness, BEGUN).await;
    let waits = "UPDATE hosting_backup_rebuild SET state = 'waiting'";
    execute(&harness, waits).await;
    execute(&harness, "UPDATE hosting_site SET php = '8.2'").await;
    let back = json!({ "id": copy });
    let back = harness.call(Who::A1, "hosting.backup.restore", back).await;
    finished(&harness, &back).await;
    assert_eq!(rows(&harness, STATES).await, ["shop.example.org partial"]);
    ruled(&harness, 1, 0).await;
    let newer = taken(&harness, &site_id).await;
    let kept = "SELECT id FROM hosting_backup";
    assert_eq!(rows(&harness, kept).await, [newer]);
    let none = "hosting.backup.rebuild.error.none".to_owned();
    assert_eq!(
        refused(&harness, Who::Admin, REBUILD, json!({})).await,
        (ErrorCode::Conflict, none)
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_partial_site_is_done_only_with_a_copy_that_has_what_is_missing() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let older = taken(&harness, &site_id).await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    let newer = taken(&harness, &site_id).await;
    execute(&harness, BEGUN).await;
    let in_part = format!(
        "UPDATE hosting_backup_rebuild SET state = 'partial', missing = '{{\"databases\": [\"{DATABASE}\"]}}'"
    );
    execute(&harness, &in_part).await;
    for (copy, state) in [(older, "partial"), (newer, "done")] {
        let back = json!({ "id": copy });
        let back = harness.call(Who::A1, "hosting.backup.restore", back).await;
        finished(&harness, &back).await;
        assert_eq!(
            rows(&harness, STATES).await,
            [format!("shop.example.org {state}")]
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_partial_site_is_not_accepted_until_its_user_is_on_the_server() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, _) = hosted(&harness, &site).await;
    execute(&harness, BEGUN).await;
    let in_part =
        "UPDATE hosting_backup_rebuild SET state = 'partial', live = true, returned_at = now()";
    execute(&harness, in_part).await;
    let row = json!({ "site": shop });
    let away = "hosting.backup.rebuild.error.user_away";
    let compared = format!("{LOST}, confirmed = true");
    for absence in ["UPDATE hosting_user SET confirmed = false", &compared] {
        execute(&harness, absence).await;
        for function in ["hosting.backup.rebuild.accept.preview", ACCEPT] {
            assert_eq!(
                refused(&harness, Who::Admin, function, row.clone()).await,
                (ErrorCode::Conflict, away.to_owned()),
                "{absence}"
            );
        }
    }
    assert_eq!(rows(&harness, STATES).await, ["shop.example.org partial"]);

    let again =
        "UPDATE hosting_user SET state = 'active', error = NULL, on_host = true, confirmed = true";
    execute(&harness, again).await;
    data(&harness.call(Who::Admin, ACCEPT, row).await);
    assert_eq!(rows(&harness, STATES).await, ["shop.example.org done"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_second_rebuild_keeps_the_hold_and_only_a_held_copy_ends_it() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    let held = taken(&harness, &site_id).await;
    execute(&harness, BEGUN).await;
    let in_part = format!(
        "UPDATE hosting_backup_rebuild SET state = 'partial', live = true, missing = '{{\"databases\": [\"{DATABASE}\"]}}', returned_at = (SELECT max(created_at) FROM hosting_backup)"
    );
    execute(&harness, &in_part).await;
    let later = taken(&harness, &site_id).await;
    execute(&harness, LOST).await;
    lose(&site, "shop");
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(rows(&harness, STATES).await, ["shop.example.org waiting"]);

    let now = "SELECT state || ' ' || backup_id || ' ' || (returned_at = (SELECT min(created_at) FROM hosting_backup))::text FROM hosting_backup_rebuild";
    let ordinary = pressed(&harness).await;
    finished(&harness, &ordinary).await;
    assert_eq!(rows(&harness, now).await, [format!("partial {later} true")]);
    let row = json!({ "site": site_id });
    let lacking = json!([format!("Database {DATABASE}")]);
    assert_eq!(missing(&harness, &row).await, lacking);

    let repeat = pressed_for_partial(&harness).await;
    finished(&harness, &repeat).await;
    assert_eq!(rows(&harness, now).await, [format!("done {held} true")]);
    harness.finish().await;
}

#[tokio::test]
async fn a_repeat_after_a_broken_one_takes_no_copy_of_the_half_written_site() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, root) = hosted(&harness, &site).await;
    taken(&harness, &site_id).await;
    execute(&harness, BEGUN).await;
    let broken = "UPDATE hosting_backup_rebuild SET state = 'failed', live = true, broken = true, missing = '{\"databases\": [], \"postgres\": [], \"mailboxes\": [], \"files\": 0}', returned_at = (SELECT max(created_at) FROM hosting_backup)";
    execute(&harness, broken).await;
    let index = root.join("index.php");
    fs::write(&index, "half").expect("the half written site");
    taken(&harness, &site_id).await;
    let repeat = pressed_for_partial(&harness).await;
    assert_eq!(
        finished(&harness, &repeat).await,
        json!({ "done": 1, "partial": 0, "failed": 0 })
    );
    assert_ne!(fs::read(&index).expect("the index of the copy"), b"half");
    harness.finish().await;
}

#[tokio::test]
async fn no_later_copy_stands_in_for_the_held_one_a_person_deleted() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let held = taken(&harness, &site_id).await;
    execute(&harness, BEGUN).await;
    let in_part = "UPDATE hosting_backup_rebuild SET state = 'partial', live = true, missing = '{}', returned_at = (SELECT max(created_at) FROM hosting_backup)";
    execute(&harness, in_part).await;
    taken(&harness, &site_id).await;
    let gone = json!({ "ids": [held] });
    let gone = harness.call(Who::A1, DELETE, gone).await;
    assert_eq!(data(&gone)["deleted"], 1);
    let archive = archive(&site, &held);
    eventually("the archive goes", async || !archive.exists()).await;
    let asked = json!({ "partial": true });
    let none = "hosting.backup.rebuild.error.none".to_owned();
    assert_eq!(
        refused(&harness, Who::Admin, REBUILD, asked).await,
        (ErrorCode::Conflict, none)
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_cancelled_task_lets_the_rest_wait_and_the_rows_of_a_dead_one_are_freed() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, _) = hosted(&harness, &site).await;
    let old = neighbour(&harness, "old.example.org").await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    taken(&harness, &old).await;
    taken(&harness, &shop).await;
    execute(&harness, LOST).await;
    lose(&site, "shop");

    site.hold("mariadb");
    let task = data(&pressed(&harness).await)["task"]["id"].clone();
    holding(&harness, &site).await;
    data(
        &harness
            .call(Who::Admin, "task.cancel", json!({ "id": task }))
            .await,
    );
    site.release("mariadb");
    eventually("the task is cancelled", async || {
        rows(&harness, STATES).await == ["old.example.org waiting", "shop.example.org done"]
    })
    .await;

    let dead = "UPDATE hosting_backup_rebuild SET task_id = '01K5ZCM3RJ5X0V0H2Q9W8E7R6S', state = 'running' WHERE state = 'waiting'";
    execute(&harness, dead).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        rows(&harness, STATES).await,
        [
            "old.example.org failed hosting.backup.rebuild.error.stopped",
            "shop.example.org done"
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_restart_in_the_middle_goes_on_with_the_site_and_repeats_none_that_is_back() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, root) = hosted(&harness, &site).await;
    let old = neighbour(&harness, "old.example.org").await;
    let kept = site.home("shop").join("old.example.org");
    fs::create_dir_all(&kept).expect("the root of the older site");
    let kept = kept.join("kept.txt");
    fs::write(&kept, "kept").expect("a file of the older site");
    taken(&harness, &old).await;
    taken(&harness, &shop).await;
    execute(&harness, LOST).await;
    lose(&site, "shop");
    let task = pressed(&harness).await;
    finished(&harness, &task).await;

    for middle in [
        "UPDATE task_job SET state = 'running', finished_at = NULL, result_json = NULL WHERE function = 'hosting.backup.rebuild.run'",
        "UPDATE hosting_backup_rebuild SET state = 'running', step = 'unpacking', finished_at = NULL WHERE name = 'old.example.org'",
    ] {
        execute(&harness, middle).await;
    }
    fs::remove_file(&kept).expect("the file goes");
    fs::remove_file(root.join("index.php")).expect("the index goes");
    let harness = restarted(harness, &site).await;
    assert_eq!(
        finished(&harness, &task).await,
        json!({ "done": 2, "partial": 0, "failed": 0 })
    );
    assert!(kept.exists());
    assert!(!root.join("index.php").exists());
    harness.finish().await;
}
