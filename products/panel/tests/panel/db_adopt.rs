use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::db_drops::{LOGINS, login, opens, turn};
use crate::db_live::{Recorder, Scene, postgres, reasons, server_of};
use crate::db_network::{grant_states, login_named, made, refused, state_of};
use crate::remote::{
    PASSWORD, WAITING_ROWS, can_log_in, clean, count, execute, on_postgres, settled,
};
use crate::support::{
    Site, composed, create, data, eventually, panel, rows, run_job, state_becomes,
};

const ADOPT: &str = "hosting.database.adopt";
pub(crate) const RELEASE: &str = "hosting.database.release";
pub(crate) const USER_RELEASE: &str = "hosting.database.user.release";
const USER_CREATE: &str = "hosting.database.user.create";
pub(crate) const USER_EDIT: &str = "hosting.database.user.edit";
const USER_APPLY: &str = "hosting.database.user.apply";
const OPTIONS: &str = "hosting.database.options";
const UNASSIGNED: &str = "hosting.database.unassigned.list";
const SIZES: &str = "hosting_database.sizes";
const NAMES: &str = "SELECT name FROM hosting_database_user";

pub(crate) async fn user(harness: &Harness, who: Who, name: &str) -> String {
    let id = create(harness, who, name).await;
    state_becomes(harness, &id, "active").await;
    id
}

pub(crate) async fn adopt(
    harness: &Harness,
    server: &str,
    owner: &str,
    names: &[&str],
    own: bool,
) -> Value {
    let params = json!({ "server": server, "names": names, "owner": owner, "logins": own });
    data(&harness.call(Who::Admin, ADOPT, params).await).clone()
}

pub(crate) async fn base(harness: &Harness, name: &str) -> String {
    count(
        harness,
        &format!("SELECT id FROM hosting_database WHERE name = '{name}'"),
    )
    .await
}

pub(crate) fn refusal(key: &str, field: &str) -> (ErrorCode, String, Option<String>) {
    (
        ErrorCode::Validation,
        format!("hosting.database.error.{key}"),
        Some(field.to_owned()),
    )
}

pub(crate) async fn trusted(harness: &Harness, scene: &Scene) {
    let sql = format!(
        "GRANT \"{}\" TO \"{}\" WITH ADMIN OPTION",
        scene.name("own"),
        scene.prefix
    );
    scene.run(harness, &sql).await;
}

#[tokio::test]
async fn an_owner_login_is_taken_over_only_with_every_database_it_reaches() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    trusted(&harness, &scene).await;
    let a = scene.database(&harness, "a", "").await;
    let b = scene.database(&harness, "b", "").await;
    let c = scene.database(&harness, "c", "").await;
    let owner = scene.name("own");
    let alice = user(&harness, Who::A1, "alice").await;
    let bob = user(&harness, Who::Unrelated, "bob").await;
    let server = server_of(&harness, scene.server("reach", postgres().port)).await;
    let role = format!(
        "SELECT md5(r::text || coalesce(r.rolpassword, '')) FROM pg_authid r WHERE rolname = '{owner}'"
    );
    let before = rows(&harness, &role).await;

    adopt(&harness, &server, &bob, &[&b], false).await;
    let shared = adopt(&harness, &server, &alice, &[&a], true).await;
    assert_eq!(shared["adopted"], json!([]));
    assert_eq!(reasons(&shared, "refused"), [format!("{a} owner_foreign")]);
    assert_eq!(
        shared["notices"],
        json!([format!(
            "{a} was not taken over: Its owner on the server, {owner}, also gives access to databases of another account"
        )])
    );
    data(
        &harness
            .call(
                Who::Admin,
                RELEASE,
                json!({ "ids": [base(&harness, &b).await] }),
            )
            .await,
    );
    let mine = adopt(&harness, &server, &alice, &[&a], true).await;
    assert_eq!(mine["adopted"], json!([a]));
    assert_eq!(
        reasons(&mine, "refusedLogins"),
        [format!("{owner} other_database")]
    );
    assert_eq!(mine["refusedLogins"][0]["params"]["database"], json!(b));
    assert_eq!(
        mine["notices"],
        json!([format!(
            "The login {owner} was not taken over: It also owns the database {b}, which does not belong to this account, and could read it"
        )])
    );
    execute(&harness, &format!("INSERT INTO hosting_database (id, account_id, user_id, server_id, name, state, on_host, created_at, updated_at) VALUES ('{}', '{}', '{alice}', '{server}', '{c}', 'error', false, now(), now())", Id::generate(), harness.fixtures().accounts.a1)).await;
    let claimed = adopt(&harness, &server, &alice, &[&b], true).await;
    assert_eq!(claimed["refusedLogins"][0]["params"]["database"], json!(c));
    assert!(rows(&harness, NAMES).await.is_empty());
    assert_eq!(rows(&harness, &role).await, before, "the role is untouched");

    execute(
        &harness,
        &format!("DELETE FROM hosting_database WHERE name = '{c}'"),
    )
    .await;
    let whole = adopt(&harness, &server, &alice, &[&c], true).await;
    assert_eq!(whole["logins"], json!([owner]), "{whole}");
    let id = login_named(&harness, &owner).await;
    data(
        &harness
            .call(Who::Admin, USER_RELEASE, json!({ "ids": [id] }))
            .await,
    );
    let late = scene.database(&harness, "late", "").await;
    let theirs = adopt(&harness, &server, &bob, &[&late], false).await;
    assert_eq!(theirs["adopted"], json!([]));
    assert_eq!(
        reasons(&theirs, "refused"),
        [format!("{late} owner_foreign")]
    );
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_login_the_panel_cannot_lock_stays_out_and_a_locked_one_is_not_released() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let scene = Scene::new(&harness).await;
    let names = [
        scene.database(&harness, "a", "").await,
        scene.database(&harness, "b", "").await,
        scene.database(&harness, "c", "").await,
    ];
    let (owner, group) = (scene.name("own"), scene.name("group"));
    let alice = user(&harness, Who::A1, "alice").await;
    let server = server_of(&harness, scene.server("lock", postgres().port)).await;
    let bound = count(
        &harness,
        "SELECT (current_setting('server_version_num')::int >= 160000)::text",
    )
    .await;
    scene
        .run(
            &harness,
            &format!("GRANT \"{owner}\" TO \"{}\"", scene.prefix),
        )
        .await;
    if bound == "true" {
        let plain = adopt(&harness, &server, &alice, &[&names[0]], true).await;
        assert_eq!(
            plain["refusedLogins"],
            json!([{
                "name": owner,
                "reason": "hosting.database.adopt.reason.unalterable",
                "params": { "owner": owner, "login": scene.prefix },
            }])
        );
        let line = plain["notices"][0]
            .as_str()
            .expect("a line about the login");
        assert!(
            line.starts_with(&format!(
                "The login {owner} was not taken over: The login of the panel may not lock it"
            )) && line.contains(&format!(
                "GRANT \"{owner}\" TO \"{}\" WITH ADMIN OPTION",
                scene.prefix
            )) && !line.contains('{'),
            "{line}"
        );
    }
    trusted(&harness, &scene).await;
    scene
        .run(
            &harness,
            &format!("CREATE ROLE \"{group}\"; GRANT \"{group}\" TO \"{owner}\""),
        )
        .await;
    let member = adopt(&harness, &server, &alice, &[&names[0], &names[1]], true).await;
    assert_eq!(
        reasons(&member, "refusedLogins"),
        [format!("{owner} member")]
    );
    scene.run(&harness, &format!("DROP ROLE \"{group}\"")).await;
    let taken = adopt(&harness, &server, &alice, &[&names[2]], true).await;
    assert_eq!(taken["logins"], json!([owner]), "{taken}");

    let id = login_named(&harness, &owner).await;
    let release = async || {
        harness
            .call(Who::Admin, USER_RELEASE, json!({ "ids": [id] }))
            .await
    };
    let locked = refusal("release_locked", "ids");
    data(
        &harness
            .call(Who::Reseller, "keel.account.suspend", json!({ "id": a1 }))
            .await,
    );
    eventually("the server locks the login", async || {
        can_log_in(&harness, &owner).await == "false"
    })
    .await;
    assert_eq!(refused(&release().await), locked);
    let set = async |sql: &str| execute(&harness, sql).await;
    set("UPDATE hosting_database_user SET state = 'active', behind = false").await;
    assert_eq!(refused(&release().await), locked, "the account is out");
    data(
        &harness
            .call(Who::Reseller, "keel.account.resume", json!({ "id": a1 }))
            .await,
    );
    eventually("the server unlocks the login", async || {
        can_log_in(&harness, &owner).await == "true"
            && rows(&harness, "SELECT behind::text FROM hosting_database_user").await == ["false"]
    })
    .await;
    set("UPDATE hosting_database_user SET behind = true").await;
    assert_eq!(refused(&release().await), locked, "a lock is on its way");
    set("UPDATE hosting_database_user SET behind = false").await;
    assert_eq!(data(&release().await)["released"], 1);
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_removal_of_an_account_names_the_logins_it_leaves_locked() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let scene = Scene::new(&harness).await;
    trusted(&harness, &scene).await;
    let a = scene.database(&harness, "a", "").await;
    let owner = scene.name("own");
    let alice = user(&harness, Who::A1, "alice").await;
    let server = server_of(&harness, scene.server("gone", postgres().port)).await;
    let taken = adopt(&harness, &server, &alice, &[&a], true).await;
    assert_eq!(taken["logins"], json!([owner]), "{taken}");
    data(
        &harness
            .call(Who::Reseller, "keel.account.suspend", json!({ "id": a1 }))
            .await,
    );
    eventually("the lock is confirmed", async || {
        rows(
            &harness,
            "SELECT state || ' ' || behind::text FROM hosting_database_user",
        )
        .await
            == ["suspended false"]
    })
    .await;
    let removed = harness
        .call(Who::Reseller, "keel.account.delete", json!({ "id": a1 }))
        .await;
    let task = data(&removed)["task"]["id"].clone();
    let told = format!("{owner} on {server} stay on their servers locked");
    eventually("the task names the locked login", async || {
        let reply = harness
            .call(Who::Reseller, "task.get", json!({ "id": task }))
            .await;
        data(&reply).to_string().contains(&told)
    })
    .await;
    assert!(rows(&harness, NAMES).await.is_empty());
    assert_eq!(can_log_in(&harness, &owner).await, "false");
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_database_is_released_only_without_rights_of_logins_the_panel_made() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    trusted(&harness, &scene).await;
    let a = scene.database(&harness, "a", "").await;
    let app = scene.name("app");
    let alice = user(&harness, Who::A1, "alice").await;
    let server = server_of(&harness, scene.server("rights", postgres().port)).await;
    adopt(&harness, &server, &alice, &[&a], false).await;
    let database = base(&harness, &a).await;
    let id = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": app, "server": server, "password": PASSWORD }),
    )
    .await;
    state_of(&harness, LOGINS, &id, "active").await;
    let release = async || {
        harness
            .call(Who::Admin, RELEASE, json!({ "ids": [database] }))
            .await
    };

    let tx = harness.db().begin().await.expect("a transaction");
    for sql in [
        format!("SELECT id FROM hosting_database WHERE id = '{database}' FOR SHARE"),
        format!(
            "INSERT INTO hosting_database_grant (database_user_id, database_id, can_read, state) VALUES ('{id}', '{database}', true, 'error')"
        ),
    ] {
        tx.execute(Statement::from_string(DbBackend::Postgres, sql))
            .await
            .expect("a right given at that moment");
    }
    let (raced, ()) = tokio::join!(release(), async {
        eventually("the release waits for the row", async || {
            count(&harness, WAITING_ROWS).await == "1"
        })
        .await;
        tx.commit().await.expect("the right is stored");
    });
    assert_eq!(refused(&raced), refusal("release_rights", "ids"));
    let error = raced.error().expect("a refusal");
    let named = keel::sdk::serde_json::to_string(error).expect("the refusal");
    assert!(named.contains(&app) && named.contains(&a), "{named}");

    let rights = async |rights: Value| {
        let edited = harness
            .call(Who::A1, USER_EDIT, json!({ "id": id, "rights": rights }))
            .await;
        data(&edited);
    };
    rights(json!([{ "database": database, "read": true, "write": true, "change": false }])).await;
    eventually("the right is on the server", async || {
        grant_states(&harness, &id).await == ["active truetruefalse"]
    })
    .await;
    assert_eq!(refused(&release().await), refusal("release_rights", "ids"));
    rights(json!([])).await;
    eventually("the server took the right away", async || {
        grant_states(&harness, &id).await.is_empty()
    })
    .await;
    assert_eq!(data(&release().await)["released"], 1);
    scene
        .run(
            &harness,
            &format!("DROP DATABASE \"{a}\" WITH (FORCE); DROP ROLE \"{app}\""),
        )
        .await;
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_rights_of_an_owner_are_neither_changed_nor_sent() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    trusted(&harness, &scene).await;
    let a = scene.database(&harness, "a", "").await;
    let alice = user(&harness, Who::A1, "alice").await;
    let server = server_of(&harness, scene.server("owner", postgres().port)).await;
    adopt(&harness, &server, &alice, &[&a], true).await;
    let id = login_named(&harness, &scene.name("own")).await;
    let database = base(&harness, &a).await;
    let edit = async |rights: Value| {
        harness
            .call(Who::A1, USER_EDIT, json!({ "id": id, "rights": rights }))
            .await
    };
    let row = |change: bool| json!([{ "database": database, "read": true, "write": true, "change": change }]);
    assert_eq!(
        refused(&edit(row(false)).await),
        refusal("owner_rights", "rights")
    );
    assert_eq!(
        refused(&edit(json!([])).await),
        refusal("owner_rights", "databases")
    );
    data(&edit(row(true)).await);
    let applied = harness.call(Who::A1, USER_APPLY, json!({ "id": id })).await;
    assert_eq!(refused(&applied), refusal("owner_rights", "id"));
    assert_eq!(grant_states(&harness, &id).await, ["active truetruetrue"]);
    let own = scene.name("own");
    for (scope, locked, hint) in [
        (
            json!({ "id": id }),
            json!(["read", "write", "change"]),
            "owned by this login".to_owned(),
        ),
        (
            json!({}),
            json!(["change"]),
            format!("owner \u{b7} owned by {own}"),
        ),
    ] {
        let choices = harness
            .call(Who::A1, OPTIONS, json!({ "scope": scope }))
            .await;
        assert_eq!(data(&choices)["data"][0]["locked"], locked);
        assert_eq!(data(&choices)["data"][0]["hint"], json!(hint));
    }
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_hourly_job_leaves_a_name_the_server_never_confirmed_alone() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = on_postgres(&harness).await;
    user(&harness, Who::A1, "alice").await;
    let name = remote.name("maybe");
    let id = login(&harness, &remote, &name).await;
    settled(&harness, &remote).await;
    execute(&harness, &format!("ALTER ROLE \"{name}\" NOLOGIN")).await;
    for (confirmed, opened) in [("NULL", "false"), ("true", "true")] {
        execute(&harness, &format!("UPDATE hosting_database_user SET state = 'error', error = 'dbclient.error.timeout', behind = true, on_host = {confirmed} WHERE id = '{id}'")).await;
        run_job(&harness, SIZES).await;
        assert_eq!(can_log_in(&harness, &name).await, opened, "{confirmed}");
    }
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn silent_servers_are_waited_for_together() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let mut silent = Vec::new();
    for name in ["one", "two", "three"] {
        let recorder = Recorder::new(postgres().port).await;
        let id = server_of(&harness, scene.server(name, recorder.port)).await;
        execute(
            &harness,
            &format!("UPDATE hosting_database_server SET identity = '{name}' WHERE id = '{id}'"),
        )
        .await;
        silent.push(recorder);
    }
    for recorder in &silent {
        recorder.stalled.store(true, Ordering::SeqCst);
    }
    let started = Instant::now();
    let listed = harness.call(Who::Admin, UNASSIGNED, json!({})).await;
    assert!(started.elapsed() < Duration::from_secs(16), "{listed:?}");
    let notes: Vec<&str> = data(&listed)["notes"]
        .as_array()
        .expect("the notes")
        .iter()
        .filter_map(Value::as_str)
        .filter(|note| !note.contains("this server"))
        .collect();
    let order: Vec<Option<usize>> = ["one", "three", "two"]
        .iter()
        .map(|name| notes.iter().position(|note| note.contains(name)))
        .collect();
    assert!(
        order.iter().all(Option::is_some) && order.is_sorted(),
        "{notes:?}"
    );
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_right_beyond_ownership_keeps_both_the_database_and_the_login_from_a_release() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    trusted(&harness, &scene).await;
    let shared = scene.database(&harness, "shared", "").await;
    let kept = scene.database(&harness, "kept", "").await;
    let guest = scene.name("guest");
    for sql in [
        format!("CREATE ROLE \"{guest}\" LOGIN"),
        format!(
            "GRANT \"{guest}\" TO \"{}\" WITH ADMIN OPTION",
            scene.prefix
        ),
        format!("ALTER DATABASE \"{kept}\" OWNER TO \"{guest}\""),
    ] {
        scene.run(&harness, &sql).await;
    }
    let alice = user(&harness, Who::A1, "alice").await;
    let server = server_of(&harness, scene.server("taken", postgres().port)).await;
    let taken = adopt(&harness, &server, &alice, &[&shared, &kept], true).await;
    assert_eq!(taken["logins"], json!([guest, scene.name("own")]));
    let (shared_id, kept_id) = (base(&harness, &shared).await, base(&harness, &kept).await);
    let id = login_named(&harness, &guest).await;
    execute(&harness, &format!("INSERT INTO hosting_database_grant (database_user_id, database_id, can_read, state) VALUES ('{id}', '{shared_id}', true, 'pending')")).await;
    let release = async |id: &str| {
        harness
            .call(Who::Admin, RELEASE, json!({ "ids": [id] }))
            .await
    };
    let kept_back = release(&shared_id).await;
    assert_eq!(refused(&kept_back), refusal("release_rights", "ids"));
    let told = keel::sdk::serde_json::to_string(kept_back.error().expect("a refusal"))
        .expect("the refusal");
    assert!(
        told.contains(&guest) && !told.contains(&scene.name("own")),
        "{told}"
    );
    let leaving = async || {
        harness
            .call(Who::Admin, USER_RELEASE, json!({ "ids": [id] }))
            .await
    };
    let held = leaving().await;
    assert_eq!(refused(&held), refusal("user_release_rights", "ids"));
    let told =
        keel::sdk::serde_json::to_string(held.error().expect("a refusal")).expect("the refusal");
    assert!(told.contains(&shared) && !told.contains(&kept), "{told}");
    execute(
        &harness,
        &format!("DELETE FROM hosting_database_grant WHERE database_id = '{shared_id}' AND database_user_id = '{id}'"),
    )
    .await;
    assert_eq!(data(&leaving().await)["released"], 1);
    assert_eq!(data(&release(&kept_id).await)["released"], 1);
    for sql in [
        format!("DROP DATABASE \"{kept}\" WITH (FORCE)"),
        format!("DROP ROLE \"{guest}\""),
    ] {
        scene.run(&harness, &sql).await;
    }
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_suspension_sends_nothing_to_a_name_the_server_never_confirmed() {
    let site = Site::new();
    let harness = panel(&site).await;
    user(&harness, Who::A1, "alice").await;
    let remote = on_postgres(&harness).await;
    let (maybe, sure) = (remote.name("maybe"), remote.name("sure"));
    let id = login(&harness, &remote, &maybe).await;
    login(&harness, &remote, &sure).await;
    settled(&harness, &remote).await;
    execute(&harness, &format!("UPDATE hosting_database_user SET state = 'error', error = 'dbclient.error.timeout', on_host = NULL WHERE id = '{id}'")).await;
    let behind = format!("SELECT behind::text FROM hosting_database_user WHERE id = '{id}'");
    turn(&harness, "suspend").await;
    opens(&harness, &sure, "false").await;
    settled(&harness, &remote).await;
    assert_eq!(can_log_in(&harness, &maybe).await, "true");
    assert_eq!(count(&harness, &behind).await, "false");
    execute(&harness, &format!("ALTER ROLE \"{maybe}\" NOLOGIN")).await;
    turn(&harness, "resume").await;
    opens(&harness, &sure, "true").await;
    settled(&harness, &remote).await;
    assert_eq!(can_log_in(&harness, &maybe).await, "false");
    assert_eq!(count(&harness, &behind).await, "false");

    execute(
        &harness,
        &format!("UPDATE hosting_database_user SET behind = true WHERE id = '{id}'"),
    )
    .await;
    execute(&harness, "UPDATE hosting_database_server SET state = 'error', error = 'hosting.database.error.lock_unreached' WHERE id <> 'local'").await;
    run_job(&harness, SIZES).await;
    assert_eq!(
        count(
            &harness,
            "SELECT state FROM hosting_database_server WHERE id <> 'local'"
        )
        .await,
        "connected",
        "a name never confirmed holds no server down"
    );
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_database_of_the_owner_role_of_another_account_is_not_taken_over() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let bob = user(&harness, Who::Unrelated, "bob").await;
    let remote = on_postgres(&harness).await;
    let (shop, data_of) = (remote.name("shop"), remote.name("data"));
    let role = format!("{shop}_owner");
    let created = made(
        &harness,
        Who::Unrelated,
        "hosting.database.create",
        json!({ "name": shop, "server": remote.server }),
    )
    .await;
    state_of(&harness, "hosting_database", &created, "active").await;
    execute(
        &harness,
        &format!("CREATE DATABASE \"{data_of}\" OWNER \"{role}\""),
    )
    .await;
    let theirs = adopt(&harness, &remote.server, &alice, &[&data_of], false).await;
    assert_eq!(
        theirs["refused"],
        json!([{
            "name": data_of,
            "reason": "hosting.database.adopt.reason.owner_foreign",
            "params": { "owner": role },
        }])
    );
    let own = adopt(&harness, &remote.server, &bob, &[&data_of], false).await;
    assert_eq!(own["adopted"], json!([data_of]));
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_start_locks_an_interrupted_login_only_when_the_server_confirmed_it() {
    let site = Site::new();
    let harness = panel(&site).await;
    user(&harness, Who::A1, "alice").await;
    let remote = on_postgres(&harness).await;
    let (maybe, sure) = (remote.name("maybe"), remote.name("sure"));
    let first = login(&harness, &remote, &maybe).await;
    let second = login(&harness, &remote, &sure).await;
    turn(&harness, "suspend").await;
    for (id, name, confirmed) in [(&first, &maybe, "NULL"), (&second, &sure, "true")] {
        opens(&harness, name, "false").await;
        settled(&harness, &remote).await;
        execute(&harness, &format!("ALTER ROLE \"{name}\" LOGIN")).await;
        execute(&harness, &format!("UPDATE hosting_database_user SET state = 'pending', behind = false, on_host = {confirmed} WHERE id = '{id}'")).await;
    }
    let key = harness.key().clone();
    let database = harness.stop().await;
    let harness = composed(&site).key(key).database(database).boot().await;
    opens(&harness, &sure, "false").await;
    settled(&harness, &remote).await;
    assert_eq!(can_log_in(&harness, &maybe).await, "true");
    assert_eq!(
        rows(&harness, "SELECT DISTINCT error FROM hosting_database_user").await,
        ["hosting.database.error.interrupted"]
    );
    clean(&harness, &remote).await;
    harness.finish().await;
}
