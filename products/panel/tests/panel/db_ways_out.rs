use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::db_adopt::{RELEASE, USER_EDIT, USER_RELEASE, adopt, base, refusal, trusted, user};
use crate::db_drops::{opens, turn};
use crate::db_live::{Scene, postgres, reasons, server_of};
use crate::db_network::{grant_states, login_named, refused};
use crate::remote::{count, execute};
use crate::support::{Site, composed, data, eventually, panel, rows, run_job};

const SERVER_DELETE: &str = "hosting.database.server.delete";
const SIZES: &str = "hosting_database.sizes";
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
async fn a_server_that_is_gone_is_deleted_with_what_was_taken_over_there() {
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
    let in_use = (
        ErrorCode::Conflict,
        "hosting.database.server.error.in_use".to_owned(),
        None,
    );

    let server = server_of(&harness, scene.server("gone", postgres().port)).await;
    let taken = adopt(&harness, &server, &alice, &[&a], true).await;
    assert_eq!(taken["logins"], json!([owner]));
    let ids = json!({ "ids": [server] });
    assert_eq!(refused(&delete(ids.clone()).await), in_use, "it answers");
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
    let made = Id::generate();
    execute(&harness, &format!("INSERT INTO hosting_database (id, account_id, user_id, server_id, name, state, created_at, updated_at) VALUES ('{made}', '{}', '{alice}', '{server}', 'made', 'error', now(), now())", harness.fixtures().accounts.a1)).await;
    assert_eq!(refused(&delete(ids.clone()).await), in_use, "a made row");
    execute(
        &harness,
        &format!("DELETE FROM hosting_database WHERE id = '{made}'"),
    )
    .await;
    let forged = delete(json!({ "ids": [server], "silent": [] })).await;
    assert_eq!(
        refused(&forged).1,
        "hosting.database.server.error.forged".to_owned()
    );
    assert_eq!(data(&delete(ids).await)["deleted"], 1);
    assert!(rows(&harness, HELD).await.is_empty());
    let named = format!(
        "SELECT (params_redacted->'forgotten')::text FROM audit_call WHERE function = '{SERVER_DELETE}' AND subject = '{server}' AND status = 'committed'"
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
        data(&delete(json!({ "ids": [server] })).await)["deleted"],
        1
    );
    assert!(rows(&harness, HELD).await.is_empty());
    scene.clean(&harness).await;
    harness.finish().await;
}
