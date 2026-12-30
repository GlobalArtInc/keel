mod apps;
mod apps_again;
mod apps_shown;
mod connect;
mod create;
mod files;
mod page;
mod panel;
mod poll;
mod ports;
mod publications;
mod registries;
mod remote;
mod silent;
mod stack_publications;
mod stack_steps;
mod stacks;
mod stacks_apply;
mod support;
mod terminal;

use keel::prelude::*;
use keel::sdk::migrator::Migrations;
use keel::sdk::sea_orm::{ConnectionTrait, DatabaseConnection};
use keel::types::{CallError, ErrorCode};
use keel_containers::MANIFEST;
use keel_testkit::{Builder, Harness, Who, tokio};

const LISTS: [&str; 8] = [
    "containers.server.list",
    "containers.container.list",
    "containers.stack.list",
    "containers.image.list",
    "containers.volume.list",
    "containers.network.list",
    "containers.registry.list",
    "containers.app.list",
];
const OPTIONS: &str = "containers.server.options";
const NETWORK_OPTIONS: &str = "containers.network.options";
const OFF: &str = "keel.component.off";
const ALL_OF_THEM: usize = 100;
const TABLES: [&str; 13] = [
    "containers_server",
    "containers_container",
    "containers_operation",
    "containers_image",
    "containers_volume",
    "containers_network",
    "containers_registry",
    "containers_publication",
    "containers_publication_port",
    "containers_stack",
    "containers_stack_variable",
    "containers_stack_file",
    "containers_app",
];
const PANEL_SERVER: &str = "SELECT id FROM containers_server WHERE node IS NULL";
const REMOTE: &str = "INSERT INTO containers_server (id, name, node, address, engine, engine_version, state, memory_total, memory_used, disk_total, disk_used, cpu, containers_total, seen_at, created_at, updated_at) VALUES ('zz-silent', 'build-01', 'node-1', '192.0.2.10', 'podman', '5.7.0', 'silent', 17179869184, 6549825126, 214748364800, 88046829568, 14, 2, '2026-01-02T03:04:00Z', now(), now())";
const ROWS: [&str; 6] = [
    "INSERT INTO containers_container (id, server_id, name, project, image, kind, shared_ids, status, running, cpu, memory_used, created_at, updated_at) VALUES ('c1', 'zz-silent', 'web', 'site', 'nginx:1.29', 'own', false, 'running', true, 2, 1048576, now(), now()), ('c2', (SELECT id FROM containers_server WHERE node IS NULL), 'db', NULL, 'postgres:17', 'own', false, 'stopped', false, NULL, 2097152, now(), now())",
    "INSERT INTO containers_image (id, server_id, engine_id, repository, tag, size, state, used_by, seen_at) VALUES ('i1', 'zz-silent', 'sha256:1', 'nginx', '1.29', 100, 'used', '[\"web\"]', now()), ('i2', (SELECT id FROM containers_server WHERE node IS NULL), 'sha256:2', '', NULL, 50, 'unused', '[]', now())",
    "INSERT INTO containers_volume (id, server_id, name, driver, own, seen_at) VALUES ('v1', 'zz-silent', 'data', 'local', true, now())",
    "INSERT INTO containers_network (id, server_id, engine_id, name, driver, own, seen_at) VALUES ('n1', 'zz-silent', 'abc', 'site_default', 'bridge', true, now())",
    "INSERT INTO containers_registry (id, name, host, login, password_sealed, created_at, updated_at) VALUES ('r1', 'Own', 'registry.example.net', 'ci', 'sealed-secret', now(), now())",
    "INSERT INTO containers_stack (id, server_id, name, file, state, created_at, updated_at) VALUES ('s1', 'zz-silent', 'site', 'services: {}', 'running', now(), now())",
];

fn composed() -> Builder {
    composed_of(&MANIFEST)
}

fn composed_of(product: &'static ProductManifest) -> Builder {
    Harness::new()
        .product(product)
        .module(&keel_system::audit::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::tasks::MODULE)
}

async fn boot() -> Harness {
    let harness = composed().boot().await;
    support::first_polled(&harness, "0").await;
    harness
}

async fn run(db: &DatabaseConnection, sql: &str) {
    db.execute_unprepared(sql).await.expect("the statement");
}

async fn data(harness: &Harness, func: &str, params: Value) -> Value {
    let reply = harness.call(Who::Admin, func, params).await;
    assert!(reply.error().is_none(), "{func}: {:?}", reply.error());
    reply.data().expect("data").clone()
}

async fn refusal(harness: &Harness, who: Who, func: &str) -> CallError {
    let reply = harness.call(who, func, json!({})).await;
    reply
        .error()
        .unwrap_or_else(|| panic!("{func} answered {:?}", reply.data()))
        .clone()
}

fn ids(page: &Value) -> Vec<&str> {
    page["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["id"].as_str().expect("an id"))
        .collect()
}

async fn present(db: &DatabaseConnection) -> Vec<&'static str> {
    let mut found = Vec::new();
    for table in TABLES {
        if db
            .execute_unprepared(&format!("SELECT 1 FROM {table}"))
            .await
            .is_ok()
        {
            found.push(table);
        }
    }
    found
}

fn migrations() -> Vec<&'static Migrations> {
    MANIFEST
        .modules
        .iter()
        .filter_map(|module| module.migrations)
        .collect()
}

#[tokio::test]
async fn the_migrations_go_down_and_up_again() {
    let harness = boot().await;
    let db = harness.db();
    assert_eq!(present(db).await, TABLES);
    for migrations in migrations().into_iter().rev() {
        migrations
            .revert(db, ALL_OF_THEM)
            .await
            .expect("the revert");
    }
    assert!(present(db).await.is_empty());
    for migrations in migrations() {
        migrations.apply(db).await.expect("the apply");
    }
    assert_eq!(present(db).await, TABLES);
    harness.finish().await;
}

#[tokio::test]
async fn the_server_of_the_panel_is_recorded_once() {
    let harness = boot().await;
    let first = data(&harness, "containers.server.list", json!({})).await;
    assert_eq!(first["total"], json!(1));
    assert_eq!(first["data"][0]["name"], json!("This server"));
    assert_eq!(first["data"][0]["state"], json!("new"));
    let database = harness.stop().await;
    let harness = composed().database(database).boot().await;
    let again = data(&harness, "containers.server.list", json!({})).await;
    assert_eq!(again["total"], json!(1));
    assert_eq!(ids(&again), ids(&first));
    run(harness.db(), PANEL_SERVER).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_lists_show_what_is_recorded_and_narrow_to_a_server() {
    let harness = boot().await;
    run(harness.db(), REMOTE).await;
    for sql in ROWS {
        run(harness.db(), sql).await;
    }
    let narrowed = json!({ "filters": [{ "key": "serverId", "value": "zz-silent" }] });
    for (func, all, of_silent) in [
        ("containers.container.list", vec!["c2", "c1"], vec!["c1"]),
        ("containers.image.list", vec!["i2", "i1"], vec!["i1"]),
        ("containers.volume.list", vec!["v1"], vec!["v1"]),
        ("containers.network.list", vec!["n1"], vec!["n1"]),
        ("containers.stack.list", vec!["s1"], vec!["s1"]),
    ] {
        assert_eq!(ids(&data(&harness, func, json!({})).await), all, "{func}");
        assert_eq!(
            ids(&data(&harness, func, narrowed.clone()).await),
            of_silent,
            "{func}"
        );
    }

    let servers = data(&harness, "containers.server.list", json!({})).await;
    let silent = &servers["data"][1];
    assert_eq!(silent["name"], json!("build-01"));
    assert_eq!(silent["engine"], json!("Podman 5.7.0"));
    assert_eq!(
        silent["stateText"],
        json!("No answer since 2026-01-02 03:04")
    );
    assert_eq!(silent["cpu"], Value::Null);
    assert_eq!(silent["memoryUsed"], Value::Null);
    run(
        harness.db(),
        "UPDATE containers_server SET state = 'connected' WHERE id = 'zz-silent'",
    )
    .await;
    let narrowed = json!({ "filters": [{ "key": "state", "value": "connected" }] });
    let connected = data(&harness, "containers.server.list", narrowed).await;
    let row = &connected["data"][0];
    assert_eq!(ids(&connected), ["zz-silent"]);
    assert_eq!(row["cpu"], json!("14 %"));
    assert_eq!(row["memoryUsed"], json!("6.1 of 16 GiB"));
    assert_eq!(row["diskUsed"], json!("82 of 200 GiB"));
    assert_eq!(connected["totals"]["containersTotal"].as_f64(), Some(2.0));

    let containers = data(&harness, "containers.container.list", json!({})).await;
    assert_eq!(containers["data"][1]["cpu"], json!("2 %"));
    assert_eq!(
        containers["totals"]["memoryUsed"].as_f64(),
        Some(3_145_728.0)
    );
    let images = data(&harness, "containers.image.list", json!({})).await;
    assert_eq!(
        images["data"][0]["repository"],
        json!("Image without a name")
    );
    assert_eq!(images["data"][0]["containers"], Value::Null);
    assert_eq!(images["data"][1]["repository"], json!("nginx:1.29"));
    assert_eq!(images["data"][1]["containers"], json!(["web"]));
    let stacks = data(&harness, "containers.stack.list", json!({})).await;
    assert_eq!(stacks["data"][0]["containers"], json!(1));
    assert_eq!(stacks["data"][0]["state"], json!("running"));
    let registries = data(&harness, "containers.registry.list", json!({})).await;
    assert_eq!(registries["data"][0]["host"], json!("registry.example.net"));
    assert!(!registries.to_string().contains("sealed"), "{registries}");

    let choices = data(&harness, OPTIONS, json!({ "search": "this" })).await;
    assert_eq!(choices["data"][0]["label"], json!("This server"));
    assert_eq!(choices["data"].as_array().map(Vec::len), Some(1));
    let chosen = data(&harness, OPTIONS, json!({ "values": ["zz-silent"] })).await;
    assert_eq!(chosen["data"][0]["label"], json!("build-01"));
    assert_eq!(chosen["data"].as_array().map(Vec::len), Some(1));
    harness.finish().await;
}

#[tokio::test]
async fn a_reseller_and_a_user_are_refused() {
    let harness = boot().await;
    for who in [Who::Reseller, Who::A1] {
        for func in LISTS.into_iter().chain([OPTIONS, NETWORK_OPTIONS]) {
            let error = refusal(&harness, who, func).await;
            assert_eq!(error.code, ErrorCode::Forbidden, "{func}: {error:?}");
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_turned_off_component_closes_its_lists_and_leaves_the_others() {
    for (component, closed) in [
        ("containers.registry", vec!["containers.registry.list"]),
        (
            "containers.stack",
            vec!["containers.stack.list", "containers.app.list"],
        ),
        (
            "containers.container",
            vec![
                "containers.server.list",
                "containers.container.list",
                "containers.stack.list",
                "containers.image.list",
                "containers.volume.list",
                "containers.network.list",
                "containers.app.list",
                OPTIONS,
                NETWORK_OPTIONS,
            ],
        ),
    ] {
        let harness = boot().await;
        data(&harness, OFF, json!({ "ids": [component] })).await;
        for _ in 0..200 {
            if harness.registry().components().off().contains(component) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        for func in LISTS.into_iter().chain([OPTIONS, NETWORK_OPTIONS]) {
            let reply = harness.call(Who::Admin, func, json!({})).await;
            let key = reply.error().map(|error| error.key.as_str());
            let expected = closed.contains(&func).then_some("keel.error.component_off");
            assert_eq!(key, expected, "{component} off, {func}");
        }
        harness.finish().await;
    }
}
