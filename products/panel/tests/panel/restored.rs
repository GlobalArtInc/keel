use std::fs;
use std::path::Path;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel_testkit::{Harness, Who, tokio};

use crate::remote::execute;
use crate::support::{
    FIRST_UID, LAST_UID, PHP, Site, composed, composed_bare, create, data, eventually, panel, rows,
    run_job, seed_user, state_becomes,
};

const SOURCE: &str = "hosting.confirmed";
const REPAIR: &str = "hosting.user.repair";
const USERS: &str = "SELECT name || ' ' || state || ' ' || coalesce(error, '-') || ' ' || coalesce(on_host::text, 'unknown') || ' ' || confirmed::text FROM hosting_user ORDER BY name";
const UNCONFIRMED: &str = "SELECT count(*)::text FROM hosting_user WHERE NOT confirmed";
const HOMES: &str = "SELECT coalesce(home, 'none') FROM hosting_user";
const POLL_JOB: &str = "notify.problems.poll";
const MIGRATION: &str = "1799700000000";
const DOWN_SQL: &str = include_str!(
    "../../crates/hosting-users/migrations/1799700000000-add-hosting-user-confirmed.down.sql"
);
const SETTLE: Duration = Duration::from_millis(500);

pub(crate) async fn forget_as_the_restore_does(harness: &Harness) {
    forget_the_marks_of(harness, SOURCE).await;
}

pub(crate) async fn forget_the_marks_of(harness: &Harness, name: &str) {
    let forgotten = harness
        .registry()
        .contributions()
        .of::<BackupSource>()
        .find(|source| source.name() == name)
        .expect("the source of the marks")
        .forgotten()
        .to_vec();
    assert!(!forgotten.is_empty());
    for (table, column) in forgotten {
        execute(harness, &format!("UPDATE {table} SET {column} = DEFAULT")).await;
    }
}

pub(crate) async fn started_again(harness: Harness, site: &Site) -> Harness {
    let database = harness.stop().await;
    composed(site).database(database).boot().await
}

async fn compared(harness: &Harness) {
    eventually("every hosting user is compared with the host", async || {
        rows(harness, UNCONFIRMED).await == ["0"]
    })
    .await;
}

async fn made(harness: &Harness, name: &str) -> String {
    let id = create(harness, Who::A1, name).await;
    state_becomes(harness, &id, "active").await;
    id
}

pub(crate) fn lose(site: &Site, name: &str) {
    for file in ["passwd", "group"] {
        let kept: String = fs::read_to_string(site.path(file))
            .expect("the account file")
            .lines()
            .filter(|line| !line.starts_with(&format!("hp_{name}:")))
            .map(|line| format!("{line}\n"))
            .collect();
        fs::write(site.path(file), kept).expect("the account file is written");
    }
    fs::remove_dir_all(site.home(name)).expect("the home goes");
}

fn move_home(site: &Site, name: &str, home: &Path) {
    let home = home.display().to_string();
    let moved: String = fs::read_to_string(site.path("passwd"))
        .expect("the account file")
        .lines()
        .map(|line| {
            let mut fields: Vec<&str> = line.split(':').collect();
            if fields[0] == name {
                fields[5] = &home;
            }
            format!("{}\n", fields.join(":"))
        })
        .collect();
    fs::write(site.path("passwd"), moved).expect("the account file is written");
}

fn changes(site: &Site) -> Vec<String> {
    let mut calls = site.calls();
    calls.retain(|call| {
        ["useradd ", "usermod ", "userdel "]
            .iter()
            .any(|tool| call.starts_with(tool))
    });
    calls
}

fn listings(site: &Site) -> usize {
    fs::read_to_string(site.path("getent.log"))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.trim_end() == "passwd --")
        .count()
}

#[tokio::test]
async fn users_a_restored_panel_does_not_find_wait_for_a_retry_and_the_others_stay() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alive = made(&harness, "alive").await;
    let gone = made(&harness, "gone").await;
    let moved = made(&harness, "moved").await;
    let outside = made(&harness, "outside").await;
    let hosted = harness
        .call(
            Who::A1,
            "hosting.site.create",
            json!({ "user": gone, "domain": "gone.example.org" }),
        )
        .await;
    data(&hosted);
    let sites = "SELECT domain || ' ' || state FROM hosting_site";
    eventually("the site is served", async || {
        rows(&harness, sites).await == ["gone.example.org active"]
    })
    .await;
    forget_as_the_restore_does(&harness).await;
    for name in ["gone", "moved", "outside"] {
        lose(&site, name);
    }
    site.add_account("hp_moved", FIRST_UID + 7, &site.path("elsewhere"));
    site.add_account("hp_outside", LAST_UID + 1, &site.home("outside"));
    execute(
        &harness,
        &format!("UPDATE hosting_user SET uid = {LAST_UID} WHERE id = '{alive}'"),
    )
    .await;
    let strangers = || {
        let mut calls = changes(&site);
        calls.retain(|call| !call.ends_with(" hp_alive"));
        calls
    };
    let before = strangers();

    let harness = started_again(harness, &site).await;
    compared(&harness).await;
    assert_eq!(
        rows(&harness, USERS).await,
        [
            "hp_alive active - true true",
            "hp_gone error hosting.user.error.missing false true",
            "hp_moved error hosting.user.error.taken false true",
            "hp_outside error hosting.user.error.taken false true",
        ]
    );
    let uid = format!("SELECT uid::text FROM hosting_user WHERE id = '{alive}'");
    let line = site
        .passwd_line("hp_alive")
        .expect("the account that stayed");
    assert_eq!(
        line.split(':').nth(2),
        Some(rows(&harness, &uid).await[0].as_str())
    );
    let deleted = harness
        .call(
            Who::A1,
            "hosting.user.delete",
            json!({ "ids": [moved, outside] }),
        )
        .await;
    assert_eq!(data(&deleted)["deleted"], 2);
    tokio::time::sleep(SETTLE).await;
    assert_eq!(strangers(), before);
    assert_eq!(rows(&harness, sites).await, ["gone.example.org active"]);
    assert!(site.vhost("gone.example.org").exists());

    let retried = harness.call(Who::A1, REPAIR, json!({ "id": gone })).await;
    data(&retried);
    state_becomes(&harness, &gone, "active").await;
    assert!(site.home("gone").is_dir());
    assert_eq!(
        rows(&harness, USERS).await,
        ["hp_alive active - true true", "hp_gone active - true true"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_restored_user_is_locked_or_unlocked_as_the_copy_says_whatever_the_host_holds() {
    let site = Site::new();
    let harness = panel(&site).await;
    made(&harness, "closed").await;
    made(&harness, "open").await;
    execute(
        &harness,
        "UPDATE hosting_user SET state = 'suspended' WHERE name = 'hp_closed'",
    )
    .await;
    fs::write(site.path("locked-hp_open"), "").expect("the lock the copy does not know");
    forget_as_the_restore_does(&harness).await;

    let harness = started_again(harness, &site).await;
    eventually("the host holds the states of the copy", async || {
        site.locked("hp_closed") && !site.locked("hp_open")
    })
    .await;
    let behind = "SELECT name FROM hosting_user WHERE behind";
    eventually("nothing is left to send", async || {
        rows(&harness, behind).await.is_empty()
    })
    .await;
    assert_eq!(
        rows(&harness, USERS).await,
        [
            "hp_closed suspended - true true",
            "hp_open active - true true",
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_row_not_compared_yet_takes_its_own_account_with_it_and_no_other() {
    let site = Site::new();
    let harness = panel(&site).await;
    let mut ids = Vec::new();
    for name in ["moved", "outside", "gone", "own"] {
        ids.push(made(&harness, name).await);
    }
    forget_as_the_restore_does(&harness).await;
    for name in ["moved", "outside", "gone"] {
        lose(&site, name);
    }
    site.add_account("hp_moved", FIRST_UID + 7, &site.path("elsewhere"));
    site.add_account("hp_outside", LAST_UID + 1, &site.home("outside"));
    let before = changes(&site).len();

    let deleted = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": ids }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(4));
    eventually("the account of the panel is removed", async || {
        site.passwd_line("hp_own").is_none()
    })
    .await;
    tokio::time::sleep(SETTLE).await;
    assert!(!site.home("own").exists());
    assert!(site.passwd_line("hp_moved").is_some());
    assert!(site.passwd_line("hp_outside").is_some());
    let sent = changes(&site).split_off(before);
    assert!(
        sent.iter().all(|call| call.ends_with(" hp_own")),
        "{sent:?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_row_not_compared_yet_locks_and_changes_its_own_account_and_no_other() {
    let site = Site::new();
    let harness = panel(&site).await;
    let moved = made(&harness, "moved").await;
    let own = made(&harness, "own").await;
    forget_as_the_restore_does(&harness).await;
    lose(&site, "moved");
    site.add_account("hp_moved", FIRST_UID + 7, &site.path("elsewhere"));
    let stranger = site.passwd_line("hp_moved");

    for id in [&moved, &own] {
        let edited = harness
            .call(
                Who::Admin,
                "hosting.user.edit",
                json!({ "id": id, "shell": true }),
            )
            .await;
        data(&edited);
    }
    eventually("the shell of the own account changes", async || {
        site.passwd_line("hp_own")
            .is_some_and(|line| line.ends_with(":/bin/bash"))
    })
    .await;
    let suspended = harness
        .call(
            Who::Reseller,
            "keel.account.suspend",
            json!({ "id": harness.fixtures().accounts.a1 }),
        )
        .await;
    data(&suspended);
    eventually("the own account is locked", async || site.locked("hp_own")).await;
    tokio::time::sleep(SETTLE).await;
    assert!(!site.locked("hp_moved"));
    assert_eq!(site.passwd_line("hp_moved"), stranger);
    harness.finish().await;
}

#[tokio::test]
async fn a_row_whose_create_was_never_answered_takes_the_account_in_the_home_of_its_name_alone() {
    for bare in [false, true] {
        let site = Site::new();
        let (builder, own, other, home) = if bare {
            (
                composed_bare(&site),
                "alice",
                "bob",
                site.bare_home("alice"),
            )
        } else {
            (composed(&site), "hp_alice", "hp_bob", site.home("alice"))
        };
        let harness = builder.boot().await;
        site.add_account(own, FIRST_UID + 1, &home);
        site.add_account(other, FIRST_UID + 2, &site.path("elsewhere").join(other));
        let mut ids = Vec::new();
        for name in [own, other] {
            let id = Id::generate().to_string();
            harness
                .db()
                .execute(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "INSERT INTO hosting_user (id, account_id, name, shell, state, error, created_at, updated_at) VALUES ($1, $2, $3, false, 'error', 'host.error.timeout', now(), now())",
                    [
                        id.as_str().into(),
                        harness.fixtures().accounts.a1.to_string().into(),
                        name.into(),
                    ],
                ))
                .await
                .expect("a row without an answer");
            ids.push(id);
        }
        let deleted = harness
            .call(Who::A1, "hosting.user.delete", json!({ "ids": ids }))
            .await;
        assert_eq!(data(&deleted)["deleted"], json!(2), "bare {bare}");
        eventually(
            "the account made without an answer is removed",
            async || site.passwd_line(own).is_none(),
        )
        .await;
        tokio::time::sleep(SETTLE).await;
        assert!(site.passwd_line(other).is_some(), "bare {bare}");
        harness.finish().await;
    }
}

#[tokio::test]
async fn a_retry_takes_the_account_in_the_recorded_home_back_and_names_both_homes_of_any_other() {
    let site = Site::new();
    let harness = panel(&site).await;
    let back = made(&harness, "back").await;
    let outside = made(&harness, "outside").await;
    let account = json!({ "id": harness.fixtures().accounts.a1 });
    let suspended = harness
        .call(Who::Reseller, "keel.account.suspend", account.clone())
        .await;
    data(&suspended);
    eventually("the account is locked on the host", async || {
        site.locked("hp_back")
    })
    .await;
    forget_as_the_restore_does(&harness).await;
    let elsewhere = site.path("elsewhere");
    move_home(&site, "hp_back", &elsewhere);
    lose(&site, "outside");
    site.add_account("hp_outside", LAST_UID + 1, &site.home("outside"));
    execute(
        &harness,
        &format!("UPDATE hosting_user SET uid = {LAST_UID} WHERE id = '{back}'"),
    )
    .await;

    let harness = started_again(harness, &site).await;
    compared(&harness).await;
    let resumed = harness
        .call(Who::Reseller, "keel.account.resume", account)
        .await;
    data(&resumed);
    let before = changes(&site);
    let recorded = json!(site.home("back"));
    let refused = harness
        .call(Who::Admin, REPAIR, json!({ "id": back }))
        .await;
    let error = refused.error().expect("another home");
    assert_eq!(error.key, "hosting.user.error.moved");
    assert_eq!(error.params["home"], recorded);
    assert_eq!(error.params["found"], json!(elsewhere));
    let refused = harness
        .call(Who::Admin, REPAIR, json!({ "id": outside }))
        .await;
    assert_eq!(
        refused.error().expect("an id outside the range").key,
        "hosting.user.error.foreign"
    );
    assert_eq!(changes(&site), before);
    assert_eq!(
        rows(&harness, USERS).await,
        [
            "hp_back error hosting.user.error.taken false true",
            "hp_outside error hosting.user.error.taken false true",
        ]
    );

    move_home(&site, "hp_back", &site.home("back"));
    let retried = harness.call(Who::A1, REPAIR, json!({ "id": back })).await;
    data(&retried);
    state_becomes(&harness, &back, "active").await;
    eventually("the account is open again", async || {
        !site.locked("hp_back")
    })
    .await;
    assert!(
        changes(&site)[before.len()..]
            .iter()
            .all(|call| call.starts_with("usermod ") && call.ends_with(" hp_back"))
    );
    let line = site.passwd_line("hp_back").expect("the account stays");
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT uid || ' ' || confirmed FROM hosting_user WHERE id = '{back}'")
        )
        .await,
        [format!(
            "{} true",
            line.split(':').nth(2).expect("the uid of the host")
        )]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_retry_without_a_clear_answer_leaves_the_row_unconfirmed() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = made(&harness, "gone").await;
    forget_as_the_restore_does(&harness).await;
    lose(&site, "gone");
    let harness = started_again(harness, &site).await;
    compared(&harness).await;
    fs::remove_file(site.path("bin").join("useradd")).expect("the tool goes");
    let retried = harness.call(Who::A1, REPAIR, json!({ "id": id })).await;
    data(&retried);
    state_becomes(&harness, &id, "error").await;
    assert_eq!(
        rows(&harness, USERS).await,
        ["hp_gone error host.error.exec_failed unknown false"]
    );
    assert_eq!(rows(&harness, HOMES).await, ["none"]);
    site.add_account("hp_gone", FIRST_UID + 7, &site.path("elsewhere"));
    let refused = harness.call(Who::Admin, REPAIR, json!({ "id": id })).await;
    assert_eq!(
        refused.error().expect("the name is taken").key,
        "hosting.user.error.held"
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_account_that_comes_between_the_check_and_the_create_of_a_retry_is_not_taken() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = made(&harness, "late").await;
    forget_as_the_restore_does(&harness).await;
    lose(&site, "late");
    let harness = started_again(harness, &site).await;
    compared(&harness).await;
    site.add_account("hp_late", FIRST_UID + 7, &site.path("elsewhere"));
    site.hide_once("passwd", "hp_late");
    let stranger = site.passwd_line("hp_late");
    let before = changes(&site);

    let retried = harness.call(Who::A1, REPAIR, json!({ "id": id })).await;
    assert_eq!(data(&retried)["state"], json!("pending"));
    state_becomes(&harness, &id, "error").await;
    assert_eq!(
        rows(&harness, USERS).await,
        ["hp_late error hosting.user.error.exists false false"]
    );
    assert_eq!(site.passwd_line("hp_late"), stranger);
    assert_eq!(changes(&site), before);
    harness.finish().await;
}

#[tokio::test]
async fn nothing_is_done_in_the_home_of_a_user_not_compared_yet() {
    let site = Site::new();
    let harness = panel(&site).await;
    let user = made(&harness, "own").await;
    let domain = "own.example.org";
    let hosted = harness
        .call(
            Who::A1,
            "hosting.site.create",
            json!({ "user": user, "domain": domain, "php": PHP }),
        )
        .await;
    let id = data(&hosted)["id"].clone();
    let sites = "SELECT state || ' ' || coalesce(error, '-') FROM hosting_site";
    eventually("the site is served", async || {
        rows(&harness, sites).await == ["active -"]
    })
    .await;
    forget_as_the_restore_does(&harness).await;
    let files = || {
        [site.vhost(domain), site.pool(domain)]
            .map(|file| fs::read_to_string(file).expect("a file of the site"))
    };
    let before = files();

    for (function, params, key) in [
        (
            "hosting.file.list",
            json!({ "user": user }),
            "hosting.file.error.homeless",
        ),
        (
            "hosting.site.create",
            json!({ "user": user, "domain": "new.example.org" }),
            "hosting.site.error.user_pending",
        ),
    ] {
        let reply = harness.call(Who::A1, function, params).await;
        let error = reply.error().expect("the user is not compared yet");
        assert_eq!(error.fields[0].key.as_deref(), Some(key), "{error:?}");
    }
    let login = harness
        .call(
            Who::A1,
            "hosting.ftp.create",
            json!({ "site": id, "name": "uploads", "password": "long enough" }),
        )
        .await;
    data(&login);
    eventually("the login is refused", async || {
        rows(
            &harness,
            "SELECT state || ' ' || coalesce(error, '-') FROM hosting_ftp_user",
        )
        .await
            == ["error hosting.site.error.user_pending"]
    })
    .await;
    assert!(!site.path("ftp-users/hp_uploads").exists());
    let edit = json!({ "id": id, "php": PHP, "aliases": ["www.own.example.org"] });
    data(
        &harness
            .call(Who::A1, "hosting.site.edit", edit.clone())
            .await,
    );
    tokio::time::sleep(SETTLE).await;
    assert_eq!(rows(&harness, sites).await, ["pending -"]);
    assert_eq!(files(), before);

    execute(&harness, "UPDATE hosting_user SET confirmed = true").await;
    data(&harness.call(Who::A1, "hosting.site.edit", edit).await);
    eventually("the site is served with its alias", async || {
        rows(&harness, sites).await == ["active -"]
    })
    .await;
    assert!(files()[0].contains("www.own.example.org"));
    harness.finish().await;
}

#[tokio::test]
async fn the_source_of_the_mark_restores_without_touching_a_row() {
    let site = Site::new();
    let harness = panel(&site).await;
    made(&harness, "own").await;
    let dir = site.path("source");
    fs::create_dir_all(&dir).expect("the directory of the source");
    let restore = harness
        .registry()
        .contributions()
        .of::<BackupSource>()
        .find(|source| source.name() == SOURCE)
        .and_then(BackupSource::restore_hook)
        .expect("the source is not left in the archive");
    restore(BackupDir::new(
        SOURCE,
        dir,
        Db::from_connection(harness.db().clone()),
        harness.data_dir(),
        harness.registry().services().clone(),
    ))
    .await
    .expect("nothing to restore");
    assert_eq!(rows(&harness, USERS).await, ["hp_own active - true true"]);
    harness.finish().await;
}

#[tokio::test]
async fn an_agent_that_names_accounts_another_way_changes_no_row() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    seed_user(&harness, &site, a1, "alice", FIRST_UID + 1, "alice").await;
    forget_as_the_restore_does(&harness).await;
    let asked = listings(&site);
    let before = changes(&site);

    let harness = started_again(harness, &site).await;
    eventually("the panel asks and asks again", async || {
        listings(&site) >= asked + 2
    })
    .await;
    assert_eq!(
        rows(&harness, USERS).await,
        ["alice active - unknown false"]
    );
    assert_eq!(changes(&site), before);
    harness.finish().await;
}

#[tokio::test]
async fn a_site_of_a_missing_user_is_a_problem_only_while_its_block_is_on_the_host() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = made(&harness, "gone").await;
    let domains = ["absent.example.org", "left.example.org"];
    for domain in domains {
        let hosted = harness
            .call(
                Who::A1,
                "hosting.site.create",
                json!({ "user": id, "domain": domain }),
            )
            .await;
        data(&hosted);
    }
    let sites = "SELECT domain || ' ' || state FROM hosting_site ORDER BY domain";
    eventually("both sites are served", async || {
        rows(&harness, sites).await == domains.map(|domain| format!("{domain} active"))
    })
    .await;
    execute(&harness, "UPDATE hosting_user SET state = 'error', error = 'hosting.user.error.missing', on_host = false").await;
    lose(&site, "gone");
    fs::remove_file(site.vhost(domains[0])).expect("the block goes");

    let harness = started_again(harness, &site).await;
    let open = "SELECT params_json->>'domain' FROM notify_problem WHERE cleared_at IS NULL AND key = 'hosting.site.outdated' ORDER BY 1";
    eventually("the block that is there is a problem", async || {
        run_job(&harness, POLL_JOB).await;
        !rows(&harness, open).await.is_empty()
    })
    .await;
    tokio::time::sleep(SETTLE).await;
    run_job(&harness, POLL_JOB).await;
    assert_eq!(rows(&harness, open).await, [domains[1]]);
    harness.finish().await;
}

#[tokio::test]
async fn while_the_agent_does_not_answer_a_restored_user_stays_as_it_is() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = made(&harness, "quiet").await;
    forget_as_the_restore_does(&harness).await;
    lose(&site, "quiet");
    site.silence("getent", true);
    let asked = listings(&site);

    let harness = started_again(harness, &site).await;
    eventually("the panel asks and asks again", async || {
        listings(&site) >= asked + 2
    })
    .await;
    assert_eq!(
        rows(&harness, USERS).await,
        ["hp_quiet active - true false"]
    );
    let shown = async || {
        let listed = harness.call(Who::A1, "hosting.user.list", json!({})).await;
        let row = &data(&listed)["data"][0];
        let form = json!({ "id": id });
        let form = harness.call(Who::A1, "hosting.user.values", form).await;
        json!([row["problem"], row["retryable"], data(&form)["homeHint"]])
    };
    let waits = "The panel has not found this user on the server yet and keeps looking.";
    assert_eq!(shown().await, json!(["unconfirmed", false, waits]));
    site.silence("getent", false);
    compared(&harness).await;
    assert_eq!(
        rows(&harness, USERS).await,
        ["hp_quiet error hosting.user.error.missing false true"]
    );
    assert_eq!(shown().await, json!(["missing", true, null]));
    harness.finish().await;
}

#[tokio::test]
async fn a_missing_user_of_a_suspended_account_is_made_only_after_the_account_is_resumed() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = made(&harness, "paused").await;
    let account = json!({ "id": harness.fixtures().accounts.a1 });
    let suspended = harness
        .call(Who::Reseller, "keel.account.suspend", account.clone())
        .await;
    data(&suspended);
    eventually("the account is locked on the host", async || {
        site.locked("hp_paused")
    })
    .await;
    forget_as_the_restore_does(&harness).await;
    lose(&site, "paused");

    let harness = started_again(harness, &site).await;
    compared(&harness).await;
    assert_eq!(
        rows(&harness, USERS).await,
        ["hp_paused error hosting.user.error.missing false true"]
    );
    let retry = json!({ "id": id });
    let refused = harness.call(Who::Reseller, REPAIR, retry.clone()).await;
    assert_eq!(
        refused.error().expect("the account is suspended").key,
        "hosting.user.error.out_of_service"
    );
    assert!(site.passwd_line("hp_paused").is_none());

    let resumed = harness
        .call(Who::Reseller, "keel.account.resume", account)
        .await;
    data(&resumed);
    let retried = harness.call(Who::Reseller, REPAIR, retry).await;
    data(&retried);
    state_becomes(&harness, &id, "active").await;
    assert!(site.passwd_line("hp_paused").is_some());
    harness.finish().await;
}

#[tokio::test]
async fn an_update_of_the_panel_compares_nobody_with_the_host() {
    let site = Site::new();
    let harness = panel(&site).await;
    made(&harness, "before").await;
    harness
        .db()
        .execute_unprepared(DOWN_SQL)
        .await
        .expect("the schema of the previous version");
    for table in ["keel_migration_hosting", "keel_migration_hosting_checksum"] {
        execute(
            &harness,
            &format!("DELETE FROM {table} WHERE name LIKE '%{MIGRATION}'"),
        )
        .await;
    }
    lose(&site, "before");
    let asked = listings(&site);

    let harness = started_again(harness, &site).await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(listings(&site), asked);
    assert_eq!(
        rows(&harness, USERS).await,
        ["hp_before active - true true"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_removal_that_waited_reaches_only_the_account_it_was_meant_for() {
    let site = Site::new();
    for (name, uid) in [
        ("hp_back", FIRST_UID + 1),
        ("hp_other", FIRST_UID + 2),
        ("hp_owed", FIRST_UID + 3),
    ] {
        let home = site.home(&name["hp_".len()..]);
        fs::create_dir_all(&home).expect("a home");
        site.add_account(name, uid, &home);
    }
    let harness = panel(&site).await;
    for (id, name, uid, confirmed) in [
        ("a", "hp_back", FIRST_UID + 1, false),
        ("b", "hp_gone", FIRST_UID + 4, false),
        ("c", "hp_other", FIRST_UID + 5, true),
        ("d", "hp_owed", FIRST_UID + 3, true),
    ] {
        let home = site.home(&name["hp_".len()..]).display().to_string();
        let owed = format!(
            "INSERT INTO hosting_user_removal (id, name, uid, home, locked, confirmed, error, created_at) VALUES ('{id}', '{name}', {uid}, '{home}', true, {confirmed}, 'host.error.io', now())"
        );
        execute(&harness, &owed).await;
    }
    eventually("the removals that can end are over", async || {
        let left = "SELECT id || ' ' || error FROM hosting_user_removal ORDER BY id";
        rows(&harness, left).await == ["a host.error.io", "c hosting.user.removal_unsure"]
    })
    .await;
    let removed: Vec<String> = changes(&site)
        .into_iter()
        .filter(|call| call.starts_with("userdel "))
        .collect();
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert!(removed[0].ends_with(" hp_owed"), "{removed:?}");
    harness.finish().await;
}
