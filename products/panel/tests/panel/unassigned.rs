use std::fs;
use std::os::unix::fs::PermissionsExt;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::{ErrorCode, TaskState};
use keel_testkit::{Who, tokio};

use crate::db_live::{
    Recorder, Scene, by_server, names_of, postgres, reasons, refused, server_of, writes,
};
use crate::publish::account_deleted;
use crate::stops::furnished;
use crate::support::{Site, create, data, eventually, panel, rows, run_job, state_becomes};

const UNASSIGNED: &str = "hosting.database.unassigned.list";
const ADOPT: &str = "hosting.database.adopt";
const RELEASE: &str = "hosting.database.release";
const USER_RELEASE: &str = "hosting.database.user.release";
const LIST: &str = "hosting.database.list";
const USER_LIST: &str = "hosting.database.user.list";
const COUNT: &str = "hosting.database.unassigned.count";
const SIZES: &str = "hosting_database.sizes";

#[tokio::test]
async fn taking_over_writes_nothing_on_the_server_and_refuses_name_by_name() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let a = scene.database(&harness, "a", "").await;
    let b = scene.database(&harness, "b", "").await;
    let closed = scene
        .database(&harness, "closed", "ALLOW_CONNECTIONS false")
        .await;
    let other = postgres().login;
    scene
        .run(
            &harness,
            &format!(
                "ALTER DATABASE \"{closed}\" OWNER TO \"{other}\"; GRANT \"{0}\" TO \"{1}\" WITH ADMIN OPTION",
                scene.name("own"),
                scene.prefix
            ),
        )
        .await;
    let own = rows(&harness, "SELECT current_database()::text")
        .await
        .remove(0);
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let recorder = Recorder::new(postgres().port).await;
    let server = server_of(&harness, scene.server("main-postgres", recorder.port)).await;
    assert!(
        !recorder.take().is_empty(),
        "the recorder sees the statements of the client"
    );
    let adopt = json!({
        "server": server,
        "names": [a, b, closed, own, "postgres", "template1", scene.name("missing"), "Bad Name"],
        "owner": alice,
        "logins": true,
    });
    for who in [Who::Reseller, Who::A1] {
        for (function, params) in [
            (UNASSIGNED, by_server(&server, "")),
            (ADOPT, adopt.clone()),
            (RELEASE, json!({ "ids": [Id::generate()] })),
        ] {
            let reply = harness.call(who, function, params).await;
            assert_eq!(
                refused(&reply),
                (ErrorCode::Forbidden, "keel.error.level".to_owned()),
                "{function} {who:?}"
            );
        }
    }
    let listed = harness
        .call(Who::Admin, UNASSIGNED, by_server(&server, &scene.prefix))
        .await;
    let owner = scene.name("own");
    assert_eq!(
        names_of(data(&listed)),
        [
            format!("{a} {owner} true"),
            format!("{b} {owner} true"),
            format!("{closed} {other} false")
        ]
    );
    for hidden in [own.as_str(), "template"] {
        let listed = harness
            .call(Who::Admin, UNASSIGNED, by_server(&server, hidden))
            .await;
        assert!(
            names_of(data(&listed))
                .iter()
                .all(|row| !row.starts_with(&format!("{own} ")) && !row.starts_with("template")),
            "{listed:?}"
        );
    }
    let stored = "SELECT coalesce(unassigned_count::text, '-') FROM hosting_database_server ORDER BY id = 'local'";
    scene
        .run(
            &harness,
            &format!(
                "UPDATE hosting_database_server SET unassigned_count = 10 WHERE id = '{server}'"
            ),
        )
        .await;
    recorder.take();

    let answer = harness.call(Who::Admin, ADOPT, adopt.clone()).await;
    let answer = data(&answer).clone();
    let statements = recorder.take();
    assert!(!statements.is_empty(), "taking over reads the server");
    assert_eq!(writes(&statements), Vec::<&String>::new(), "{statements:?}");
    assert_eq!(answer["adopted"], json!([a, b]));
    let mut expected = vec![
        format!("{closed} hidden"),
        format!("{own} own"),
        "postgres hidden".to_owned(),
        "template1 hidden".to_owned(),
        format!("{} gone", scene.name("missing")),
        "Bad Name name".to_owned(),
    ];
    expected.sort();
    assert_eq!(reasons(&answer, "refused"), expected);
    assert_eq!(answer["logins"], json!([owner]));
    assert_eq!(answer["overLimit"], json!([]));
    assert_eq!(
        rows(&harness, "SELECT name || ' ' || origin || ' ' || owner_role || ' ' || encoding || ' ' || state || ' ' || on_host::text || ' ' || (size_bytes > 0)::text || ' ' || (size_at IS NOT NULL)::text FROM hosting_database ORDER BY name").await,
        [format!("{a} adopted {owner} UTF8 active true true true"), format!("{b} adopted {owner} UTF8 active true true true")]
    );
    assert_eq!(
        rows(&harness, "SELECT u.name || ' ' || u.origin || ' ' || u.state || ' ' || count(g.*) || ' ' || bool_and(g.can_read AND g.can_write AND g.can_change)::text FROM hosting_database_user u JOIN hosting_database_grant g ON g.database_user_id = u.id GROUP BY u.id").await,
        [format!("{owner} adopted active 2 true")]
    );

    harness
        .db()
        .execute(Statement::from_string(DbBackend::Postgres, format!("INSERT INTO keel_limit (account_id, key, value) VALUES ('{}', 'hosting.database.max', '1')", harness.fixtures().accounts.a1)))
        .await
        .expect("a limit of one database");
    let mut again = adopt.clone();
    again["names"] = json!([a, closed]);
    let again = harness.call(Who::Admin, ADOPT, again).await;
    assert_eq!(
        reasons(data(&again), "refused"),
        [format!("{a} taken"), format!("{closed} hidden")]
    );
    assert_eq!(
        data(&again)["notices"],
        json!([
            format!(
                "{closed} was not taken over: Reserved on the server, a template, closed to connections or a login the panel does not take"
            ),
            format!("{a} was not taken over: The name is already taken in the panel"),
        ])
    );
    scene
        .run(
            &harness,
            &format!("ALTER DATABASE \"{closed}\" ALLOW_CONNECTIONS true"),
        )
        .await;
    let over = harness
        .call(
            Who::Admin,
            ADOPT,
            json!({ "server": server, "names": [closed], "owner": alice }),
        )
        .await;
    assert_eq!(data(&over)["adopted"], json!([closed]));
    assert_eq!(
        data(&over)["overLimit"],
        json!([{ "limit": "hosting.database.max", "max": 1, "kept": 3 }])
    );
    assert_eq!(
        data(&over)["notices"],
        json!(["The account is now over its limit of databases: 3 of 1"])
    );
    let mut russian = harness.fixtures().principals.admin.clone();
    russian.lang = "ru".into();
    let told = harness
        .call_as_principal(
            &russian,
            ADOPT,
            json!({ "server": server, "names": [closed], "owner": alice }),
        )
        .await;
    assert_eq!(
        data(&told)["notices"],
        json!([format!("{closed} не принята: Имя уже занято в панели")])
    );
    assert!(writes(&recorder.take()).is_empty());
    eventually("taking over corrects the count of its server", async || {
        rows(&harness, stored).await == ["7", "-"]
    })
    .await;

    let listed = harness
        .call(
            Who::Admin,
            LIST,
            json!({ "filters": [{ "key": "serverId", "op": "eq", "value": server }] }),
        )
        .await;
    let page = data(&listed);
    assert_eq!(page["total"], 3);
    for (list, release) in [(LIST, RELEASE), (USER_LIST, USER_RELEASE)] {
        let functions = harness.registry().functions();
        let shown = functions
            .into_iter()
            .find(|function| function.name() == list)
            .and_then(|function| keel::sdk::serde_json::to_value(function.descriptor()).ok())
            .expect("the descriptor of the list");
        let action = |id: &str| {
            shown["ui"]["actions"]
                .as_array()
                .expect("the actions")
                .iter()
                .find(|action| action["id"] == id)
                .expect("the action")
        };
        assert!(
            action("delete")["hidden_if"]
                .to_string()
                .contains("adopted"),
            "{shown}"
        );
        let action = action("release");
        assert_eq!(action["function"], release);
        let hidden = action["hidden_if"].to_string();
        assert!(
            hidden.contains("adopted") && hidden.contains("reseller"),
            "{hidden}"
        );
        assert!(
            shown["ui"]["row_actions"]
                .as_array()
                .is_some_and(|order| order.contains(&json!("release")))
        );
    }
    let version = page["data"][0]["version"].as_str().expect("the version");
    assert!(version.starts_with("PostgreSQL "), "{version}");
    let footer = page["footer"].as_str().expect("the footer of the sizes");
    assert!(footer.starts_with("Sizes as of "), "{footer}");
    let sizes: i64 = page["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["sizeBytes"].as_i64().expect("a size"))
        .sum();
    assert_eq!(page["totals"]["sizeBytes"].as_f64(), Some(sizes as f64));
    let shown: Vec<String> = page["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| {
            format!(
                "{} {} {}",
                row["name"].as_str().expect("a name"),
                row["origin"].as_str().expect("an origin"),
                row["users"]
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            format!("{a} adopted 1"),
            format!("{b} adopted 1"),
            format!("{closed} adopted 0")
        ]
    );
    let local = harness
        .call(
            Who::Admin,
            LIST,
            json!({ "filters": [{ "key": "serverId", "op": "eq", "value": "local" }] }),
        )
        .await;
    assert_eq!(data(&local)["total"], 0);

    let ids = rows(
        &harness,
        &format!("SELECT id FROM hosting_database WHERE name = '{a}'"),
    )
    .await;
    harness
        .db()
        .execute(Statement::from_string(DbBackend::Postgres, format!("INSERT INTO hosting_database (id, account_id, user_id, server_id, name, state, on_host, created_at, updated_at) VALUES ('{}', '{}', '{alice}', 'local', 'made_here', 'active', true, now(), now())", Id::generate(), harness.fixtures().accounts.a1)))
        .await
        .expect("a database the panel made");
    let made = rows(
        &harness,
        "SELECT id FROM hosting_database WHERE name = 'made_here'",
    )
    .await;
    let refusal = harness
        .call(Who::Admin, RELEASE, json!({ "ids": [ids[0], made[0]] }))
        .await;
    assert_eq!(
        refused(&refusal),
        (
            ErrorCode::Validation,
            "hosting.database.error.made".to_owned()
        )
    );
    let released = harness
        .call(Who::Admin, RELEASE, json!({ "ids": ids }))
        .await;
    assert_eq!(data(&released)["released"], 1);
    eventually("releasing corrects it back", async || {
        rows(&harness, stored).await == ["8", "-"]
    })
    .await;
    let login = rows(&harness, "SELECT id FROM hosting_database_user").await;
    let released = harness
        .call(Who::Admin, USER_RELEASE, json!({ "ids": login }))
        .await;
    assert_eq!(data(&released)["released"], 1);
    assert_eq!(
        rows(&harness, "SELECT name FROM hosting_database ORDER BY name").await,
        [b.clone(), closed.clone(), "made_here".to_owned()]
    );
    assert_eq!(
        rows(
            &harness,
            "SELECT count(*)::text FROM hosting_database_grant"
        )
        .await,
        ["0"]
    );
    assert!(
        recorder.take().is_empty(),
        "releasing does not reach the server"
    );
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT count(*)::text FROM pg_database WHERE datname IN ('{a}', '{b}')")
        )
        .await,
        ["2"]
    );
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn databases_of_this_server_made_outside_the_panel_are_shown_and_never_taken_over() {
    let site = Site::new();
    let stub = site.path("bin/mariadb.next");
    fs::write(
        &stub,
        format!("#!/bin/sh\ncat > /dev/null\nprintf 'keel-row\\tunassigned\\t{}\\t4096\\nkeel-end\\n'\n", hex("legacy_shop")),
    )
    .expect("the stub of the host MariaDB");
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("its mode");
    fs::rename(&stub, site.path("bin/mariadb")).expect("the stub replaces the host MariaDB");
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    let listed = harness
        .call(Who::Admin, UNASSIGNED, by_server("local", ""))
        .await;
    let page = data(&listed);
    assert_eq!(names_of(page), ["legacy_shop - false"], "{page}");
    assert_eq!(page["data"][0]["sizeBytes"], 4096);
    for who in [Who::Reseller, Who::A1] {
        let outside = harness.call(who, COUNT, json!({})).await;
        assert_eq!(
            refused(&outside),
            (ErrorCode::Forbidden, "keel.error.level".to_owned())
        );
    }
    for expected in [Value::Null, json!(1)] {
        let counted = harness.call(Who::Admin, COUNT, json!({})).await;
        assert_eq!(data(&counted)["count"], expected);
        run_job(&harness, SIZES).await;
    }
    let reply = harness
        .call(
            Who::Admin,
            ADOPT,
            json!({ "server": "local", "names": ["legacy_shop"], "owner": alice }),
        )
        .await;
    assert_eq!(
        refused(&reply),
        (
            ErrorCode::Validation,
            "hosting.database.adopt.error.local".to_owned()
        )
    );
    assert_eq!(
        rows(&harness, "SELECT count(*)::text FROM hosting_database").await,
        ["0"]
    );
    harness.finish().await;
}

pub(crate) fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02X}")).collect()
}

#[tokio::test]
async fn what_a_deleted_account_leaves_on_a_stopped_mariadb_is_shown_to_an_administrator() {
    let site = Site::new();
    let harness = panel(&site).await;
    furnished(&harness).await;
    let bytes = |kind: &str, name: &str| format!("keel-row\t{kind}\t{}\t4096\n", hex(name));
    let databases = [
        bytes("database", "hp_alice_wp"),
        bytes("missing", "hp_alice_gone"),
        bytes("unassigned", "legacy_shop"),
    ];
    let here = |name: &str, there: u8| {
        let host = hex("localhost");
        format!("keel-row\t{}\t{host}\t{there}\n", hex(name))
    };
    let logins = [here("hp_alice_app", 1), here("hp_alice_gone", 0)];
    for (file, rows) in [
        ("mariadb-databases", databases.concat()),
        ("mariadb-logins", logins.concat()),
    ] {
        fs::write(site.path(file), format!("{rows}keel-end\n")).expect("an answer of MariaDB");
    }
    let listed = async || {
        let listed = harness
            .call(Who::Admin, UNASSIGNED, by_server("local", ""))
            .await;
        data(&listed).clone()
    };
    let notes = |page: &Value| page["notes"].as_array().map_or(0, Vec::len);
    let before = listed().await;
    assert_eq!(names_of(&before), ["legacy_shop - false"], "{before}");
    assert_eq!(notes(&before), 1, "{before}");

    site.stop("mariadb");
    assert_eq!(account_deleted(&harness).await, TaskState::Done);
    let left = "SELECT name FROM hosting_database UNION ALL SELECT name FROM hosting_database_user";
    assert!(rows(&harness, left).await.is_empty());
    eventually("the drops of the account are refused", async || {
        let calls = site.calls();
        ["DROP DATABASE", "DROP USER"].iter().all(|drop| {
            calls
                .iter()
                .any(|call| call.starts_with(drop) && call.contains("hp_alice_"))
        })
    })
    .await;
    site.start("mariadb");

    let after = listed().await;
    assert_eq!(
        names_of(&after),
        ["hp_alice_wp - false", "legacy_shop - false"],
        "{after}"
    );
    assert_ne!(
        after["data"][0]["reason"], after["data"][1]["reason"],
        "{after}"
    );
    assert_eq!(notes(&after), 2, "{after}");
    run_job(&harness, SIZES).await;
    let counted = harness.call(Who::Admin, COUNT, json!({})).await;
    assert_eq!(data(&counted)["count"], json!(2));
    harness.finish().await;
}

#[tokio::test]
async fn a_failed_listing_of_this_server_is_told_only_when_it_is_asked_for() {
    let site = Site::new();
    let stub = site.path("bin/mariadb.next");
    fs::write(&stub, "#!/bin/sh\ncat > /dev/null\nexit 1\n").expect("a host without MariaDB");
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("its mode");
    fs::rename(&stub, site.path("bin/mariadb")).expect("the stub replaces the host MariaDB");
    let harness = panel(&site).await;
    let listed = harness.call(Who::Admin, UNASSIGNED, json!({})).await;
    assert_eq!(data(&listed).get("notes"), None, "{listed:?}");
    let asked = harness
        .call(Who::Admin, UNASSIGNED, by_server("local", ""))
        .await;
    let notes = data(&asked)["notes"].to_string();
    assert!(
        notes.contains("MariaDB on this server: its databases could not be listed"),
        "{notes}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_suspended_account_takes_over_databases_without_their_logins_only() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let kept = scene.database(&harness, "kept", "").await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let server = server_of(&harness, scene.server("main-postgres", postgres().port)).await;
    let a1 = harness.fixtures().accounts.a1;
    scene
        .run(
            &harness,
            &format!("UPDATE keel_account SET state = 'suspended' WHERE id = '{a1}'"),
        )
        .await;
    let mut adopt = json!({ "server": server, "names": [kept], "owner": alice, "logins": true });
    let reply = harness.call(Who::Admin, ADOPT, adopt.clone()).await;
    assert_eq!(
        refused(&reply),
        (
            ErrorCode::Validation,
            "hosting.user.error.out_of_service".to_owned()
        )
    );
    let error = reply.error().expect("a refusal");
    assert_eq!(error.fields[0].path, "owner");
    let stored =
        "SELECT name FROM hosting_database UNION ALL SELECT name FROM hosting_database_user";
    assert!(rows(&harness, stored).await.is_empty());
    adopt["logins"] = json!(false);
    let taken = harness.call(Who::Admin, ADOPT, adopt).await;
    assert_eq!(data(&taken)["adopted"], json!([kept]));
    assert_eq!(rows(&harness, stored).await, [kept]);
    scene.clean(&harness).await;
    harness.finish().await;
}
