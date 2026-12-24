use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Who, tokio};

use crate::db_live::{Recorder, Scene, postgres, refused, server_of};
use crate::support::{Site, create, data, panel, rows, run_job, state_becomes};

const CREATE: &str = "hosting.database.server.create";
const EDIT: &str = "hosting.database.server.edit";
const SIZES: &str = "hosting_database.sizes";
const POLL: &str = "notify.problems.poll";

#[tokio::test]
async fn the_hourly_sizes_renew_figures_and_state_and_a_silent_server_keeps_its_old_ones() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let measured = scene.database(&harness, "sized", "").await;
    let stalled = Recorder::new(postgres().port).await;
    let slow = server_of(&harness, scene.server("slow", stalled.port)).await;
    scene
        .run(
            &harness,
            &format!("UPDATE hosting_database_server SET identity = NULL WHERE id = '{slow}'"),
        )
        .await;
    let fast = server_of(&harness, scene.server("fast", postgres().port)).await;
    let insert = |server: &str, name: &str| {
        format!(
            "INSERT INTO hosting_database (id, account_id, user_id, server_id, name, state, on_host, origin, size_bytes, size_at, created_at, updated_at) VALUES ('{}', '{}', '{alice}', '{server}', '{name}', 'active', true, 'adopted', 42, '2026-01-01T00:00:00Z', now(), now())",
            Id::generate(),
            harness.fixtures().accounts.a1
        )
    };
    scene.run(&harness, &insert(&fast, &measured)).await;
    scene
        .run(&harness, &insert(&slow, &scene.name("elsewhere")))
        .await;
    let sized = "SELECT name || ' ' || size_bytes || ' ' || (size_at > now() - interval '1 minute')::text FROM hosting_database ORDER BY name";
    let state = "SELECT name || ' ' || state || ' ' || coalesce(error, '-') || ' ' || (checked_at > now() - interval '1 minute')::text FROM hosting_database_server WHERE id <> 'local' ORDER BY name";
    scene
        .run(
            &harness,
            "UPDATE hosting_database_server SET checked_at = '2026-01-01T00:00:00Z'",
        )
        .await;
    stalled.stalled.store(true, Ordering::SeqCst);

    let started = Instant::now();
    run_job(&harness, SIZES).await;
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
    let renewed = rows(&harness, sized).await;
    assert_eq!(renewed[0], format!("{} 42 false", scene.name("elsewhere")));
    assert!(
        renewed[1].starts_with(&format!("{measured} "))
            && renewed[1].ends_with(" true")
            && !renewed[1].contains(" 42 "),
        "{renewed:?}"
    );
    assert_eq!(
        rows(&harness, state).await,
        [
            "fast connected - true",
            "slow error hosting.database.server.error.slow true"
        ]
    );

    scene
        .run(
            &harness,
            &format!("ALTER ROLE \"{}\" NOLOGIN", scene.prefix),
        )
        .await;
    scene
        .run(
            &harness,
            &format!("UPDATE hosting_database SET size_bytes = 7 WHERE name = '{measured}'"),
        )
        .await;
    run_job(&harness, SIZES).await;
    run_job(&harness, POLL).await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT size_bytes::text FROM hosting_database WHERE name = '{measured}'")
        )
        .await,
        ["7"]
    );
    assert!(rows(&harness, state).await[0].starts_with("fast error dbclient.error."));
    assert_eq!(rows(&harness, "SELECT count(*)::text FROM notify_problem WHERE key = 'hosting.database.server.down' AND open").await, ["2"]);
    scene
        .run(&harness, &format!("ALTER ROLE \"{}\" LOGIN", scene.prefix))
        .await;
    run_job(&harness, SIZES).await;
    run_job(&harness, POLL).await;
    assert_eq!(rows(&harness, state).await[0], "fast connected - true");
    assert_eq!(rows(&harness, "SELECT params_json->>'name' FROM notify_problem WHERE key = 'hosting.database.server.down' AND open").await, ["slow"]);
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_edit_that_finds_another_server_behind_the_address_is_refused_while_rows_stay() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let server = server_of(&harness, scene.server("prod1-postgres", postgres().port)).await;
    let real = rows(
        &harness,
        &format!("SELECT identity FROM hosting_database_server WHERE id = '{server}'"),
    )
    .await;
    scene
        .run(
            &harness,
            &format!(
                "UPDATE hosting_database_server SET identity = 'another' WHERE id = '{server}'"
            ),
        )
        .await;
    scene.run(&harness, &format!("INSERT INTO hosting_database (id, account_id, user_id, server_id, name, state, on_host, origin, created_at, updated_at) VALUES ('{}', '{}', '{alice}', '{server}', '{}', 'active', true, 'adopted', now(), now())", Id::generate(), harness.fixtures().accounts.a1, scene.name("kept"))).await;
    let mut edit = scene.server("prod1-postgres", postgres().port);
    edit["id"] = json!(server);
    edit["password"] = json!("");
    let reply = harness.call(Who::Admin, EDIT, edit.clone()).await;
    assert_eq!(
        refused(&reply),
        (
            ErrorCode::Validation,
            "hosting.database.server.error.replaced".to_owned()
        )
    );
    assert!(reply.error().expect("a refusal").fields[0].params["databases"] == 1);
    scene.run(&harness, "DELETE FROM hosting_database").await;
    let reply = harness.call(Who::Admin, EDIT, edit).await;
    assert_eq!(data(&reply)["state"], "connected");
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT identity FROM hosting_database_server WHERE id = '{server}'")
        )
        .await,
        real
    );
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_role_of_the_panel_on_its_own_postgresql_is_never_its_login_there() {
    let site = Site::new();
    let harness = panel(&site).await;
    assert_eq!(
        rows(
            &harness,
            "SELECT (count(*) = 1)::text FROM pg_control_system()"
        )
        .await,
        ["true"]
    );
    let scene = Scene::new(&harness).await;
    let panel_role = postgres();
    let mut own = scene.server("own", panel_role.port);
    own["login"] = json!(panel_role.login);
    own["password"] = json!(panel_role.password);
    let reply = harness.call(Who::Admin, CREATE, own.clone()).await;
    assert_eq!(
        refused(&reply),
        (
            ErrorCode::Validation,
            "hosting.database.server.error.own_login".to_owned()
        )
    );
    let server = server_of(&harness, scene.server("prod1-postgres", panel_role.port)).await;
    own["id"] = json!(server);
    own["name"] = json!("prod1-postgres");
    let reply = harness.call(Who::Admin, EDIT, own).await;
    assert_eq!(
        refused(&reply),
        (
            ErrorCode::Validation,
            "hosting.database.server.error.own_login".to_owned()
        )
    );
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT login FROM hosting_database_server WHERE id = '{server}'")
        )
        .await,
        std::slice::from_ref(&scene.prefix)
    );
    scene.clean(&harness).await;
    harness.finish().await;
}
