use std::sync::atomic::Ordering;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::db_adopt::{RELEASE, USER_EDIT, USER_RELEASE, adopt, base, refusal, trusted, user};
use crate::db_drops::{opens, turn};
use crate::db_live::{Recorder, Scene, postgres, reasons, server_of};
use crate::db_network::{grant_states, login_named, made, refused, state_of};
use crate::remote::{PASSWORD, count, execute};
use crate::support::{Site, composed, data, eventually, panel, rows, run_job};

const SERVER_DELETE: &str = "hosting.database.server.delete";
const SERVER_FORGET: &str = "hosting.database.server.forget";
const SIZES: &str = "hosting_database.sizes";
const WAITING_NAMES: &str = "SELECT count(*)::text FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND wait_event = 'advisory'";
const STATE: &str = "SELECT state || ' ' || behind::text FROM hosting_database_user";
const HELD: &str =
    "SELECT name FROM hosting_database UNION ALL SELECT name FROM hosting_database_user ORDER BY 1";

async fn role(harness: &Harness, scene: &Scene, name: &str) {
    for sql in [
        format!("CREATE ROLE \"{name}\" LOGIN"),
        format!("GRANT \"{name}\" TO \"{}\" WITH ADMIN OPTION", scene.prefix),
    ] {
        scene.run(harness, &sql).await;
    }
}

fn conflict(key: &str) -> (ErrorCode, String, Option<String>) {
    (
        ErrorCode::Conflict,
        format!("hosting.database.server.error.{key}"),
        None,
    )
}

async fn released(harness: &Harness, function: &str, id: &str) {
    let reply = harness
        .call(Who::Admin, function, json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&reply)["released"], 1);
}

#[tokio::test]
async fn a_login_taken_in_a_later_call_holds_the_databases_taken_before_it() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    trusted(&harness, &scene).await;
    let first = scene.database(&harness, "a", "").await;
    let second = scene.database(&harness, "b", "").await;
    let owner = scene.name("own");
    let alice = user(&harness, Who::A1, "alice").await;
    let server = server_of(&harness, scene.server("later", postgres().port)).await;
    let alone = adopt(&harness, &server, &alice, &[&first], true).await;
    assert_eq!(alone["logins"], json!([]));
    let both = adopt(&harness, &server, &alice, &[&second], true).await;
    assert_eq!(both["logins"], json!([owner]));
    let id = login_named(&harness, &owner).await;
    assert_eq!(
        grant_states(&harness, &id).await,
        ["active truetruetrue", "active truetruetrue"]
    );
    let removed = harness
        .call(
            Who::Reseller,
            "keel.account.delete",
            json!({ "id": harness.fixtures().accounts.a1 }),
        )
        .await;
    let task = data(&removed)["task"]["id"].clone();
    let told = format!("{owner} on {server} stay on their servers and can still sign in");
    eventually("the task names the open login", async || {
        let reply = harness
            .call(Who::Reseller, "task.get", json!({ "id": task }))
            .await;
        data(&reply).to_string().contains(&told)
    })
    .await;
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_name_a_server_refused_to_another_account_and_an_owner_role_with_login_stay_apart() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    trusted(&harness, &scene).await;
    let plain = scene.database(&harness, "a", "").await;
    let shop = scene.name("shop");
    let shop_owner = format!("{shop}_owner");
    role(&harness, &scene, &shop_owner).await;
    scene
        .run(
            &harness,
            &format!("CREATE DATABASE \"{shop}\" OWNER \"{shop_owner}\""),
        )
        .await;
    let alice = user(&harness, Who::A1, "alice").await;
    let bob = user(&harness, Who::Unrelated, "bob").await;
    let server = server_of(&harness, scene.server("apart", postgres().port)).await;
    execute(&harness, &format!("INSERT INTO hosting_database_user (id, account_id, user_id, server_id, name, state, error, on_host, created_at, updated_at) VALUES ('{}', '{}', '{bob}', '{server}', '{}', 'error', 'dbclient.error.exists', false, now(), now())", Id::generate(), harness.fixtures().accounts.unrelated, scene.name("own"))).await;
    let taken = adopt(&harness, &server, &alice, &[&plain, &shop], true).await;
    assert_eq!(taken["adopted"], json!([plain, shop]));
    assert!(
        reasons(&taken, "refusedLogins").contains(&format!("{shop_owner} hidden")),
        "{taken}"
    );
    scene.clean(&harness).await;
    scene
        .run(&harness, &format!("DROP ROLE \"{shop_owner}\""))
        .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_right_goes_once_its_database_or_its_login_is_gone_from_the_server() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    trusted(&harness, &scene).await;
    let dropped = scene.database(&harness, "dropped", "").await;
    let shared = scene.database(&harness, "shared", "").await;
    let kept = scene.database(&harness, "kept", "").await;
    let guest = scene.name("guest");
    role(&harness, &scene, &guest).await;
    scene
        .run(
            &harness,
            &format!("ALTER DATABASE \"{kept}\" OWNER TO \"{guest}\""),
        )
        .await;
    let alice = user(&harness, Who::A1, "alice").await;
    let server = server_of(&harness, scene.server("rights", postgres().port)).await;
    let names = [dropped.as_str(), &shared, &kept];
    let taken = adopt(&harness, &server, &alice, &names, true).await;
    assert_eq!(taken["logins"], json!([guest, scene.name("own")]));
    let id = login_named(&harness, &guest).await;
    let (dropped_id, shared_id, kept_id) = (
        base(&harness, &dropped).await,
        base(&harness, &shared).await,
        base(&harness, &kept).await,
    );
    let rights = async |others: &[&str]| {
        let mut wanted =
            vec![json!({ "database": kept_id, "read": true, "write": true, "change": true })];
        wanted.extend(
            others
                .iter()
                .map(|id| json!({ "database": id, "read": true, "write": false, "change": false })),
        );
        let edited = harness
            .call(Who::A1, USER_EDIT, json!({ "id": id, "rights": wanted }))
            .await;
        data(&edited);
        eventually("the server answered every right", async || {
            let states = grant_states(&harness, &id).await;
            states.len() == others.len() + 1 && states.iter().all(|row| row.starts_with("active"))
        })
        .await;
    };
    rights(&[&dropped_id, &shared_id]).await;

    scene
        .run(
            &harness,
            &format!("DROP DATABASE \"{dropped}\" WITH (FORCE)"),
        )
        .await;
    rights(&[&shared_id]).await;
    released(&harness, RELEASE, &dropped_id).await;

    let renamed = scene.name("renamed");
    scene
        .run(
            &harness,
            &format!("ALTER ROLE \"{guest}\" RENAME TO \"{renamed}\""),
        )
        .await;
    let state = format!("{STATE} WHERE id = '{id}'");
    for verb in ["suspend", "resume"] {
        execute(
            &harness,
            &format!("UPDATE hosting_database_user SET behind = true WHERE id = '{id}'"),
        )
        .await;
        turn(&harness, verb).await;
        eventually("the server knows no such login", async || {
            count(&harness, &state).await == "error false"
        })
        .await;
    }
    let held = harness
        .call(Who::Admin, USER_RELEASE, json!({ "ids": [id] }))
        .await;
    assert_eq!(refused(&held), refusal("user_release_rights", "ids"));
    rights(&[]).await;
    released(&harness, USER_RELEASE, &id).await;
    released(&harness, RELEASE, &shared_id).await;
    scene.clean(&harness).await;
    scene
        .run(&harness, &format!("DROP ROLE \"{renamed}\""))
        .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_refused_unlock_stays_due_until_the_server_takes_it() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    trusted(&harness, &scene).await;
    let a = scene.database(&harness, "a", "").await;
    let owner = scene.name("own");
    let alice = user(&harness, Who::A1, "alice").await;
    let server = server_of(&harness, scene.server("due", postgres().port)).await;
    let taken = adopt(&harness, &server, &alice, &[&a], true).await;
    assert_eq!(taken["logins"], json!([owner]));
    let id = login_named(&harness, &owner).await;
    let state = async |expected: &str| {
        eventually(expected, async || count(&harness, STATE).await == expected).await;
    };
    turn(&harness, "suspend").await;
    state("suspended false").await;
    let service = &scene.prefix;
    scene
        .run(&harness, &format!("ALTER ROLE \"{service}\" NOCREATEROLE"))
        .await;
    turn(&harness, "resume").await;
    state("error true").await;
    let locked = harness
        .call(Who::Admin, USER_RELEASE, json!({ "ids": [id] }))
        .await;
    assert_eq!(refused(&locked), refusal("release_locked", "ids"));
    scene
        .run(&harness, &format!("ALTER ROLE \"{service}\" CREATEROLE"))
        .await;
    run_job(&harness, SIZES).await;
    state("error false").await;
    opens(&harness, &owner, "true").await;
    released(&harness, USER_RELEASE, &id).await;
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_server_that_is_gone_keeps_its_rows_until_it_is_forgotten_by_name() {
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    let scene = Scene::new(&harness).await;
    trusted(&harness, &scene).await;
    let a = scene.database(&harness, "a", "").await;
    let owner = scene.name("own");
    let alice = user(&harness, Who::A1, "alice").await;
    let delete = async |params: Value| harness.call(Who::Admin, SERVER_DELETE, params).await;
    let forget = async |id: &str| {
        harness
            .call(Who::Admin, SERVER_FORGET, json!({ "id": id }))
            .await
    };
    let server = server_of(&harness, scene.server("gone", postgres().port)).await;
    let taken = adopt(&harness, &server, &alice, &[&a], true).await;
    assert_eq!(taken["logins"], json!([owner]));
    let ids = json!({ "ids": [server] });
    assert_eq!(
        refused(&delete(ids.clone()).await),
        conflict("in_use"),
        "it answers"
    );
    execute(
        &harness,
        &format!("UPDATE hosting_database_server SET port = 1 WHERE id = '{server}'"),
    )
    .await;
    turn(&harness, "suspend").await;
    eventually("the lock is still due", async || {
        count(&harness, STATE).await == "suspended true"
    })
    .await;
    for lost in [json!([]), json!([{ "id": server, "seen": "" }])] {
        let forged = delete(json!({ "ids": [server], "lost": lost })).await;
        assert_eq!(
            refused(&forged),
            (
                ErrorCode::Forbidden,
                "hosting.database.server.error.forged".to_owned(),
                None
            ),
            "{lost}"
        );
    }
    assert_eq!(refused(&delete(ids).await), conflict("gone"));
    assert_eq!(rows(&harness, HELD).await, [a.as_str(), &owner]);
    assert_eq!(data(&forget(&server).await)["deleted"], 1);
    assert!(rows(&harness, HELD).await.is_empty());
    let named = format!(
        "SELECT (params_redacted->'forgotten')::text FROM audit_call WHERE function = '{SERVER_FORGET}' AND subject = '{server}' AND status = 'committed' AND params_redacted->'forgotten' IS NOT NULL"
    );
    eventually("the audit names what was forgotten", async || {
        !rows(&harness, &named).await.is_empty()
    })
    .await;
    let forgotten: Value =
        keel::sdk::serde_json::from_str(&count(&harness, &named).await).expect("the audit row");
    assert_eq!(
        forgotten,
        json!({
            "id": server,
            "name": "gone",
            "databases": [a],
            "logins": [owner],
            "rights": [{ "login": owner, "database": a }],
        })
    );

    turn(&harness, "resume").await;
    let server = server_of(&harness, scene.server("moved", postgres().port)).await;
    adopt(&harness, &server, &alice, &[&a], false).await;
    execute(
        &harness,
        &format!("UPDATE hosting_database_server SET identity = 'another' WHERE id = '{server}'"),
    )
    .await;
    assert_eq!(
        refused(&delete(json!({ "ids": [server] })).await),
        conflict("gone"),
        "another identity"
    );
    assert_eq!(data(&forget(&server).await)["deleted"], 1);
    assert!(rows(&harness, HELD).await.is_empty());
    for port in ["port", "1"] {
        let server = server_of(&harness, scene.server("empty", postgres().port)).await;
        execute(
            &harness,
            &format!("UPDATE hosting_database_server SET port = {port} WHERE id = '{server}'"),
        )
        .await;
        let deleted = delete(json!({ "ids": [server] })).await;
        assert_eq!(data(&deleted)["deleted"], 1, "{port}");
    }
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_lost_server_is_forgotten_with_what_the_panel_created_once_no_hook_is_on_its_way() {
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    let scene = Scene::new(&harness).await;
    let taken = scene.database(&harness, "a", "").await;
    let (shop, app) = (scene.name("shop"), scene.name("app"));
    let alice = user(&harness, Who::A1, "alice").await;
    let server = server_of(&harness, scene.server("lost", postgres().port)).await;
    adopt(&harness, &server, &alice, &[&taken], false).await;
    let database = made(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": shop, "server": server }),
    )
    .await;
    state_of(&harness, "hosting_database", &database, "active").await;
    let rights = json!([{ "database": database, "read": true, "write": true, "change": false }]);
    let login = made(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": app, "server": server, "password": PASSWORD, "rights": rights }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;
    let delete = async || {
        harness
            .call(Who::Admin, SERVER_DELETE, json!({ "ids": [server] }))
            .await
    };
    let forget = async || {
        harness
            .call(Who::Admin, SERVER_FORGET, json!({ "id": server }))
            .await
    };
    assert_eq!(refused(&delete().await), conflict("in_use"));
    assert_eq!(refused(&forget().await), conflict("in_use"));

    execute(
        &harness,
        &format!("UPDATE hosting_database_server SET port = 1 WHERE id = '{server}'"),
    )
    .await;
    let told = delete().await;
    assert_eq!(refused(&told), conflict("gone"));
    let params = &told.error().expect("a refusal").params;
    assert_eq!(
        (&params["databases"], &params["logins"]),
        (&json!(2), &json!(1))
    );
    let turned = async |state: &str| {
        let sql = format!("UPDATE hosting_database SET state = '{state}' WHERE id = '{database}'");
        execute(&harness, &sql).await;
    };
    turned("pending").await;
    assert_eq!(refused(&forget().await), conflict("unfinished"));
    turned("active").await;
    let hook = harness.db().begin().await.expect("a transaction");
    hook.execute(Statement::from_string(
        DbBackend::Postgres,
        format!(
            "SELECT pg_advisory_xact_lock(hashtextextended('hosting_database.database:{server}:{shop}', 0))"
        ),
    ))
    .await
    .expect("the hook holds the name");
    let (forgotten, ()) = tokio::join!(forget(), async {
        eventually("the action waits for the hook of the name", async || {
            count(&harness, WAITING_NAMES).await == "1"
        })
        .await;
        assert!(!rows(&harness, HELD).await.is_empty());
        hook.commit().await.expect("the hook ends");
    });
    assert_eq!(data(&forgotten)["deleted"], 1);
    assert!(rows(&harness, HELD).await.is_empty());
    let named = format!(
        "SELECT (params_redacted->'forgotten')::text FROM audit_call WHERE function = '{SERVER_FORGET}' AND subject = '{server}' AND status = 'committed' AND params_redacted->'forgotten' IS NOT NULL"
    );
    eventually("the audit names what was forgotten", async || {
        !rows(&harness, &named).await.is_empty()
    })
    .await;
    let forgotten: Value =
        keel::sdk::serde_json::from_str(&count(&harness, &named).await).expect("the audit row");
    assert_eq!(forgotten["databases"], json!([taken, shop]));
    assert_eq!(forgotten["logins"], json!([app]));
    assert_eq!(
        forgotten["rights"],
        json!([{ "login": app, "database": shop }])
    );
    for sql in [
        format!("DROP DATABASE \"{shop}\" WITH (FORCE)"),
        format!("DROP ROLE \"{app}\""),
        format!("DROP ROLE \"{shop}_owner\""),
    ] {
        scene.run(&harness, &sql).await;
    }
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_server_that_refuses_the_panel_leaves_by_the_action_that_forgets_it() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let taken = scene.database(&harness, "a", "").await;
    let alice = user(&harness, Who::A1, "alice").await;
    let server = server_of(&harness, scene.server("shut", postgres().port)).await;
    adopt(&harness, &server, &alice, &[&taken], false).await;
    let forget = async |who: Who| {
        harness
            .call(who, SERVER_FORGET, json!({ "id": server }))
            .await
    };
    assert_eq!(
        refused(&forget(Who::Reseller).await),
        (ErrorCode::Forbidden, "keel.error.level".to_owned(), None)
    );
    assert_eq!(refused(&forget(Who::Admin).await), conflict("in_use"));
    let password = format!("ALTER ROLE \"{}\" PASSWORD 'another one'", scene.prefix);
    scene.run(&harness, &password).await;
    let params = json!({ "ids": [server] });
    let kept = harness.call(Who::Admin, SERVER_DELETE, params).await;
    assert_eq!(refused(&kept), conflict("gone"));
    assert_eq!(data(&forget(Who::Admin).await)["deleted"], 1);
    assert!(rows(&harness, HELD).await.is_empty());
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_server_that_accepts_and_says_nothing_leaves_only_by_the_action_that_forgets_it() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let taken = scene.database(&harness, "a", "").await;
    let alice = user(&harness, Who::A1, "alice").await;
    let recorder = Recorder::new(postgres().port).await;
    let server = server_of(&harness, scene.server("mute", recorder.port)).await;
    adopt(&harness, &server, &alice, &[&taken], false).await;
    recorder.stalled.store(true, Ordering::SeqCst);
    let kept = harness
        .call(Who::Admin, SERVER_DELETE, json!({ "ids": [server] }))
        .await;
    assert_eq!(refused(&kept), conflict("gone"));
    assert_eq!(rows(&harness, HELD).await, [taken]);
    let forgotten = harness
        .call(Who::Admin, SERVER_FORGET, json!({ "id": server }))
        .await;
    assert_eq!(data(&forgotten)["deleted"], 1);
    assert!(rows(&harness, HELD).await.is_empty());
    scene.clean(&harness).await;
    harness.finish().await;
}
