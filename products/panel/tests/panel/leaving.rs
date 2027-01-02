use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel_testkit::{Harness, Who, tokio};

use crate::mail_signing::problems_of;
use crate::restored::{lose, started_again};
use crate::support::{Site, create, data, eventually, panel, rows, state_becomes};

const OWED: &str = "SELECT name || ' ' || (uid IS NOT NULL)::text || ' ' || error FROM hosting_user_removal ORDER BY name";
const CUT_OFF: &str = "
INSERT INTO hosting_user_removal (id, name, uid, home, locked, confirmed, error, created_at)
SELECT id, name, CASE WHEN name = 'hp_unsure' THEN NULL ELSE uid END, home, false, true, '', now() FROM hosting_user;
DELETE FROM hosting_user;
";

async fn made(harness: &Harness, name: &str) -> String {
    let id = create(harness, Who::A1, name).await;
    state_becomes(harness, &id, "active").await;
    id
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
