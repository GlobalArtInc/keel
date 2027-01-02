use std::fs;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel_testkit::{Harness, Who, tokio};

use crate::mail_signing::problems_of;
use crate::remote::execute;
use crate::restored::{lose, started_again};
use crate::support::{FIRST_UID, Site, create, data, eventually, panel, rows, state_becomes};

const SETTLE: Duration = Duration::from_millis(500);
const OWED: &str = "SELECT name || ' ' || (uid IS NOT NULL)::text || ' ' || error FROM hosting_user_removal ORDER BY name";
const CUT_OFF: &str = "
INSERT INTO hosting_user_removal (id, name, uid, home, locked, confirmed, error, created_at)
SELECT id, name, CASE WHEN name = 'hp_unsure' THEN NULL ELSE uid END, home, false, true, '', now() FROM hosting_user;
DELETE FROM hosting_user;
";
const BEHIND: &str = "1800900000000";
const DOWN_SQL: &str = include_str!(
    "../../crates/hosting-users/migrations/1800900000000-add-hosting-user-behind.down.sql"
);

async fn made(harness: &Harness, name: &str) -> String {
    let id = create(harness, Who::A1, name).await;
    state_becomes(harness, &id, "active").await;
    id
}

async fn switch(harness: &Harness, verb: &str) {
    let account = json!({ "id": harness.fixtures().accounts.a1 });
    let reply = harness
        .call(Who::Reseller, &format!("keel.account.{verb}"), account)
        .await;
    assert_eq!(data(&reply)["changed"], json!(true), "{verb}");
}

async fn shown(harness: &Harness, id: &str) -> [Value; 2] {
    let listed = harness.call(Who::A1, "hosting.user.list", json!({})).await;
    let row = data(&listed)["data"]
        .as_array()
        .expect("the rows")
        .iter()
        .find(|row| row["id"] == json!(id))
        .expect("the row of the user")
        .clone();
    let got = harness
        .call(Who::A1, "hosting.user.get", json!({ "id": id }))
        .await;
    assert_eq!(data(&got)["problem"], row["problem"]);
    [row["state"].clone(), row["problem"].clone()]
}

#[tokio::test]
async fn a_deleted_user_keeps_its_name_until_its_account_is_gone() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = made(&harness, "alice").await;
    site.hold("getent");
    let deleted = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    assert_eq!(rows(&harness, OWED).await, ["hp_alice true "]);
    let raised = problems_of(&harness, "hosting.user.removal").await;
    assert!(raised.is_empty(), "{raised:?}");
    let early = harness
        .call(Who::A2, "hosting.user.create", json!({ "name": "alice" }))
        .await;
    let error = early.error().expect("the name is still taken");
    assert_eq!(error.fields[0].path, "name");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("hosting.user.error.leaving")
    );

    site.release("getent");
    eventually("the removal is over", async || {
        rows(&harness, OWED).await.is_empty()
    })
    .await;
    assert!(site.passwd_line("hp_alice").is_none());
    let next = create(&harness, Who::A2, "alice").await;
    state_becomes(&harness, &next, "active").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_user_deleted_while_it_is_made_is_removed_by_the_uid_its_create_hook_wrote_down() {
    let site = Site::new();
    let harness = panel(&site).await;
    site.hold("getent");
    site.break_check("userdel", true);
    let id = create(&harness, Who::A1, "alice").await;
    eventually("the agent is asked for the account", async || {
        site.held("getent")
    })
    .await;
    let deleted = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    site.release("getent");
    eventually("the create hook gives its removal up", async || {
        let owed = rows(&harness, OWED).await;
        owed.len() == 1 && owed[0].starts_with("hp_alice true ") && owed[0] != "hp_alice true "
    })
    .await;
    assert!(site.passwd_line("hp_alice").is_some());
    site.break_check("userdel", false);
    eventually("the removal is over", async || {
        rows(&harness, OWED).await.is_empty()
    })
    .await;
    assert!(site.passwd_line("hp_alice").is_none());
    assert!(!site.home("alice").exists());
    harness.finish().await;
}

#[tokio::test]
async fn an_account_with_another_uid_or_home_is_left_alone_and_told_about() {
    let site = Site::new();
    let harness = panel(&site).await;
    let ids = [made(&harness, "alice").await, made(&harness, "bob").await];
    let uid = "SELECT uid::text FROM hosting_user WHERE name = 'hp_bob'";
    let uid: u32 = rows(&harness, uid).await[0].parse().expect("a uid");
    lose(&site, "alice");
    lose(&site, "bob");
    fs::create_dir_all(site.home("alice")).expect("the home of the other account");
    site.add_account("hp_alice", FIRST_UID + 9, &site.home("alice"));
    site.add_account("hp_bob", uid, &site.path("elsewhere"));
    let others = [site.passwd_line("hp_alice"), site.passwd_line("hp_bob")];

    let deleted = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": ids }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(2));
    let told = [
        "hp_alice true hosting.user.removal_unsure",
        "hp_bob true hosting.user.removal_unsure",
    ];
    eventually("both removals are left to a person", async || {
        rows(&harness, OWED).await == told
    })
    .await;
    let asked = site.lookups("hp_bob");
    let harness = started_again(harness, &site).await;
    eventually("the removals are tried again", async || {
        site.lookups("hp_bob") > asked
    })
    .await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(rows(&harness, OWED).await, told);
    let raised = problems_of(&harness, "hosting.user.removal").await;
    assert_eq!(raised.len(), 2, "{raised:?}");
    for problem in &raised {
        assert_eq!(problem["key"], json!("hosting.user.removal_unsure"));
    }
    assert_eq!(
        [site.passwd_line("hp_alice"), site.passwd_line("hp_bob")],
        others
    );
    assert!(site.home("alice").is_dir());
    assert!(!site.locked("hp_alice") && !site.locked("hp_bob"));
    harness.finish().await;
}

#[tokio::test]
async fn a_start_finishes_the_removals_cut_off_before_it_and_spares_an_account_it_is_not_sure_of() {
    let site = Site::new();
    let harness = panel(&site).await;
    made(&harness, "left").await;
    made(&harness, "unsure").await;
    harness
        .db()
        .execute_unprepared(CUT_OFF)
        .await
        .expect("the rows of two deletions nobody finished");

    let harness = started_again(harness, &site).await;
    eventually("the known account is removed", async || {
        rows(&harness, OWED).await == ["hp_unsure false hosting.user.removal_unsure"]
    })
    .await;
    assert!(site.passwd_line("hp_left").is_none());
    assert!(!site.home("left").exists());
    assert!(site.passwd_line("hp_unsure").is_some());
    assert!(site.home("unsure").is_dir());
    assert!(!site.locked("hp_unsure"));
    let raised = problems_of(&harness, "hosting.user.removal").await;
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert_eq!(raised[0]["key"], json!("hosting.user.removal_unsure"));

    lose(&site, "unsure");
    eventually("an account removed by hand frees the name", async || {
        rows(&harness, OWED).await.is_empty()
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_lock_or_unlock_the_host_refuses_is_told_sent_again_and_keeps_no_other_user_waiting() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = made(&harness, "alice").await;
    let bob = made(&harness, "bob").await;
    for (verb, state, problem) in [
        ("suspend", "suspended", "not_locked"),
        ("resume", "active", "not_unlocked"),
    ] {
        let locked = verb == "suspend";
        site.refuse_usermod("hp_alice", true);
        switch(&harness, verb).await;
        eventually(&format!("{verb} reaches the next user"), async || {
            site.locked("hp_bob") == locked
                && shown(&harness, &bob).await == [json!(state), Value::Null]
        })
        .await;
        assert_eq!(
            shown(&harness, &alice).await,
            [json!(state), json!(problem)]
        );
        assert_eq!(site.locked("hp_alice"), !locked);
        site.refuse_usermod("hp_alice", false);
        eventually(&format!("{verb} is sent again by itself"), async || {
            site.locked("hp_alice") == locked
                && shown(&harness, &alice).await == [json!(state), Value::Null]
        })
        .await;
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_update_sends_the_lock_of_a_suspended_user_once_more() {
    let site = Site::new();
    let harness = panel(&site).await;
    made(&harness, "alice").await;
    made(&harness, "bob").await;
    execute(
        &harness,
        "UPDATE hosting_user SET state = 'suspended' WHERE name = 'hp_alice'",
    )
    .await;
    harness
        .db()
        .execute_unprepared(DOWN_SQL)
        .await
        .expect("the schema of the previous version");
    for table in ["keel_migration_hosting", "keel_migration_hosting_checksum"] {
        execute(
            &harness,
            &format!("DELETE FROM {table} WHERE name LIKE '%{BEHIND}'"),
        )
        .await;
    }

    let harness = started_again(harness, &site).await;
    eventually("the suspended user is locked", async || {
        site.locked("hp_alice")
    })
    .await;
    assert!(
        !site
            .calls()
            .iter()
            .any(|call| call.starts_with("usermod ") && call.ends_with(" hp_bob"))
    );
    harness.finish().await;
}
