use std::path::Path;

use keel::prelude::*;
use keel::types::{CallError, Scope};
use keel_containers::MANIFEST;
use keel_testkit::{Builder, Harness, Who, tokio};

use crate::support::{
    Agent, Answer, container, eventually, first_polled, id_of, listing, own, rows,
};
use crate::{composed, data, run};

const LIST: &str = "containers.publication.list";
const CREATE: &str = "containers.publication.create";
const EDIT: &str = "containers.publication.edit";
const DELETE: &str = "containers.publication.delete";
const DEFAULTS: &str = "containers.publication.defaults";
const PORTS: &str = "containers.publication.ports";
const REMOVE: &str = "containers.container.remove";
const DOMAIN: &str = "shop.example";
const PUBLISHED: &str =
    "SELECT domain || ' ' || port || ' ' || target FROM containers_publication ORDER BY domain";
const PUBLICATION: &str = "SELECT id FROM containers_publication";
const SITES: &str =
    "SELECT domain || ' ' || target FROM hosting_site WHERE state <> 'removing' ORDER BY domain";
const COMPONENT_OFF: &str = "keel.error.component_off";
const TOKEN_SCOPE: &str = "keel.error.token_scope";
const HOSTING_OFF: &str = "containers.publication.error.hosting_off";

fn with_panel(transfer: &Path) -> Builder {
    composed()
        .product(&keel_panel::MANIFEST)
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::settings::MODULE)
        .module(&keel_system::stats::MODULE)
        .section("hosting", json!({ "transfer_dir": transfer }))
}

fn port(address: &str, server_port: u16, container_port: &str) -> Value {
    json!({ "address": address, "server_port": server_port, "container_port": container_port })
}

fn docker() -> Agent {
    let agent = Agent::start();
    let mut api = own("api", 'a', true, 1);
    api["ports"] = json!([
        port("127.0.0.1", 8081, "80/tcp"),
        port("127.0.0.1", 8082, "81/tcp"),
        port("127.0.0.1", 3306, "3306/tcp"),
        port("127.0.0.1", 5353, "53/udp"),
        port("192.0.2.1", 9000, "9000/tcp"),
    ]);
    let mut jobs = own("jobs", 'b', true, 2);
    jobs["ports"] = json!([port("127.0.0.1", 8083, "80/tcp")]);
    let mut part = own("part", 'c', true, 3);
    part["ports"] = json!([port("127.0.0.1", 8084, "80/tcp")]);
    part["record"]["stack"] = json!("site");
    part["record"]["service"] = json!("part");
    let mut stranger = container("stranger", 'd', "foreign", true);
    stranger["ports"] = json!([port("127.0.0.1", 8085, "80/tcp")]);
    let all = listing(vec![api, jobs, part, stranger], Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
    agent
}

async fn booted(agent: &Agent, builder: Builder) -> Harness {
    let harness = agent.boot_of(builder).await;
    first_polled(&harness, "0").await;
    harness
}

async fn hosted(harness: &Harness, name: &str, uid: u32) -> String {
    let id = Id::generate().to_string();
    let account = harness.fixtures().accounts.a1;
    run(
        harness.db(),
        &format!("INSERT INTO hosting_user (id, account_id, name, uid, home, shell, state, created_at, updated_at) VALUES ('{id}', '{account}', '{name}', {uid}, '/var/www/{name}', false, 'active', now(), now())"),
    )
    .await;
    id
}

async fn asked(harness: &Harness, name: &str, user: &str, port: &str, domain: &str) -> Value {
    json!({
        "container": id_of(harness, "container", name).await,
        "domain": domain,
        "port": port,
        "user": user,
    })
}

async fn error(harness: &Harness, func: &str, params: Value) -> CallError {
    let reply = harness.call(Who::Admin, func, params).await;
    reply
        .error()
        .unwrap_or_else(|| panic!("{func} answered {:?}", reply.data()))
        .clone()
}

async fn on_field(harness: &Harness, func: &str, params: Value) -> (String, String) {
    let error = error(harness, func, params).await;
    let field = error.fields.first().unwrap_or_else(|| panic!("{error:?}"));
    (field.path.clone(), field.key.clone().unwrap_or_default())
}

fn at(field: &str, key: &str) -> (String, String) {
    (field.to_owned(), key.to_owned())
}

async fn ports(harness: &Harness, name: &str) -> Vec<Value> {
    let id = id_of(harness, "container", name).await;
    let page = data(harness, LIST, json!({ "scope": { "container": id } })).await;
    page["data"].as_array().expect("rows").clone()
}

fn can(row: &Value) -> [bool; 3] {
    ["canPublish", "canEdit", "canUnpublish"].map(|name| row[name].as_bool().expect("a right"))
}

#[tokio::test]
async fn a_port_is_published_once_moved_and_unpublished_and_keeps_its_container() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;

    let before = ports(&harness, "api").await;
    let shown: Vec<&Value> = before.iter().map(|row| &row["port"]).collect();
    assert_eq!(shown, ["80/tcp", "81/tcp", "3306/tcp", "9000/tcp"]);
    assert_eq!(
        before.iter().map(can).collect::<Vec<_>>(),
        [
            [true, false, false],
            [true, false, false],
            [false; 3],
            [false; 3]
        ]
    );

    let wanted = asked(&harness, "api", &user, "80/tcp", DOMAIN).await;
    let first = data(&harness, CREATE, wanted.clone()).await;
    let again = data(&harness, CREATE, wanted.clone()).await;
    assert_eq!(first["id"], again["id"]);
    assert_eq!(
        rows(&harness, PUBLISHED).await,
        ["shop.example 80 http://127.0.0.1:8081"]
    );
    assert_eq!(
        rows(&harness, SITES).await,
        ["shop.example http://127.0.0.1:8081"]
    );
    let origin = format!(
        "SELECT count(*)::text FROM hosting_site s JOIN containers_publication p ON p.site_id = s.id WHERE s.origin = 'containers:' || p.id AND p.id = '{}'",
        first["id"].as_str().expect("an id")
    );
    assert_eq!(rows(&harness, &origin).await, ["1"]);

    let row = ports(&harness, "api").await.remove(0);
    assert_eq!(row["publication"], first["id"]);
    assert_eq!(row["domain"], json!(DOMAIN));
    assert_eq!(can(&row), [false, true, true]);

    let mut other = wanted.clone();
    other["domain"] = json!("other.example");
    assert_eq!(
        on_field(&harness, CREATE, other).await,
        at("port", "containers.publication.error.published")
    );
    let taken = asked(&harness, "jobs", &user, "80/tcp", DOMAIN).await;
    assert_eq!(
        on_field(&harness, CREATE, taken).await,
        at("domain", "hosting.site.error.exists")
    );

    let api = json!({ "id": id_of(&harness, "container", "api").await });
    let kept = error(&harness, REMOVE, api.clone()).await;
    assert_eq!(kept.key, "containers.publication.error.unpublish_first");
    assert_eq!(kept.params["domain"], json!(DOMAIN));

    data(
        &harness,
        EDIT,
        json!({ "id": first["id"], "port": "81/tcp" }),
    )
    .await;
    assert_eq!(
        rows(&harness, PUBLISHED).await,
        ["shop.example 81 http://127.0.0.1:8082"]
    );
    assert_eq!(
        rows(&harness, SITES).await,
        ["shop.example http://127.0.0.1:8082"]
    );

    data(&harness, DELETE, json!({ "id": first["id"] })).await;
    assert!(rows(&harness, PUBLISHED).await.is_empty());
    assert!(rows(&harness, SITES).await.is_empty());
    data(&harness, REMOVE, api).await;
    harness.finish().await;
}

#[tokio::test]
async fn what_a_website_cannot_lead_to_is_refused_on_its_field_and_leaves_nothing() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let nobody = data(&harness, DEFAULTS, json!({})).await;
    assert_eq!(nobody["user"], Value::Null);
    assert!(nobody["noUser"].is_string());
    let user = hosted(&harness, "alice", 30001).await;
    let sole = data(&harness, DEFAULTS, json!({})).await;
    assert_eq!(sole["user"], json!(user));
    assert_eq!(sole["noUser"], Value::Null);

    for (name, port, field, key) in [
        (
            "api",
            "53/udp",
            "port",
            "containers.publication.error.port_tcp",
        ),
        ("api", "3306/tcp", "port", "hosting.site.error.target"),
        (
            "api",
            "9000/tcp",
            "port",
            "containers.publication.error.port_address",
        ),
        (
            "api",
            "8080/tcp",
            "port",
            "containers.publication.error.port_missing",
        ),
        (
            "stranger",
            "80/tcp",
            "container",
            "containers.publication.error.foreign",
        ),
        (
            "part",
            "80/tcp",
            "container",
            "containers.publication.error.in_stack",
        ),
    ] {
        let wanted = asked(&harness, name, &user, port, DOMAIN).await;
        assert_eq!(
            on_field(&harness, CREATE, wanted).await,
            at(field, key),
            "{name} {port}"
        );
    }
    for name in ["stranger", "part"] {
        assert_eq!(can(&ports(&harness, name).await[0]), [false; 3], "{name}");
    }
    let unknown = Id::generate().to_string();
    let wanted = asked(&harness, "api", &unknown, "80/tcp", DOMAIN).await;
    assert_eq!(
        on_field(&harness, CREATE, wanted.clone()).await,
        at("user", "containers.publication.error.user")
    );
    let mut nobody = wanted;
    nobody.as_object_mut().expect("an object").remove("user");
    assert_eq!(on_field(&harness, CREATE, nobody).await.0, "user");
    assert!(rows(&harness, PUBLISHED).await.is_empty());
    assert!(rows(&harness, SITES).await.is_empty());

    let api = id_of(&harness, "container", "api").await;
    let offered = data(&harness, PORTS, json!({ "scope": { "container": api } })).await;
    let offered: Vec<&Value> = offered["data"]
        .as_array()
        .expect("choices")
        .iter()
        .map(|choice| &choice["value"])
        .collect();
    assert_eq!(offered, ["80/tcp", "81/tcp"]);
    let missing = error(&harness, LIST, json!({ "scope": { "container": "none" } })).await;
    assert_eq!(missing.key, "keel.error.not_found");
    harness.finish().await;
}

#[tokio::test]
async fn a_website_deleted_by_hand_takes_its_publication_with_it() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let wanted = asked(&harness, "api", &user, "80/tcp", DOMAIN).await;
    data(&harness, CREATE, wanted).await;
    let site = rows(&harness, "SELECT id FROM hosting_site").await;
    data(&harness, "hosting.site.delete", json!({ "ids": site })).await;
    assert!(rows(&harness, PUBLISHED).await.is_empty());
    let row = ports(&harness, "api").await.remove(0);
    assert_eq!(row["publication"], Value::Null);
    assert_eq!(can(&row), [true, false, false]);
    harness.finish().await;
}

#[tokio::test]
async fn a_token_for_containers_alone_does_not_reach_the_websites() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let mut token = harness.principal(Who::Admin).clone();
    token.scope = Scope::Functions(vec!["containers.*".to_owned()]);
    let refused = async |func: &str, params: Value| {
        let reply = harness.call_as_principal(&token, func, params).await;
        let error = reply
            .error()
            .unwrap_or_else(|| panic!("{func} answered {:?}", reply.data()));
        (error.key.clone(), error.params["function"].clone())
    };
    let first = asked(&harness, "api", &user, "80/tcp", DOMAIN).await;
    assert_eq!(
        refused(CREATE, first.clone()).await,
        (TOKEN_SCOPE.to_owned(), json!("hosting.site.publish"))
    );
    assert!(rows(&harness, PUBLISHED).await.is_empty());
    assert!(rows(&harness, SITES).await.is_empty());

    data(&harness, CREATE, first).await;
    let id = rows(&harness, PUBLICATION).await.remove(0);
    assert_eq!(
        refused(EDIT, json!({ "id": id, "port": "81/tcp" })).await,
        (TOKEN_SCOPE.to_owned(), json!("hosting.site.retarget"))
    );
    assert_eq!(
        refused(DELETE, json!({ "id": id })).await,
        (TOKEN_SCOPE.to_owned(), json!("hosting.site.unpublish"))
    );
    assert_eq!(
        rows(&harness, PUBLISHED).await,
        ["shop.example 80 http://127.0.0.1:8081"]
    );
    let api = id_of(&harness, "container", "api").await;
    let scope = json!({ "scope": { "container": api } });
    let reply = harness.call_as_principal(&token, LIST, scope).await;
    let page = reply.data().expect("the ports");
    for row in page["data"].as_array().expect("rows") {
        assert_eq!(can(row), [false; 3], "{row}");
    }
    assert_eq!(page["data"][0]["url"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn while_the_web_server_is_off_nothing_is_published_or_moved_and_only_unpublishing_stays() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let first = asked(&harness, "api", &user, "80/tcp", DOMAIN).await;
    data(&harness, CREATE, first).await;
    let id = rows(&harness, PUBLICATION).await.remove(0);
    let off = json!({ "ids": ["hosting.site"], "hide": true });
    data(&harness, crate::OFF, off).await;
    eventually("the component is off", async || {
        harness
            .registry()
            .components()
            .off()
            .contains("hosting.site")
    })
    .await;

    let second = asked(&harness, "api", &user, "81/tcp", "next.example").await;
    for (func, params) in [
        (CREATE, second),
        (EDIT, json!({ "id": id, "port": "81/tcp" })),
    ] {
        let refused = error(&harness, func, params).await;
        assert_eq!(refused.key, COMPONENT_OFF, "{func}");
        assert_eq!(refused.params["component"], json!("hosting.site"));
    }
    assert_eq!(
        rows(&harness, PUBLISHED).await,
        ["shop.example 80 http://127.0.0.1:8081"]
    );
    assert_eq!(
        rows(&harness, SITES).await,
        ["shop.example http://127.0.0.1:8081"]
    );
    let shown = ports(&harness, "api").await;
    assert_eq!(can(&shown[0]), [false, false, true]);
    assert_eq!(shown[0]["url"], Value::Null);
    assert_eq!(can(&shown[1]), [false; 3]);

    data(&harness, DELETE, json!({ "id": id })).await;
    assert!(rows(&harness, PUBLISHED).await.is_empty());
    assert!(rows(&harness, SITES).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn with_keelpanel_off_the_publications_are_shown_and_hold_their_container() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let wanted = asked(&harness, "api", &user, "80/tcp", DOMAIN).await;
    data(&harness, CREATE, wanted).await;
    let database = harness.stop().await;

    let alone = with_panel(transfer.path()).enabled([MANIFEST.id]);
    let harness = agent.boot_on_of(database, alone).await;
    let shown = ports(&harness, "api").await;
    assert_eq!(shown[0]["domain"], json!(DOMAIN));
    assert_eq!(shown[0]["url"], Value::Null);
    for row in &shown {
        assert_eq!(can(row), [false; 3], "{row}");
    }
    let id = shown[0]["publication"].clone();
    let wanted = asked(&harness, "api", &user, "81/tcp", "next.example").await;
    for (func, params) in [
        (CREATE, wanted),
        (EDIT, json!({ "id": id, "port": "81/tcp" })),
        (DELETE, json!({ "id": id })),
    ] {
        assert_eq!(
            error(&harness, func, params).await.key,
            HOSTING_OFF,
            "{func}"
        );
    }
    let api = json!({ "id": id_of(&harness, "container", "api").await });
    assert_eq!(
        error(&harness, REMOVE, api).await.key,
        "containers.publication.error.unpublish_first_off"
    );
    assert_eq!(rows(&harness, PUBLICATION).await.len(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn the_list_tells_the_state_of_the_website_its_certificate_and_what_a_port_waits_for() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let account = harness.fixtures().accounts.a1;
    let api = id_of(&harness, "container", "api").await;
    for (name, port, target, state) in [
        ("good", 80, 8081, "active"),
        ("broken", 81, 8082, "error"),
        ("lost", 3000, 8099, "active"),
    ] {
        run(
            harness.db(),
            &format!("INSERT INTO hosting_site (id, account_id, user_id, domain, aliases, root, target, origin, server_config, pool_config, state, error, created_at, updated_at) VALUES ('{name}', '{account}', '{user}', '{name}.example', '[]', '{name}.example', 'http://127.0.0.1:{target}', 'containers:{name}', '', '', '{state}', 'connect() to 192.0.2.7 failed', now(), now())"),
        )
        .await;
        run(
            harness.db(),
            &format!("INSERT INTO containers_publication (id, server_id, container, port, domain, site_id, account_id, user_id, target, state, created_at, updated_at) SELECT '{name}', server_id, name, {port}, '{name}.example', '{name}', '{account}', '{user}', 'http://127.0.0.1:{target}', 'active', now(), now() FROM containers_container WHERE id = '{api}'"),
        )
        .await;
    }
    run(
        harness.db(),
        &format!("INSERT INTO hosting_certificate (id, account_id, site_id, domain, kind, state, not_after, created_at, updated_at) VALUES ('c', '{account}', 'good', 'good.example', 'acme', 'active', '2026-03-01T00:00:00Z', now(), now())"),
    )
    .await;

    let shown = ports(&harness, "api").await;
    let told = |row: &Value| {
        ["port", "state", "certificate", "url"].map(|name| row[name].as_str().map(str::to_owned))
    };
    let expected = |row: [&str; 4]| row.map(|text| Some(text.to_owned()));
    assert_eq!(
        told(&shown[0]),
        expected(["80/tcp", "active", "issued", "https://good.example"])
    );
    assert_eq!(shown[0]["note"], Value::Null);
    assert_eq!(shown[0]["certificateUntil"], json!("2026-03-01T00:00:00Z"));
    assert_eq!(
        told(&shown[1]),
        expected(["81/tcp", "error", "none", "http://broken.example"])
    );
    let note = shown[1]["note"].as_str().expect("a note");
    assert!(!note.contains("192.0.2.7"), "{note}");
    let lost = shown.last().expect("the last row");
    assert_eq!(
        told(lost),
        expected(["3000/tcp", "waiting", "none", "http://lost.example"])
    );
    assert_eq!(lost["note"], json!("Waits for port 3000/tcp"));
    assert_eq!(lost["id"], json!(format!("{api}:3000/tcp")));
    harness.finish().await;
}
