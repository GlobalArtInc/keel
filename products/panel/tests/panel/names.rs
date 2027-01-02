use std::fs;
use std::path::Path;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::{ErrorCode, TaskState};
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::db_drops::gone_from;
use crate::db_remote::answered;
use crate::remote::execute;
use crate::support::{
    FIRST_UID, PATIENCE, PHP, Site, composed, composed_bare, composed_bare_as_self, create, data,
    eventually, rows, seed_user, state_becomes,
};

const TAKEN: &str = "hosting.user.error.exists";
const NO_OWNER: &str = "hosting.database.error.owner";
const PASSWORD: &str = "long enough";
const UNREADY: &str = "hosting.database.error.unready";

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
    let (builder, uid) = composed_bare_as_self(&site);
    let harness = builder.boot().await;
    let name = "a".repeat(32);
    let reply = harness
        .call(Who::A1, "hosting.user.create", json!({ "name": name }))
        .await;
    assert_eq!(data(&reply)["name"], json!(name));
    let id = data(&reply)["id"].as_str().expect("an id").to_owned();
    let home = site.bare_home(&name);
    if let Some(uid) = uid {
        state_becomes(&harness, &id, "active").await;
        assert!(home.is_dir());
        assert_eq!(
            rows(
                &harness,
                &format!("SELECT home || ' ' || uid || ' ' || on_host FROM hosting_user WHERE id = '{id}'")
            )
            .await,
            [format!("{} {uid} true", home.display())]
        );
        assert_eq!(
            site.calls(),
            [
                format!("groupadd --gid {uid} {name}"),
                format!(
                    "useradd --uid {uid} --gid {uid} --shell /usr/sbin/nologin --home-dir {} --no-create-home {name}",
                    home.display()
                ),
            ]
        );
    } else {
        state_becomes(&harness, &id, "error").await;
        assert_eq!(
            site.calls(),
            [
                format!("groupadd --gid {FIRST_UID} {name}"),
                format!("groupdel {name}")
            ]
        );
        assert!(!home.exists());
    }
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
async fn an_account_the_host_already_holds_is_not_taken_by_a_new_user_in_either_mode() {
    for (bare, name) in [(true, "frank"), (false, "hp_frank")] {
        let site = Site::new();
        let harness = if bare {
            composed_bare(&site)
        } else {
            composed(&site)
        }
        .boot()
        .await;
        site.add_account(name, FIRST_UID + 3, Path::new("/nonexistent"));
        let before = site.passwd_line(name);
        if bare {
            site.hide_once("passwd", name);
        }

        let id = create(&harness, Who::A1, "frank").await;
        state_becomes(&harness, &id, "error").await;
        assert_eq!(
            rows(
                &harness,
                &format!("SELECT coalesce(error, '') || ' ' || coalesce(uid::text, 'none') || ' ' || coalesce(home, 'none') || ' ' || coalesce(on_host::text, 'unknown') FROM hosting_user WHERE id = '{id}'")
            )
            .await,
            [format!("{TAKEN} none none false")],
            "bare {bare}"
        );
        let deleted = harness
            .call(Who::A1, "hosting.user.delete", json!({ "ids": [id] }))
            .await;
        assert_eq!(data(&deleted)["deleted"], json!(1));
        assert_eq!(site.passwd_line(name), before);
        assert!(
            site.calls()
                .iter()
                .all(|call| !call.starts_with("user") && !call.starts_with("group")),
            "bare {bare}: {:?}",
            site.calls()
        );
        harness.finish().await;
    }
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
            Who::Admin,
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
    let dropped = harness
        .call(
            Who::A1,
            "hosting.database.delete",
            json!({ "ids": [database] }),
        )
        .await;
    assert_eq!(data(&dropped)["deleted"], json!(1));
    gone_from(&harness, "hosting_database", &database).await;

    for (function, id) in [("hosting.ftp.delete", &ftp), ("hosting.site.delete", &web)] {
        let reply = harness
            .call(Who::A1, function, json!({ "ids": [id] }))
            .await;
        assert_eq!(data(&reply)["deleted"], json!(1), "{function}");
    }
    eventually("the site of the user is gone", async || {
        rows(&harness, "SELECT id FROM hosting_site")
            .await
            .is_empty()
    })
    .await;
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

#[tokio::test]
async fn a_database_left_behind_by_one_client_gives_another_no_right_and_survives_the_refused_row()
{
    let site = Site::new();
    let harness = composed_bare(&site).boot().await;
    let (a1, a2) = (
        harness.fixtures().accounts.a1,
        harness.fixtures().accounts.a2,
    );
    seed_user(&harness, &site, a1, "shop", FIRST_UID, "shop").await;
    let bob = seed_user(&harness, &site, a2, "bob", FIRST_UID + 1, "bob").await;
    let left = made(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "orphan", "owner": "shop" }),
    )
    .await;
    state_of(&harness, "hosting_database", &left, "active").await;
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM hosting_database WHERE id = $1",
            [left.as_str().into()],
        ))
        .await
        .expect("the row goes while the drop never reaches the server");

    site.refuse_mariadb_once("ERROR 1644 (KA002) at line 7: the database orphan exists");
    let refused_row = made(
        &harness,
        Who::A2,
        "hosting.database.create",
        json!({ "name": "orphan", "owner": bob }),
    )
    .await;
    state_of(&harness, "hosting_database", &refused_row, "error").await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT error || ' ' || coalesce(on_host::text, 'unknown') FROM hosting_database WHERE id = '{refused_row}'")
        )
        .await,
        ["hosting.database.error.exists false"]
    );
    let grant = harness
        .call(
            Who::A2,
            "hosting.database.user.create",
            json!({ "name": "lg", "owner": bob, "password": PASSWORD, "databases": [refused_row] }),
        )
        .await;
    refused(&grant, "databases", UNREADY);
    let login = made(
        &harness,
        Who::A2,
        "hosting.database.user.create",
        json!({ "name": "lg", "owner": bob, "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;
    let edit = harness
        .call(
            Who::A2,
            "hosting.database.user.edit",
            json!({ "id": login, "databases": [refused_row] }),
        )
        .await;
    refused(&edit, "databases", UNREADY);
    let deleted = harness
        .call(
            Who::A2,
            "hosting.database.delete",
            json!({ "ids": [refused_row] }),
        )
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    let after = made(
        &harness,
        Who::A2,
        "hosting.database.create",
        json!({ "name": "after", "owner": bob }),
    )
    .await;
    state_of(&harness, "hosting_database", &after, "active").await;
    let reached: Vec<String> = site
        .calls()
        .into_iter()
        .filter(|line| line.contains("`orphan`") && !line.starts_with("CREATE DATABASE"))
        .filter(|line| line.starts_with("GRANT ") || line.starts_with("DROP "))
        .collect();
    assert!(reached.is_empty(), "{reached:#?}");
    harness.finish().await;
}

#[tokio::test]
async fn a_login_made_while_its_database_changes_hands_gets_no_right_on_the_new_one() {
    let site = Site::new();
    let harness = composed_bare(&site).boot().await;
    let (a1, a2) = (
        harness.fixtures().accounts.a1,
        harness.fixtures().accounts.a2,
    );
    seed_user(&harness, &site, a1, "shop", FIRST_UID, "shop").await;
    let bob = seed_user(&harness, &site, a2, "bob", FIRST_UID + 1, "bob").await;
    let first = made(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "shared", "owner": "shop" }),
    )
    .await;
    state_of(&harness, "hosting_database", &first, "active").await;

    site.hold("mariadb");
    let login = made(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "lg", "owner": "shop", "password": PASSWORD, "databases": [first] }),
    )
    .await;
    eventually("the agent makes lg", async || site.held("mariadb")).await;
    let deleted = harness
        .call(
            Who::A1,
            "hosting.database.delete",
            json!({ "ids": [first] }),
        )
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    let shared = json!({ "name": "shared", "owner": bob });
    let early = harness
        .call(Who::A2, "hosting.database.create", shared.clone())
        .await;
    refused(&early, "name", "hosting.database.error.exists");
    site.release("mariadb");

    state_of(&harness, "hosting_database_user", &login, "active").await;
    gone_from(&harness, "hosting_database", &first).await;
    let second = made(&harness, Who::A2, "hosting.database.create", shared).await;
    state_of(&harness, "hosting_database", &second, "active").await;

    let mut mine = Vec::new();
    for name in ["aaa", "again", "zzz"] {
        let id = made(
            &harness,
            Who::A1,
            "hosting.database.create",
            json!({ "name": name, "owner": "shop" }),
        )
        .await;
        state_of(&harness, "hosting_database", &id, "active").await;
        mine.push(id);
    }
    let [aaa, again, zzz] = <[String; 3]>::try_from(mine).expect("three databases");
    site.hold("mariadb");
    data(
        &harness
            .call(
                Who::A1,
                "hosting.database.user.edit",
                json!({ "id": login, "databases": [aaa, again] }),
            )
            .await,
    );
    eventually("the agent grants aaa to lg", async || site.held("mariadb")).await;
    let deleted = harness
        .call(
            Who::A1,
            "hosting.database.delete",
            json!({ "ids": [again] }),
        )
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    site.release("mariadb");
    gone_from(&harness, "hosting_database", &again).await;
    let theirs = made(
        &harness,
        Who::A2,
        "hosting.database.create",
        json!({ "name": "again", "owner": bob }),
    )
    .await;
    state_of(&harness, "hosting_database", &theirs, "active").await;
    data(
        &harness
            .call(
                Who::A1,
                "hosting.database.user.edit",
                json!({ "id": login, "databases": [aaa, zzz] }),
            )
            .await,
    );
    eventually("a later grant reaches the agent", async || {
        site.calls()
            .iter()
            .any(|line| line.starts_with("GRANT SELECT, ") && line.contains("`zzz`"))
    })
    .await;

    let granted: Vec<String> = site
        .calls()
        .into_iter()
        .filter(|line| {
            line.starts_with("GRANT SELECT, ")
                && (line.contains("`shared`") || line.contains("`again`"))
        })
        .collect();
    assert!(granted.is_empty(), "{granted:#?}");
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT state FROM hosting_database_user WHERE id = '{login}'")
        )
        .await,
        ["active"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_drop_of_a_row_never_made_spares_the_database_another_account_made_under_its_name() {
    const HELD: &str = "SELECT count(*)::text FROM pg_locks WHERE locktype = 'advisory' AND granted AND objsubid = 1 AND database = (SELECT oid FROM pg_database WHERE datname = current_database()) AND classid::bigint = (hashtextextended('hosting_database.database:local:orphan', 0) >> 32) & 4294967295 AND objid::bigint = hashtextextended('hosting_database.database:local:orphan', 0) & 4294967295";
    let site = Site::new();
    let harness = composed_bare(&site).boot().await;
    let (a1, a2) = (
        harness.fixtures().accounts.a1,
        harness.fixtures().accounts.a2,
    );
    let shop = seed_user(&harness, &site, a1, "shop", FIRST_UID, "shop").await;
    let bob = seed_user(&harness, &site, a2, "bob", FIRST_UID + 1, "bob").await;
    for name in ["alpha", "zulu"] {
        let id = made(
            &harness,
            Who::A1,
            "hosting.database.create",
            json!({ "name": name, "owner": shop }),
        )
        .await;
        state_of(&harness, "hosting_database", &id, "active").await;
    }
    let never = Id::generate().to_string();
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO hosting_database (id, account_id, user_id, name, state, error, created_at, updated_at) VALUES ($1, $2, $3, 'orphan', 'error', 'host.error.timeout', now(), now())",
            [never.as_str().into(), a1.to_string().into(), shop.as_str().into()],
        ))
        .await
        .expect("a row whose create got no answer");

    site.hold("mariadb");
    let deleted = harness
        .call(Who::Reseller, "keel.account.delete", json!({ "id": a1 }))
        .await;
    data(&deleted);
    eventually("the agent drops alpha", async || site.held("mariadb")).await;
    let theirs = made(
        &harness,
        Who::A2,
        "hosting.database.create",
        json!({ "name": "orphan", "owner": bob }),
    )
    .await;
    eventually(
        "the create of the other account holds the name",
        async || rows(&harness, HELD).await == ["1"],
    )
    .await;
    site.release("mariadb");

    state_of(&harness, "hosting_database", &theirs, "active").await;
    eventually("the drops of the first account end with zulu", async || {
        site.calls()
            .iter()
            .any(|line| line == "DROP DATABASE IF EXISTS `zulu`;")
    })
    .await;
    let dropped: Vec<String> = site
        .calls()
        .into_iter()
        .filter(|line| line.starts_with("DROP ") && line.contains("`orphan`"))
        .collect();
    assert!(dropped.is_empty(), "{dropped:#?}");
    harness.finish().await;
}

#[tokio::test]
async fn a_name_the_agent_never_made_keeps_the_row_only_when_the_panel_saw_it_made() {
    const FOREIGN: &str = "ERROR 1644 (KA001) at line 7: the name orphan is not one the agent made for the product panel";
    const ABSENT: &str = "ERROR 1644 (KA003) at line 7: the name orphan is not on the server";
    for bare in [true, false] {
        let site = Site::new();
        let builder = if bare {
            composed_bare(&site)
        } else {
            composed(&site)
        };
        let harness = builder.boot().await;
        let a1 = harness.fixtures().accounts.a1;
        let shop = seed_user(&harness, &site, a1, "shop", FIRST_UID, "shop").await;
        for (table, function) in [
            ("hosting_database", "hosting.database.delete"),
            ("hosting_database_user", "hosting.database.user.delete"),
        ] {
            let seed = async |on_host: &str| {
                let id = Id::generate().to_string();
                execute(
                    &harness,
                    &format!("INSERT INTO {table} (id, account_id, user_id, name, state, error, on_host, created_at, updated_at) VALUES ('{id}', '{a1}', '{shop}', 'orphan', 'error', 'host.error.timeout', {on_host}, now(), now())"),
                )
                .await;
                id
            };
            let delete = async |id: &str, answer: &str| {
                if bare {
                    site.refuse_mariadb_once(answer);
                }
                let deleted = harness
                    .call(Who::A1, function, json!({ "ids": [id] }))
                    .await;
                assert_eq!(data(&deleted)["deleted"], json!(1), "{table}");
            };
            let never = seed("NULL").await;
            delete(&never, FOREIGN).await;
            gone_from(&harness, table, &never).await;

            let once = seed("true").await;
            delete(&once, FOREIGN).await;
            answered(&harness, table, &once, "error host.error.policy true").await;
            if bare {
                delete(&once, ABSENT).await;
                gone_from(&harness, table, &once).await;
            }
        }
        assert!(
            bare || site.calls().iter().all(|call| !call.contains("orphan")),
            "{:#?}",
            site.calls()
        );
        harness.finish().await;
    }
}

async fn seed_unmade(
    harness: &Harness,
    account: Id,
    owner: &str,
    (state, on_host): (&str, Option<bool>),
) -> [String; 3] {
    let ids = [(); 3].map(|()| Id::generate().to_string());
    let account = account.to_string();
    for (sql, id, owner) in [
        (
            "INSERT INTO hosting_user (id, account_id, name, shell, state, on_host, created_at, updated_at) VALUES ($1, $2, 'hp_ghost', false, $3, $4, now(), now())",
            &ids[0],
            None,
        ),
        (
            "INSERT INTO hosting_database (id, account_id, user_id, name, state, on_host, created_at, updated_at) VALUES ($1, $2, $5, 'hp_ghost_db', $3, $4, now(), now())",
            &ids[1],
            Some(owner),
        ),
        (
            "INSERT INTO hosting_database_user (id, account_id, user_id, name, state, on_host, created_at, updated_at) VALUES ($1, $2, $5, 'hp_ghost_lg', $3, $4, now(), now())",
            &ids[2],
            Some(owner),
        ),
    ] {
        let mut values = vec![
            id.as_str().into(),
            account.as_str().into(),
            state.into(),
            on_host.into(),
        ];
        values.extend(owner.map(Into::into));
        harness
            .db()
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                sql,
                values,
            ))
            .await
            .expect("a row the agent did not make");
    }
    ids
}

async fn account_task(harness: &Harness, verb: &str, account: Id) {
    let reply = harness
        .call(
            Who::Reseller,
            &format!("keel.account.{verb}"),
            json!({ "id": account }),
        )
        .await;
    let Some(task) = data(&reply)["task"]["id"].as_str() else {
        assert_eq!(data(&reply)["changed"], json!(true), "{verb}");
        return;
    };
    let task: Id = task.parse().expect("a ulid");
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    let state = tokio::time::timeout(PATIENCE, drain.wait(task))
        .await
        .expect("the job ends in time")
        .expect("the state is read");
    assert_eq!(state, TaskState::Done, "{verb}");
}

#[tokio::test]
async fn a_row_the_host_refused_or_left_pending_sends_nothing_to_the_agent_in_either_mode() {
    for (bare, unmade) in [
        (false, ("error", Some(false))),
        (true, ("error", Some(false))),
        (false, ("pending", None)),
        (true, ("pending", None)),
    ] {
        let site = Site::new();
        let builder = if bare {
            composed_bare(&site)
        } else {
            composed(&site)
        };
        let harness = builder.boot().await;
        let a2 = harness.fixtures().accounts.a2;
        let keep = seed_user(
            &harness,
            &site,
            a2,
            "hp_keep",
            FIRST_UID + 1,
            "keel-panel-keep",
        )
        .await;
        site.add_account("hp_ghost", FIRST_UID + 2, Path::new("/nonexistent"));
        let [ghost, ghost_db, ghost_lg] = seed_unmade(&harness, a2, &keep, unmade).await;

        let refusals = [
            (
                "hosting.database.user.create",
                json!({ "name": "hp_keep_x", "owner": keep, "password": PASSWORD, "databases": [ghost_db] }),
                "databases",
                UNREADY,
            ),
            (
                "hosting.database.create",
                json!({ "name": "hp_ghost_new", "owner": ghost }),
                "owner",
                "hosting.database.error.owner_unready",
            ),
            (
                "hosting.site.create",
                json!({ "user": ghost, "domain": "ghost.example.org" }),
                "user",
                "hosting.site.error.user_pending",
            ),
            (
                "hosting.file.list",
                json!({ "user": ghost }),
                "user",
                "hosting.file.error.homeless",
            ),
        ];
        for (function, params, field, key) in refusals {
            let reply = harness.call(Who::A2, function, params).await;
            refused(&reply, field, key);
        }
        data(
            &harness
                .call(
                    Who::Admin,
                    "hosting.user.edit",
                    json!({ "id": ghost, "shell": true }),
                )
                .await,
        );
        for (function, id) in [
            ("hosting.database.user.delete", &ghost_lg),
            ("hosting.database.delete", &ghost_db),
            ("hosting.user.delete", &ghost),
        ] {
            let reply = harness
                .call(Who::A2, function, json!({ "ids": [id] }))
                .await;
            assert_eq!(data(&reply)["deleted"], json!(1), "{function}");
        }

        seed_unmade(&harness, a2, &keep, unmade).await;
        for verb in ["suspend", "resume", "delete"] {
            account_task(&harness, verb, a2).await;
        }
        eventually("the usable user of the account is removed", async || {
            site.passwd_line("hp_keep").is_none()
        })
        .await;
        assert!(
            rows(&harness, "SELECT name FROM hosting_user UNION ALL SELECT name FROM hosting_database UNION ALL SELECT name FROM hosting_database_user")
                .await
                .is_empty()
        );
        let reached: Vec<String> = site
            .calls()
            .into_iter()
            .filter(|line| line.contains("hp_ghost"))
            .collect();
        assert!(reached.is_empty(), "bare {bare} {unmade:?}: {reached:#?}");
        assert!(site.passwd_line("hp_ghost").is_some());
        harness.finish().await;
    }
}

#[tokio::test]
async fn a_failure_of_the_agent_reaches_an_administrator_alone_and_a_row_keeps_only_a_key() {
    let site = Site::new();
    let harness = composed_bare(&site).boot().await;
    site.break_check("getent", true);
    for who in [Who::Reseller, Who::A1] {
        let reply = harness
            .call(who, "hosting.user.create", json!({ "name": "gina" }))
            .await;
        let error = reply.error().expect("the check fails");
        assert_eq!(error.key, "keel.error.unavailable", "{error:?}");
        assert!(
            error.params.is_empty() && error.fields.is_empty(),
            "{error:?}"
        );
    }
    let admin = harness
        .call(Who::Admin, "hosting.user.create", json!({ "name": "gina" }))
        .await;
    let error = admin.error().expect("the check fails");
    assert!(error.key.starts_with("host.error."), "{error:?}");
    assert!(error.params.contains_key("detail"), "{error:?}");
    assert_eq!(
        rows(&harness, "SELECT count(*)::text FROM hosting_user").await,
        ["0"]
    );
    harness.finish().await;

    let site = Site::new();
    let harness = composed(&site).boot().await;
    site.break_check("getent", true);
    let id = create(&harness, Who::A1, "gina").await;
    state_becomes(&harness, &id, "error").await;
    let stored = rows(
        &harness,
        &format!("SELECT error || ' ' || coalesce(on_host::text, 'unknown') FROM hosting_user WHERE id = '{id}'"),
    )
    .await;
    let (key, on_host) = stored[0].split_once(' ').expect("an error and a state");
    assert!(
        key.starts_with("host.error.") && !key.contains('/'),
        "{stored:?}"
    );
    assert_eq!(on_host, "unknown");
    harness.finish().await;
}

#[tokio::test]
async fn a_row_deleted_while_the_agent_makes_it_is_undone_only_when_the_agent_made_it() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let a1 = harness.fixtures().accounts.a1;
    let keep = seed_user(
        &harness,
        &site,
        a1,
        "hp_keep",
        FIRST_UID + 1,
        "keel-panel-keep",
    )
    .await;
    site.add_account("hp_left", FIRST_UID + 2, Path::new("/nonexistent"));
    let taken = |name: &str| format!("ERROR 1644 (KA002) at line 7: {name} exists");
    let cases = [
        (
            "getent",
            None,
            "hosting.user",
            json!({ "name": "left" }),
            "hp_left",
            None,
        ),
        (
            "getent",
            None,
            "hosting.user",
            json!({ "name": "made" }),
            "hp_made",
            Some("userdel"),
        ),
        (
            "mariadb",
            Some(taken("hp_keep_dbleft")),
            "hosting.database",
            json!({ "name": "hp_keep_dbleft", "owner": keep }),
            "hp_keep_dbleft",
            None,
        ),
        (
            "mariadb",
            None,
            "hosting.database",
            json!({ "name": "hp_keep_dbmade", "owner": keep }),
            "hp_keep_dbmade",
            Some("DROP DATABASE IF EXISTS `hp_keep_dbmade`;"),
        ),
        (
            "mariadb",
            Some(taken("hp_keep_lgleft")),
            "hosting.database.user",
            json!({ "name": "hp_keep_lgleft", "owner": keep, "password": PASSWORD }),
            "hp_keep_lgleft",
            None,
        ),
        (
            "mariadb",
            None,
            "hosting.database.user",
            json!({ "name": "hp_keep_lgmade", "owner": keep, "password": PASSWORD }),
            "hp_keep_lgmade",
            Some("DROP USER IF EXISTS 'hp_keep_lgmade'@'localhost';"),
        ),
    ];
    for (step, (tool, refusal, functions, params, name, undone)) in cases.into_iter().enumerate() {
        site.hold(tool);
        if let Some(answer) = &refusal {
            site.refuse_mariadb_once(answer);
        }
        let id = made(&harness, Who::A1, &format!("{functions}.create"), params).await;
        eventually(&format!("the agent holds {name}"), async || site.held(tool)).await;
        let deleted = harness
            .call(
                Who::A1,
                &format!("{functions}.delete"),
                json!({ "ids": [id] }),
            )
            .await;
        assert_eq!(data(&deleted)["deleted"], json!(1), "{name}");
        site.release(tool);
        eventually(&format!("the agent answers for {name}"), async || {
            !site.held(tool)
        })
        .await;
        let dropped = |site: &Site| {
            site.calls().into_iter().any(|line| {
                (line.starts_with("userdel") || line.starts_with("DROP ")) && line.contains(name)
            })
        };
        match undone {
            Some(line) => {
                eventually(&format!("{name} is undone"), async || {
                    site.calls()
                        .iter()
                        .any(|call| call.starts_with(line) && call.contains(name))
                })
                .await;
            }
            None => {
                let mark = made(
                    &harness,
                    Who::A1,
                    "hosting.database.create",
                    json!({ "name": format!("hp_keep_mark{step}"), "owner": keep }),
                )
                .await;
                state_of(&harness, "hosting_database", &mark, "active").await;
                assert!(!dropped(&site), "{name}: {:#?}", site.calls());
            }
        }
    }
    assert!(site.passwd_line("hp_left").is_some());
    assert!(site.passwd_line("hp_made").is_none());
    assert_eq!(
        rows(&harness, "SELECT name FROM hosting_user ORDER BY name").await,
        ["hp_keep"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_agent_is_asked_once_per_request_and_never_while_a_row_is_locked() {
    let site = Site::new();
    let harness = composed_bare(&site).boot().await;
    let settled = |id: &str| format!("SELECT state FROM hosting_user WHERE id = '{id}'");
    let single = create(&harness, Who::A1, "single").await;
    eventually("single is made or refused", async || {
        rows(&harness, &settled(&single)).await != ["pending"]
    })
    .await;
    let provisioned = harness
        .call(
            Who::Admin,
            "hosting.user.provision",
            json!({ "login": "nested", "password": "kV7r-p2Qx-9mTz-LwE4" }),
        )
        .await;
    let nested = data(&provisioned)["id"].as_str().expect("an id").to_owned();
    eventually("nested is made or refused", async || {
        rows(&harness, &settled(&nested)).await != ["pending"]
    })
    .await;
    assert!(site.lookups("single") > 0);
    assert_eq!(site.lookups("nested"), site.lookups("single"));

    let a2 = harness.fixtures().accounts.a2;
    site.hold("getent");
    let (late, taken) = tokio::join!(
        harness.call(
            Who::Admin,
            "hosting.user.provision",
            json!({ "login": "later", "password": "kV7r-p2Qx-9mTz-LwE4" }),
        ),
        async {
            eventually("the agent is asked about later", async || {
                site.held("getent")
            })
            .await;
            let taken = tokio::time::timeout(
                Duration::from_secs(5),
                harness.call(
                    Who::Admin,
                    "keel.principal.create",
                    json!({ "login": "later", "level": "user", "account": a2 }),
                ),
            )
            .await;
            site.release("getent");
            taken
        }
    );
    let taken =
        taken.expect("no transaction of the provision holds the login while the agent is asked");
    assert!(taken.data().is_some(), "{:?}", taken.error());
    refused(&late, "login", "keel.principal.error.login_exists");

    site.add_account("rex", FIRST_UID + 4, Path::new("/nonexistent"));
    site.hide_once("passwd", "rex");
    let rex = create(&harness, Who::A1, "rex").await;
    state_becomes(&harness, &rex, "error").await;
    for file in ["passwd", "group"] {
        let kept: String = fs::read_to_string(site.path(file))
            .expect("the account file")
            .lines()
            .filter(|line| !line.starts_with("rex:"))
            .map(|line| format!("{line}\n"))
            .collect();
        fs::write(site.path(file), kept).expect("the account file is written");
    }
    site.hold("getent");
    let (retried, edited) = tokio::join!(
        harness.call(Who::A1, "hosting.user.repair", json!({ "id": rex })),
        async {
            eventually("the agent is asked about rex", async || site.held("getent")).await;
            let edited = tokio::time::timeout(
                Duration::from_secs(5),
                harness.call(
                    Who::A1,
                    "hosting.user.edit",
                    json!({ "id": rex, "fullName": "Rex" }),
                ),
            )
            .await;
            site.release("getent");
            edited
        }
    );
    let edited = edited.expect("the row is not locked while the agent is asked");
    assert_eq!(data(&edited)["fullName"], json!("Rex"));
    assert_eq!(data(&retried)["state"], json!("pending"));
    eventually("rex is made or refused again", async || {
        rows(&harness, &settled(&rex)).await != ["pending"]
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_policy_refusal_of_the_agent_keeps_its_key_for_an_administrator_and_reads_as_taken_below()
{
    let site = Site::new();
    let harness = composed_bare(&site).boot().await;
    let full: String = (FIRST_UID..=FIRST_UID + 9)
        .map(|gid| format!("taken{gid}:x:{gid}:\n"))
        .collect();
    let mut group = fs::read_to_string(site.path("group")).expect("the group file");
    group.push_str(&full);
    fs::write(site.path("group"), group).expect("the group file is written");
    let id = create(&harness, Who::A1, "full").await;
    state_becomes(&harness, &id, "error").await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT error || ' ' || coalesce(on_host::text, 'unknown') FROM hosting_user WHERE id = '{id}'")
        )
        .await,
        ["host.error.policy false"]
    );
    for (who, error, problem) in [
        (Who::Admin, "host.error.policy", "policy"),
        (Who::Reseller, TAKEN, "exists"),
        (Who::A1, TAKEN, "exists"),
    ] {
        let listed = harness
            .call(who, "hosting.user.list", json!({ "search": "full" }))
            .await;
        assert_eq!(data(&listed)["data"][0]["error"], json!(error), "{who}");
        assert_eq!(data(&listed)["data"][0]["problem"], json!(problem), "{who}");
        let got = harness
            .call(who, "hosting.user.get", json!({ "id": id }))
            .await;
        assert_eq!(data(&got)["error"], json!(error), "{who}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_user_left_pending_by_a_stopped_panel_is_in_error_at_the_next_start() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let a1 = harness.fixtures().accounts.a1;
    let id = Id::generate().to_string();
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO hosting_user (id, account_id, name, shell, state, created_at, updated_at) VALUES ($1, $2, 'hp_cut', false, 'pending', now(), now())",
            [id.as_str().into(), a1.to_string().into()],
        ))
        .await
        .expect("a row left pending");
    let database = harness.stop().await;
    let harness = composed(&site).database(database).boot().await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT state || ' ' || error || ' ' || coalesce(on_host::text, 'unknown') FROM hosting_user WHERE id = '{id}'")
        )
        .await,
        ["error hosting.user.error.interrupted unknown"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_shell_changed_while_the_account_is_made_reaches_the_host() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    site.hold("getent");
    let id = create(&harness, Who::A1, "shelly").await;
    eventually("the agent makes shelly", async || site.held("getent")).await;
    let edited = harness
        .call(
            Who::Admin,
            "hosting.user.edit",
            json!({ "id": id, "shell": true }),
        )
        .await;
    assert_eq!(data(&edited)["shell"], json!(true));
    site.release("getent");
    state_becomes(&harness, &id, "active").await;
    eventually("the late shell reaches the host", async || {
        site.passwd_line("hp_shelly")
            .is_some_and(|line| line.ends_with(":/bin/bash"))
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_late_removal_of_a_deleted_user_leaves_the_account_another_user_made_under_its_name() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let a1 = harness.fixtures().accounts.a1;
    let id = Id::generate().to_string();
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO hosting_user (id, account_id, name, shell, state, error, created_at, updated_at) VALUES ($1, $2, 'hp_dup', false, 'error', 'hosting.user.error.interrupted', now(), now())",
            [id.as_str().into(), a1.to_string().into()],
        ))
        .await
        .expect("a row whose answer was lost");
    site.break_check("getent", true);
    let deleted = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    eventually(
        "the removal fails once and waits to try again",
        async || site.lookups("hp_dup") > 0,
    )
    .await;
    site.break_check("getent", false);
    let other = create(&harness, Who::A2, "dup").await;
    state_becomes(&harness, &other, "active").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let uid = rows(
        &harness,
        &format!("SELECT uid::text FROM hosting_user WHERE id = '{other}'"),
    )
    .await;
    let line = site
        .passwd_line("hp_dup")
        .expect("the account of the new user");
    assert_eq!(line.split(':').nth(2), Some(uid[0].as_str()), "{line}");
    harness.finish().await;
}
