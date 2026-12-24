use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::support::{
    FIRST_UID, PHP, Site, composed, composed_bare, create, data, eventually, rows, seed_user,
    state_becomes,
};

const TAKEN: &str = "hosting.user.error.exists";
const NO_OWNER: &str = "hosting.database.error.owner";
const PASSWORD: &str = "long enough";

fn as_root(site: &Site) -> bool {
    fs::metadata(site.path("www")).expect("the www root").uid() == 0
}

fn refused(reply: &Reply, field: &str, key: &str) {
    let error = reply.error().expect("the call is refused");
    assert_eq!(error.fields[0].path, field, "{error:?}");
    assert_eq!(error.fields[0].key.as_deref(), Some(key), "{error:?}");
}

async fn made(harness: &Harness, who: Who, function: &str, params: Value) -> String {
    let reply = harness.call(who, function, params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

async fn state_of(harness: &Harness, table: &str, id: &str, state: &str) {
    let sql = format!("SELECT state FROM {table} WHERE id = '{id}'");
    eventually(&format!("{table} {id} in state {state}"), async || {
        rows(harness, &sql).await == [state]
    })
    .await;
}

fn creations(site: &Site) -> Vec<String> {
    site.calls()
        .into_iter()
        .filter(|call| call.starts_with("useradd ") || call.starts_with("groupadd "))
        .collect()
}

#[tokio::test]
async fn a_bare_user_carries_the_typed_name_and_a_home_named_after_it() {
    let site = Site::new();
    let harness = composed_bare(&site).boot().await;
    let reply = harness
        .call(Who::A1, "hosting.user.create", json!({ "name": "alice" }))
        .await;
    assert_eq!(data(&reply)["name"], json!("alice"));
    let id = data(&reply)["id"].as_str().expect("an id").to_owned();
    let home = site.bare_home("alice");
    let groupadd = format!("groupadd --gid {FIRST_UID} alice");
    if as_root(&site) {
        state_becomes(&harness, &id, "active").await;
        assert_eq!(
            rows(
                &harness,
                &format!("SELECT home FROM hosting_user WHERE id = '{id}'")
            )
            .await,
            [home.display().to_string()]
        );
        assert_eq!(
            site.calls(),
            [
                groupadd,
                format!(
                    "useradd --uid {FIRST_UID} --gid {FIRST_UID} --shell /usr/sbin/nologin --home-dir {} --no-create-home alice",
                    home.display()
                ),
            ]
        );
    } else {
        state_becomes(&harness, &id, "error").await;
        assert_eq!(site.calls(), [groupadd, "groupdel alice".to_owned()]);
        assert!(!home.exists());
    }

    let longest = "a".repeat(32);
    let reply = harness
        .call(Who::A1, "hosting.user.create", json!({ "name": longest }))
        .await;
    assert_eq!(data(&reply)["name"], json!(longest));
    let over = harness
        .call(
            Who::A1,
            "hosting.user.create",
            json!({ "name": "a".repeat(33) }),
        )
        .await;
    assert_eq!(
        over.error().expect("the name is too long").code,
        ErrorCode::Validation
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_name_the_host_holds_is_refused_with_its_reason_for_an_administrator_and_as_taken_below()
{
    let site = Site::new();
    let harness = composed_bare(&site).boot().await;
    let a2 = harness.fixtures().accounts.a2;
    site.add_account("bob", 5000, Path::new("/home/bob"));
    site.add_account("dave", FIRST_UID + 5, Path::new("/nonexistent"));
    fs::create_dir(site.path("www/carol")).expect("a directory left in the home root");
    seed_user(&harness, &site, a2, "erin", FIRST_UID + 6, "erin").await;
    let kept = rows(&harness, "SELECT count(*)::text FROM hosting_user").await;

    let cases = [
        ("bob", "hosting.user.error.host"),
        ("dave", "hosting.user.error.host"),
        ("erin", "hosting.user.error.host"),
        ("carol", "hosting.user.error.home"),
        ("postfix", "hosting.user.error.reserved"),
    ];
    for (name, reason) in cases {
        let admin = harness
            .call(Who::Admin, "hosting.user.create", json!({ "name": name }))
            .await;
        refused(&admin, "name", reason);
        for who in [Who::Reseller, Who::A1] {
            let below = harness
                .call(who, "hosting.user.create", json!({ "name": name }))
                .await;
            refused(&below, "name", TAKEN);
            let error = below.error().expect("refused");
            assert!(error.fields[0].params.get("path").is_none(), "{error:?}");
        }
    }
    let home = harness
        .call(
            Who::Admin,
            "hosting.user.create",
            json!({ "name": "carol" }),
        )
        .await;
    assert_eq!(
        home.error().expect("refused").fields[0].params["path"],
        json!(site.bare_home("carol").display().to_string())
    );
    assert_eq!(
        rows(&harness, "SELECT count(*)::text FROM hosting_user").await,
        kept
    );
    assert!(creations(&site).is_empty(), "{:?}", site.calls());
    harness.finish().await;
}

#[tokio::test]
async fn an_account_the_host_already_holds_is_not_taken_by_a_new_bare_user() {
    let site = Site::new();
    let harness = composed_bare(&site).boot().await;
    site.add_account("frank", FIRST_UID + 3, Path::new("/nonexistent"));
    let before = site.passwd_line("frank");
    site.hide_once("passwd", "frank");

    let id = create(&harness, Who::A1, "frank").await;
    state_becomes(&harness, &id, "error").await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT coalesce(error, '') || ' ' || coalesce(uid::text, 'none') || ' ' || coalesce(home, 'none') FROM hosting_user WHERE id = '{id}'")
        )
        .await,
        [format!("{TAKEN} none none")]
    );
    assert_eq!(site.passwd_line("frank"), before);
    assert!(creations(&site).is_empty(), "{:?}", site.calls());
    harness.finish().await;
}

#[tokio::test]
async fn a_bare_database_and_login_belong_to_the_hosting_user_the_caller_names() {
    let site = Site::new();
    let harness = composed_bare(&site).boot().await;
    let (a1, a2) = (
        harness.fixtures().accounts.a1,
        harness.fixtures().accounts.a2,
    );
    let shop = seed_user(&harness, &site, a1, "shop", FIRST_UID, "shop").await;
    let theirs = seed_user(&harness, &site, a2, "bob", FIRST_UID + 1, "bob").await;

    let sole = made(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "wordpress" }),
    )
    .await;
    state_of(&harness, "hosting_database", &sole, "active").await;
    let login = made(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "wp", "owner": "shop", "password": PASSWORD, "databases": [sole] }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;
    assert_eq!(
        rows(
            &harness,
            "SELECT name || ' ' || user_id FROM hosting_database UNION ALL SELECT name || ' ' || user_id FROM hosting_database_user ORDER BY 1"
        )
        .await,
        [format!("wordpress {shop}"), format!("wp {shop}")]
    );
    assert!(site.calls().contains(
        &"CREATE DATABASE `wordpress` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;".to_owned()
    ));

    for owner in [theirs.as_str(), "bob", "nobody"] {
        let foreign = harness
            .call(
                Who::A1,
                "hosting.database.create",
                json!({ "name": "stolen", "owner": owner }),
            )
            .await;
        refused(&foreign, "owner", NO_OWNER);
        let foreign = harness
            .call(
                Who::A1,
                "hosting.database.user.create",
                json!({ "name": "stolen", "owner": owner, "password": PASSWORD }),
            )
            .await;
        refused(&foreign, "owner", NO_OWNER);
    }
    seed_user(&harness, &site, a1, "blog", FIRST_UID + 2, "blog").await;
    let unnamed = harness
        .call(
            Who::A1,
            "hosting.database.create",
            json!({ "name": "second" }),
        )
        .await;
    refused(&unnamed, "owner", NO_OWNER);
    let taken = harness
        .call(
            Who::A2,
            "hosting.database.create",
            json!({ "name": "wordpress", "owner": theirs }),
        )
        .await;
    refused(&taken, "name", "hosting.database.error.exists");
    let long = harness
        .call(
            Who::A1,
            "hosting.database.user.create",
            json!({ "name": "a".repeat(33), "owner": shop, "password": PASSWORD }),
        )
        .await;
    refused(&long, "name", "hosting.database.error.name");

    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, 'hosting.database.max', '1'::jsonb)",
            [a1.to_string().into()],
        ))
        .await
        .expect("the limit of one database");
    let over = harness
        .call(
            Who::Reseller,
            "hosting.database.create",
            json!({ "name": "third", "owner": shop }),
        )
        .await;
    let error = over.error().expect("the owner's account is at its limit");
    assert_eq!(error.code, ErrorCode::LimitExceeded, "{error:?}");
    let elsewhere = made(
        &harness,
        Who::Reseller,
        "hosting.database.create",
        json!({ "name": "third", "owner": theirs }),
    )
    .await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT account_id FROM hosting_database WHERE id = '{elsewhere}'")
        )
        .await,
        [a2.to_string()]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_strict_database_owner_named_beside_the_name_must_be_the_one_the_name_carries() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let alice = create(&harness, Who::A1, "alice").await;
    let bob = create(&harness, Who::A1, "bob").await;
    state_becomes(&harness, &alice, "active").await;
    state_becomes(&harness, &bob, "active").await;
    let mismatch = harness
        .call(
            Who::A1,
            "hosting.database.create",
            json!({ "name": "hp_alice_wp", "owner": bob }),
        )
        .await;
    refused(&mismatch, "owner", "hosting.database.error.owner_name");
    let bare = harness
        .call(
            Who::A1,
            "hosting.database.create",
            json!({ "name": "wordpress", "owner": alice }),
        )
        .await;
    refused(&bare, "name", "hosting.database.error.prefix");
    let id = made(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "hp_alice_wp", "owner": "hp_alice" }),
    )
    .await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT user_id FROM hosting_database WHERE id = '{id}'")
        )
        .await,
        [alice]
    );
    let login = made(
        &harness,
        Who::A1,
        "hosting.ftp.create",
        json!({ "site": made(&harness, Who::A1, "hosting.site.create", json!({ "user": bob, "domain": "strict.example.org" })).await, "name": "upload", "password": PASSWORD }),
    )
    .await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT login FROM hosting_ftp_user WHERE id = '{login}'")
        )
        .await,
        ["hp_upload"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_old_prefixed_user_keeps_working_under_bare_names_and_its_site_runs_in_its_own_pool() {
    let site = Site::new();
    let harness = composed_bare(&site).boot().await;
    let a1 = harness.fixtures().accounts.a1;
    let old = seed_user(
        &harness,
        &site,
        a1,
        "hp_old",
        FIRST_UID + 1,
        "keel-panel-old",
    )
    .await;
    let home = site.home("old");

    let edited = harness
        .call(
            Who::A1,
            "hosting.user.edit",
            json!({ "id": old, "shell": true }),
        )
        .await;
    data(&edited);
    eventually("the shell of hp_old turns to bash", async || {
        site.passwd_line("hp_old")
            .is_some_and(|line| line.ends_with(":/bin/bash"))
    })
    .await;

    let domain = "old.example.org";
    let web = made(
        &harness,
        Who::A1,
        "hosting.site.create",
        json!({ "user": old, "domain": domain, "php": PHP }),
    )
    .await;
    state_of(&harness, "hosting_site", &web, "active").await;
    let pool = fs::read_to_string(site.pool(domain)).expect("the pool of the site");
    assert!(
        pool.starts_with(&format!("[keel-panel-{domain}]\n")),
        "{pool}"
    );
    assert!(pool.contains("\nuser = hp_old\ngroup = hp_old\n"), "{pool}");
    assert!(!pool.contains("[www]"), "{pool}");
    for text in [
        "[www]",
        "user = www-data",
        "group = www-data",
        "listen = /run/php/php8.4-fpm.sock",
    ] {
        let reply = harness
            .call(
                Who::Admin,
                "hosting.site.config.set",
                json!({ "id": web, "pool": text }),
            )
            .await;
        let error = reply.error().expect("the pool keeps its owner");
        assert_eq!(error.fields[0].path, "pool", "{text}: {error:?}");
    }

    let ftp = made(
        &harness,
        Who::A1,
        "hosting.ftp.create",
        json!({ "site": web, "name": "uploads", "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_ftp_user", &ftp, "active").await;
    assert!(site.path("ftp-users/uploads").is_file());
    let database = made(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "olddb", "owner": old }),
    )
    .await;
    state_of(&harness, "hosting_database", &database, "active").await;

    for (function, id) in [
        ("hosting.ftp.delete", &ftp),
        ("hosting.site.delete", &web),
        ("hosting.database.delete", &database),
    ] {
        let reply = harness
            .call(Who::A1, function, json!({ "ids": [id] }))
            .await;
        assert_eq!(data(&reply)["deleted"], json!(1), "{function}");
    }
    let deleted = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": [old] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    eventually("hp_old is removed", async || {
        site.passwd_line("hp_old").is_none()
    })
    .await;
    assert!(
        site.calls().contains(&"userdel hp_old".to_owned()),
        "{:?}",
        site.calls()
    );
    assert!(
        home.is_dir(),
        "the home stays when the agent may not remove it"
    );
    harness.finish().await;
}
