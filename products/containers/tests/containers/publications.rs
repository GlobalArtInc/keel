use std::path::Path;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::sdk::system::{Caller, CallerOptions};
use keel::types::{CallError, ErrorCode, Scope, TaskState};
use keel_containers::MANIFEST;
use keel_system::cron::api::{Outcome, owner};
use keel_system::tasks::api::Drain;
use keel_testkit::{Builder, Harness, Who, tokio};

use crate::create::{ended, new_digest, reason};
use crate::support::{
    Agent, Answer, PATIENCE, container, done, eventually, failed, first_polled, hex, id_of,
    listing, own, polled, ran, rows, running,
};
use crate::{REMOTE, composed, data, run};

pub(super) const LIST: &str = "containers.publication.list";
pub(super) const CREATE: &str = "containers.publication.create";
pub(super) const EDIT: &str = "containers.publication.edit";
pub(super) const DELETE: &str = "containers.publication.delete";
const DEFAULTS: &str = "containers.publication.defaults";
const PORTS: &str = "containers.publication.ports";
const FOLLOW: &str = "containers.publication.follow";
const CATCH_UP: &str = "containers.publication.catch_up";
const NEW: &str = "containers.container.create";
const REMOVE: &str = "containers.container.remove";
const PREVIEW: &str = "containers.container.remove.preview";
pub(super) const OP_STOP: &str = "containers.stop";
pub(super) const OP_REMOVE: &str = "containers.remove";
const START: &str = "containers.container.start";
const UPDATE: &str = "containers.container.update";
const RESTART: &str = "containers.container.restart";
pub(super) const REVERT: &str = "containers.container.revert";
pub(super) const OP_REVERT: &str = "containers.update.revert";
pub(super) const DOMAIN: &str = "shop.example";
pub(super) const PUBLISHED: &str = "SELECT domain || ' ' || port || ' ' || target FROM containers_publication WHERE state <> 'leaving' ORDER BY domain";
pub(super) const LEFT: &str =
    "SELECT state || ' ' || (gone_at IS NOT NULL)::text FROM containers_publication";
const WAITS: &str = "SELECT state FROM task_job WHERE state = 'running' AND message = 'containers.container.progress.unpublish'";
pub(super) const OPERATIONS: &str = "SELECT id FROM containers_operation";
const RUNS: &str =
    "SELECT id::text FROM task_job WHERE function = 'containers.container.operation.run'";
pub(super) const PUBLICATION: &str = "SELECT id FROM containers_publication";
pub(super) const SITES: &str =
    "SELECT domain || ' ' || target FROM hosting_site WHERE state <> 'removing' ORDER BY domain";
const HELD: &str = "SELECT port || ' ' || container || ' ' || domain FROM containers_publication_port ORDER BY port";
const MOVES: &str =
    "SELECT count(*)::text FROM keel_outbox WHERE type = 'containers.publication.changed'";
pub(super) const LEAVE: &str = "UPDATE containers_publication SET state = 'leaving'";
const COMPONENT_OFF: &str = "keel.error.component_off";
pub(super) const TOKEN_SCOPE: &str = "keel.error.token_scope";
const NO_ZONE: &str = "hosting.site.error.no_zone";
const ZONE_OF_ACCOUNT: &str = "hosting.site.error.zone_of_account";
const RECORDS: &str = "SELECT z.name || ' ' || r.name || ' ' || r.type || ' ' || r.value FROM dns_record r JOIN dns_zone z ON z.id = r.zone_id";
const HOSTING_OFF: &str = "containers.publication.error.hosting_off";
pub(super) const PORT_PUBLISHED: &str = "containers.publication.error.port_published";
pub(super) const PORT_LEAVING: &str = "containers.publication.error.port_leaving";
pub(super) const STILL_LEAVING: &str = "containers.publication.error.still_leaving";
pub(super) const STILL_LEAVING_OFF: &str = "containers.publication.error.still_leaving_off";
pub(super) const SERVER_PORT_RESTS: &str = "containers.publication.error.server_port_rests";
const SERVER_PORT_RESTS_OFF: &str = "containers.publication.error.server_port_rests_off";
pub(super) const SERVER_PORT_TAKEN: &str = "containers.publication.error.server_port_taken";
pub(super) const UNPUBLISH_FIRST: &str = "containers.publication.error.unpublish_first";
const UNPUBLISH_FIRST_OFF: &str = "containers.publication.error.unpublish_first_off";
const UNPUBLISH_FIRST_WEB_OFF: &str = "containers.publication.error.unpublish_first_web_off";
pub(super) const IN_PROGRESS: &str = "containers.failed.in_progress";
const NOT_OFFERED: &str = "containers.container.error.not_offered";
const RECREATED: &str = "containers.container.error.recreated";
pub(super) const PORTS_CHANGED: &str = "containers.container.error.ports_changed";
pub(super) const CANCELLED: &str = "containers.container.error.cancelled";
const UNCONFIRMED: &str = "containers.publication.error.address_unconfirmed";
const ADDRESS_CHANGED: &str = "containers.publication.error.address_changed";
pub(super) const PANEL_UNKNOWN: &str = "containers.publication.error.panel_unknown";
const PORT_ADDRESS: &str = "containers.publication.error.port_address";
const PORT_TAKEN: &str = "containers.refusal.port_taken";
const LONGER_THAN_A_LOOK: Duration = Duration::from_millis(1500);

pub(super) fn with_panel(transfer: &Path) -> Builder {
    composed()
        .product(&keel_panel::MANIFEST)
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::settings::MODULE)
        .module(&keel_system::stats::MODULE)
        .module(&keel_system::backup::MODULE)
        .section("hosting", json!({ "transfer_dir": transfer }))
}

fn with_dns(transfer: &Path) -> Builder {
    with_panel(transfer).product(&keel_dns::MANIFEST)
}

fn recorded(mut wanted: Value, domain: &str) -> Value {
    wanted["domain"] = json!(domain);
    wanted["dnsRecord"] = json!(true);
    wanted["ip"] = json!("192.0.2.1");
    wanted
}

pub(super) fn port(address: &str, server_port: u16, container_port: &str) -> Value {
    json!({ "address": address, "server_port": server_port, "container_port": container_port })
}

fn opened(server_port: u16, inside: u16) -> Value {
    json!({
        "address": "127.0.0.1", "server_port": server_port, "container_port": inside,
        "protocol": "tcp",
    })
}

pub(super) fn remembers(agent: &Agent, mut one: Value, previous: Value) {
    let described = |ports: Value| {
        json!({
            "name": one["name"], "image": { "reference": one["image"] }, "restart": "always",
            "ports": ports,
        })
    };
    let spec = described(json!([]));
    let previous = match previous {
        Value::Null => Value::Null,
        ports => described(ports),
    };
    one["spec"] = spec;
    one["previous"] = previous;
    one["mounts"] = json!([]);
    agent.answers("containers.get", Answer::Gives(one));
}

fn updated(previous: Value) -> Agent {
    let agent = docker();
    let mut api = own("api", 'a', true, 1);
    api["record"]["has_previous"] = json!(true);
    api["ports"] = json!([port("127.0.0.1", 8081, "80/tcp")]);
    let mut jobs = own("jobs", 'b', true, 2);
    jobs["ports"] = json!([port("127.0.0.1", 8083, "80/tcp")]);
    let all = listing(vec![api.clone(), jobs], Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
    remembers(&agent, api, previous);
    agent
}

async fn not_returned(harness: &Harness, agent: &Agent, wanted: Value) -> CallError {
    let refused = error(harness, REVERT, wanted).await;
    assert!(agent.asked(OP_REVERT).is_empty());
    assert!(rows(harness, OPERATIONS).await.is_empty());
    refused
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
    let mut stranger = container("stranger", 'd', "foreign", true);
    stranger["ports"] = json!([port("127.0.0.1", 8085, "80/tcp")]);
    let all = listing(vec![api, jobs, stranger], Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
    agent.answers(OP_REMOVE, done(json!({ "container": 1 })));
    agent
}

fn serves(agent: &Agent, containers: &[(&str, Value)]) {
    let containers = containers.iter().zip(['a', 'b']).zip(1..);
    let containers = containers.map(|(((name, port), digit), number)| {
        let mut one = own(name, digit, true, number);
        one["ports"] = json!([port]);
        one
    });
    let all = listing(containers.collect(), Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
}

fn api_on(agent: &Agent, server_port: u16) {
    api_is(agent, true, &[server_port]);
}

fn api_is(agent: &Agent, running: bool, server_ports: &[u16]) {
    let mut api = own("api", 'a', running, 1);
    let ports = server_ports.iter();
    api["ports"] = ports.map(|at| port("127.0.0.1", *at, "80/tcp")).collect();
    let all = listing(vec![api], Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
}

pub(super) async fn tried(harness: &Harness) {
    eventually("the websites are given to nginx", async || {
        let waiting = "SELECT id FROM hosting_site WHERE state = 'pending'";
        rows(harness, waiting).await.is_empty()
    })
    .await;
}

async fn works(harness: &Harness) {
    tried(harness).await;
    let active = "UPDATE hosting_site SET state = 'active', error = NULL";
    run(harness.db(), active).await;
}

pub(super) async fn leads_to(harness: &Harness, server_port: u16) {
    let site = format!("shop.example http://127.0.0.1:{server_port}");
    eventually("the website leads to the port", async || {
        rows(harness, SITES).await == [site.as_str()]
    })
    .await;
    assert_eq!(
        rows(harness, PUBLISHED).await,
        [format!("shop.example 80 http://127.0.0.1:{server_port}")]
    );
}

async fn stays_on(harness: &Harness, server_port: u16) {
    assert_eq!(ran(harness, CATCH_UP).await, Outcome::Ok);
    leads_to(harness, server_port).await;
}

fn new_on(name: &str, server_port: u16) -> Value {
    json!({ "image": "nginx", "name": name, "port": 80, "serverPort": server_port })
}

async fn refused_on(harness: &Harness, server_port: u16) -> String {
    let refused = error(harness, NEW, new_on("next", server_port)).await;
    let field = refused.fields.first().expect("a field");
    assert_eq!(field.path, "serverPort");
    assert_eq!(field.params["domain"], json!(DOMAIN));
    field.key.clone().expect("a key")
}

async fn note(harness: &Harness) -> String {
    let row = ports(harness, "api").await.remove(0);
    assert_eq!(row["state"], json!("waiting"), "{row}");
    row["note"].as_str().expect("a note").to_owned()
}

pub(super) async fn booted(agent: &Agent, builder: Builder) -> Harness {
    let harness = agent.boot_of(builder).await;
    first_polled(&harness, "0").await;
    harness
}

pub(super) async fn hosted(harness: &Harness, name: &str, uid: u32) -> String {
    let id = Id::generate().to_string();
    let account = harness.fixtures().accounts.a1;
    run(
        harness.db(),
        &format!("INSERT INTO hosting_user (id, account_id, name, uid, home, shell, state, confirmed, created_at, updated_at) VALUES ('{id}', '{account}', '{name}', {uid}, '/var/www/{name}', false, 'active', true, now(), now())"),
    )
    .await;
    id
}

async fn published(harness: &Harness) -> (String, Value) {
    let user = hosted(harness, "alice", 30001).await;
    let wanted = asked(harness, "api", &user, "80/tcp", DOMAIN).await;
    data(harness, CREATE, wanted.clone()).await;
    tried(harness).await;
    (rows(harness, PUBLICATION).await.remove(0), wanted)
}

async fn published_twice(harness: &Harness) {
    let (_, mut second) = published(harness).await;
    second["port"] = json!("81/tcp");
    second["domain"] = json!("next.example");
    data(harness, CREATE, second).await;
    tried(harness).await;
}

pub(super) async fn web_off(harness: &Harness) {
    let off = json!({ "ids": ["hosting.site"], "hide": true });
    data(harness, crate::OFF, off).await;
    eventually("the component is off", async || {
        harness
            .registry()
            .components()
            .off()
            .contains("hosting.site")
    })
    .await;
}

pub(super) async fn finished(harness: &Harness) {
    finished_where(harness, "true").await;
}

pub(super) async fn finished_on(harness: &Harness, domain: &str) {
    finished_where(harness, &format!("domain = '{domain}'")).await;
}

async fn finished_where(harness: &Harness, which: &str) {
    let site = rows(
        harness,
        &format!("SELECT id FROM hosting_site WHERE {which}"),
    )
    .await;
    run(
        harness.db(),
        &format!(
            "UPDATE hosting_site SET state = 'removing', target = NULL, taken_down = true WHERE {which}"
        ),
    )
    .await;
    data(harness, "hosting.site.delete", json!({ "ids": site })).await;
}

async fn account_deleted(harness: &Harness) -> TaskState {
    let account = json!({ "id": harness.fixtures().accounts.a1 });
    let queued = data(harness, "keel.account.delete", account).await;
    let task: Id = queued["task"]["id"]
        .as_str()
        .expect("the task")
        .parse()
        .expect("an id");
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    tokio::time::timeout(PATIENCE, drain.wait(task))
        .await
        .expect("the job ends in time")
        .expect("the state is read")
}

async fn kept(harness: &Harness, name: &str) -> String {
    error(harness, REMOVE, picked(harness, name).await)
        .await
        .key
}

async fn picked(harness: &Harness, name: &str) -> Value {
    json!({ "id": id_of(harness, "container", name).await })
}

async fn confirmed(harness: &Harness, name: &str) -> Value {
    let mut wanted = picked(harness, name).await;
    wanted["unpublish"] = json!(true);
    wanted
}

pub(super) async fn withdrawing(harness: &Harness) {
    eventually("the removal waits for the websites", async || {
        rows(harness, WAITS).await == ["running"]
    })
    .await;
}

pub(super) async fn waits(harness: &Harness, agent: &Agent) {
    withdrawing(harness).await;
    tokio::time::sleep(LONGER_THAN_A_LOOK).await;
    assert!(agent.order(&[OP_STOP, OP_REMOVE]).is_empty());
}

async fn removed(harness: &Harness, agent: &Agent) {
    eventually("the server is asked to delete the container", async || {
        !agent.asked(OP_REMOVE).is_empty()
    })
    .await;
    let mut asked = agent.asked(OP_REMOVE);
    assert_eq!(asked.len(), 1);
    assert!(asked[0]["op"].take().is_string());
    assert_eq!(
        asked[0],
        json!({ "op": null, "container": { "id": hex('a') } })
    );
    assert!(rows(harness, PUBLICATION).await.is_empty());
}

pub(super) async fn asked(
    harness: &Harness,
    name: &str,
    user: &str,
    port: &str,
    domain: &str,
) -> Value {
    json!({
        "container": id_of(harness, "container", name).await,
        "domain": domain,
        "port": port,
        "user": user,
    })
}

async fn far_api(harness: &Harness) {
    run(harness.db(), REMOTE).await;
    run(
        harness.db(),
        "INSERT INTO containers_container (id, server_id, name, image, kind, shared_ids, status, running, ports, created_at, updated_at) SELECT 'far', 'zz-silent', name, image, kind, shared_ids, status, running, ports, now(), now() FROM containers_container WHERE name = 'api'",
    )
    .await;
}

async fn far_ports(harness: &Harness, address: &str, server_ports: [u16; 2]) {
    let [first, second] = server_ports;
    let ports = json!([
        port(address, first, "80/tcp"),
        port(address, second, "81/tcp")
    ]);
    let sql = format!("UPDATE containers_container SET ports = '{ports}' WHERE id = 'far'");
    run(harness.db(), &sql).await;
}

async fn far_names(harness: &Harness, told: &str, confirmed: &str, panel_known: bool) {
    let sql = format!(
        "UPDATE containers_server SET state = 'connected', site_told = nullif('{told}', ''), site_address = nullif('{confirmed}', ''), panel_known = {panel_known} WHERE id = 'zz-silent'"
    );
    run(harness.db(), &sql).await;
}

pub(super) async fn error(harness: &Harness, func: &str, params: Value) -> CallError {
    let reply = harness.call(Who::Admin, func, params).await;
    reply
        .error()
        .unwrap_or_else(|| panic!("{func} answered {:?}", reply.data()))
        .clone()
}

pub(super) async fn on_field(harness: &Harness, func: &str, params: Value) -> (String, String) {
    let error = error(harness, func, params).await;
    let field = error.fields.first().unwrap_or_else(|| panic!("{error:?}"));
    (field.path.clone(), field.key.clone().unwrap_or_default())
}

pub(super) fn at(field: &str, key: &str) -> (String, String) {
    (field.to_owned(), key.to_owned())
}

pub(super) async fn ports(harness: &Harness, name: &str) -> Vec<Value> {
    let id = id_of(harness, "container", name).await;
    let page = data(harness, LIST, json!({ "scope": { "container": id } })).await;
    page["data"].as_array().expect("rows").clone()
}

pub(super) fn can(row: &Value) -> [bool; 3] {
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

    let api = picked(&harness, "api").await;
    let kept = error(&harness, REMOVE, api.clone()).await;
    assert_eq!(kept.key, UNPUBLISH_FIRST);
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
    assert_eq!(rows(&harness, HELD).await, ["8081 api shop.example"]);

    data(&harness, DELETE, json!({ "id": first["id"] })).await;
    assert!(rows(&harness, PUBLISHED).await.is_empty());
    assert!(rows(&harness, SITES).await.is_empty());
    data(&harness, REMOVE, api).await;
    waits(&harness, &agent).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_unpublished_port_holds_its_container_until_a_minute_after_the_website_is_gone() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let (id, wanted) = published(&harness).await;
    data(&harness, DELETE, json!({ "id": id })).await;
    assert_eq!(rows(&harness, LEFT).await, ["leaving false"]);
    let row = ports(&harness, "api").await.remove(0);
    assert_eq!(row["publication"], Value::Null);
    assert_eq!(row["domain"], Value::Null);
    assert_eq!(can(&row), [false; 3]);
    assert_eq!(
        on_field(&harness, CREATE, wanted).await,
        at("port", PORT_LEAVING)
    );
    harness.clock().advance(TimeDelta::minutes(5));
    assert_eq!(refused_on(&harness, 8081).await, SERVER_PORT_RESTS);

    finished(&harness).await;
    assert_eq!(rows(&harness, LEFT).await, ["leaving true"]);
    let row = ports(&harness, "api").await.remove(0);
    assert_eq!(can(&row), [true, false, false]);
    data(&harness, REMOVE, picked(&harness, "api").await).await;
    harness.clock().advance(TimeDelta::seconds(59));
    waits(&harness, &agent).await;
    assert_eq!(refused_on(&harness, 8081).await, SERVER_PORT_RESTS);
    harness.clock().advance(TimeDelta::seconds(1));
    data(&harness, NEW, new_on("next", 8081)).await;
    removed(&harness, &agent).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_website_lost_without_a_word_is_unpublished_and_its_port_is_published_again() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let (id, mut wanted) = published(&harness).await;
    run(harness.db(), "DELETE FROM hosting_site").await;
    data(&harness, DELETE, json!({ "id": id })).await;
    assert_eq!(rows(&harness, LEFT).await, ["leaving true"]);

    wanted["domain"] = json!("next.example");
    let again = data(&harness, CREATE, wanted).await;
    assert_eq!(again["id"], json!(id));
    assert_eq!(
        rows(&harness, PUBLISHED).await,
        ["next.example 80 http://127.0.0.1:8081"]
    );
    assert_eq!(kept(&harness, "api").await, UNPUBLISH_FIRST);
    harness.finish().await;
}

#[tokio::test]
async fn a_port_whose_website_went_unnoticed_is_published_again_or_rests_for_a_minute() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let (id, wanted) = published(&harness).await;
    run(harness.db(), "DELETE FROM hosting_site").await;
    run(harness.db(), LEAVE).await;
    let again = data(&harness, CREATE, wanted).await;
    assert_eq!(again["id"], json!(id));
    assert_eq!(rows(&harness, LEFT).await, ["active false"]);

    run(harness.db(), "DELETE FROM hosting_site").await;
    run(harness.db(), LEAVE).await;
    data(&harness, REMOVE, picked(&harness, "api").await).await;
    waits(&harness, &agent).await;
    assert_eq!(rows(&harness, LEFT).await, ["leaving true"]);
    harness.clock().advance(TimeDelta::seconds(60));
    removed(&harness, &agent).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_container_on_two_domains_is_deleted_with_both_a_minute_after_the_last_is_gone() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published_twice(&harness).await;
    let both = "next.example, shop.example";

    let kept = error(&harness, REMOVE, picked(&harness, "api").await).await;
    assert_eq!(kept.key, UNPUBLISH_FIRST);
    assert_eq!(kept.params["domain"], json!(both));
    assert_eq!(rows(&harness, PUBLISHED).await.len(), 2);
    assert_eq!(rows(&harness, SITES).await.len(), 2);

    let preview = data(&harness, PREVIEW, picked(&harness, "api").await).await;
    let banner = preview["banner"].as_str().expect("a banner");
    assert!(banner.contains(both), "{banner}");
    assert_eq!(preview["items"], json!(["api"]));
    assert_eq!(preview["option"]["param"], json!("unpublish"));
    assert_eq!(preview["option"]["always"], json!(true));
    let preview = data(&harness, PREVIEW, picked(&harness, "jobs").await).await;
    assert!(preview["text"].is_string());
    assert_eq!(preview["banner"], Value::Null);
    assert_eq!(preview["option"], Value::Null);

    data(&harness, REMOVE, confirmed(&harness, "api").await).await;
    assert!(rows(&harness, PUBLISHED).await.is_empty());
    assert!(rows(&harness, SITES).await.is_empty());
    waits(&harness, &agent).await;
    finished(&harness).await;
    harness.clock().advance(TimeDelta::seconds(59));
    waits(&harness, &agent).await;
    harness.clock().advance(TimeDelta::seconds(1));
    removed(&harness, &agent).await;
    ended(&harness, REMOVE, "done").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_removal_the_server_cannot_do_gives_back_every_website_already_withdrawn() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published_twice(&harness).await;
    let published = rows(&harness, PUBLISHED).await;
    let sites = rows(&harness, SITES).await;
    assert_eq!((published.len(), sites.len()), (2, 2));
    agent.answers("containers.engine.info", Answer::Silent);
    polled(&harness).await;
    polled(&harness).await;

    assert_eq!(kept(&harness, "api").await, UNPUBLISH_FIRST);
    let api = confirmed(&harness, "api").await;
    assert_eq!(error(&harness, REMOVE, api).await.key, NOT_OFFERED);
    assert_eq!(rows(&harness, PUBLISHED).await, published);
    assert_eq!(rows(&harness, SITES).await, sites);
    assert!(rows(&harness, OPERATIONS).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_website_that_does_not_go_keeps_the_container_and_a_later_try_deletes_it() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    data(&harness, REMOVE, confirmed(&harness, "api").await).await;
    waits(&harness, &agent).await;
    harness.clock().advance(TimeDelta::minutes(10));
    ended(&harness, REMOVE, "failed").await;
    let told = reason(&harness).await;
    assert_eq!(told["key"], json!(STILL_LEAVING));
    assert_eq!(told["params"]["domain"], json!(DOMAIN));
    assert!(agent.asked(OP_REMOVE).is_empty());

    finished(&harness).await;
    harness.clock().advance(TimeDelta::seconds(60));
    data(&harness, REMOVE, picked(&harness, "api").await).await;
    removed(&harness, &agent).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_token_deletes_a_published_container_only_with_masks_for_all_that_goes() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    let api = confirmed(&harness, "api").await;
    let mut token = harness.principal(Who::Admin).clone();
    for (masks, function) in [
        (vec!["containers.*"], "hosting.site.unpublish"),
        (vec!["containers.container.*", "hosting.*"], DELETE),
    ] {
        token.scope = Scope::Functions(masks.into_iter().map(str::to_owned).collect());
        let reply = harness.call_as_principal(&token, REMOVE, api.clone()).await;
        let refused = reply.error().expect("the token lacks a mask");
        assert_eq!(refused.key, TOKEN_SCOPE);
        assert_eq!(refused.params["function"], json!(function));
        assert_eq!(rows(&harness, PUBLISHED).await.len(), 1);
        assert_eq!(rows(&harness, SITES).await.len(), 1);
        assert!(rows(&harness, OPERATIONS).await.is_empty());
    }

    let api = picked(&harness, "api").await;
    let of_containers = "containers.container.*".to_owned();
    for (scope, is_named) in [
        (Scope::Functions(vec![of_containers.clone()]), false),
        (Scope::Functions(vec![of_containers, LIST.to_owned()]), true),
        (Scope::ReadOnly, true),
    ] {
        token.scope = scope;
        let reply = harness
            .call_as_principal(&token, PREVIEW, api.clone())
            .await;
        let preview = reply.data().expect("the preview");
        assert!(preview["text"].is_string());
        assert_eq!(preview.to_string().contains(DOMAIN), is_named, "{preview}");
        assert_eq!(preview["banner"].is_string(), is_named, "{preview}");
        assert_eq!(preview["option"].is_object(), is_named, "{preview}");
    }
    token.scope = Scope::Functions(vec!["containers.container.*".to_owned()]);
    let reply = harness.call_as_principal(&token, REMOVE, api).await;
    assert_eq!(reply.error().expect("a refusal").key, UNPUBLISH_FIRST);
    harness.finish().await;
}

#[tokio::test]
async fn a_removal_that_waits_goes_on_after_a_restart() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    data(&harness, REMOVE, confirmed(&harness, "api").await).await;
    waits(&harness, &agent).await;
    let database = harness.stop().await;

    let harness = agent
        .boot_on_of(database, with_panel(transfer.path()))
        .await;
    waits(&harness, &agent).await;
    finished(&harness).await;
    harness.clock().advance(TimeDelta::seconds(60));
    removed(&harness, &agent).await;
    ended(&harness, REMOVE, "done").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_container_created_again_outside_while_its_removal_waits_is_not_deleted() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    data(&harness, REMOVE, confirmed(&harness, "api").await).await;
    waits(&harness, &agent).await;
    let again = listing(vec![container("api", 'f', "foreign", false)], Vec::new());
    agent.answers("containers.list", Answer::Gives(again));
    let database = harness.stop().await;

    let harness = agent
        .boot_on_of(database, with_panel(transfer.path()))
        .await;
    waits(&harness, &agent).await;
    finished(&harness).await;
    harness.clock().advance(TimeDelta::seconds(60));
    ended(&harness, REMOVE, "failed").await;
    assert_eq!(reason(&harness).await["key"], json!(RECREATED));
    assert!(agent.asked(OP_REMOVE).is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_removal_that_waits_lets_nothing_else_in_and_can_be_cancelled() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let (_, wanted) = published(&harness).await;
    let api = confirmed(&harness, "api").await;
    let accepted = data(&harness, REMOVE, api.clone()).await;
    waits(&harness, &agent).await;
    assert_eq!(error(&harness, REMOVE, api).await.key, IN_PROGRESS);
    assert_eq!(
        on_field(&harness, CREATE, wanted).await,
        at("container", "containers.publication.error.leaving")
    );

    finished(&harness).await;
    let task = json!({ "id": accepted["task"]["id"] });
    data(&harness, "task.cancel", task).await;
    harness.clock().advance(TimeDelta::seconds(60));
    ended(&harness, REMOVE, "cancelled").await;
    assert_eq!(reason(&harness).await["key"], json!(CANCELLED));
    assert!(agent.asked(OP_REMOVE).is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn what_is_left_of_a_publication_goes_without_its_container_too() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    run(harness.db(), "DELETE FROM hosting_site").await;
    let orphaned = "UPDATE containers_publication SET state = 'leaving', container = 'none'";
    run(harness.db(), orphaned).await;
    assert_eq!(ran(&harness, CATCH_UP).await, Outcome::Ok);
    assert_eq!(rows(&harness, LEFT).await, ["leaving true"]);
    harness.clock().advance(TimeDelta::seconds(60));
    assert_eq!(ran(&harness, CATCH_UP).await, Outcome::Ok);
    assert!(rows(&harness, PUBLICATION).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_deleted_container_whose_row_is_still_there_is_not_published() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let wanted = asked(&harness, "api", &user, "80/tcp", DOMAIN).await;
    run(
        harness.db(),
        "INSERT INTO containers_operation (id, server_id, function, name, op, args, state, object, created_at, updated_at) SELECT 'removed', server_id, 'containers.container.remove', name, 'containers.remove', '{}', 'done', 'container:' || id, seen_at, seen_at + interval '1 second' FROM containers_container WHERE name = 'api'",
    )
    .await;
    assert_eq!(
        on_field(&harness, CREATE, wanted).await,
        at("container", "containers.publication.error.leaving")
    );
    harness.finish().await;
}

#[tokio::test]
async fn whatever_has_the_name_of_a_published_container_waits_for_the_domain_to_be_taken_off() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let (_, mut wanted) = published(&harness).await;
    let mut changed = own("api", 'a', false, 1);
    changed["kind"] = json!("foreign");
    let stranger = container("api", 'e', "foreign", false);
    for (mut one, key, note) in [
        (
            changed,
            "containers.publication.error.changed",
            "api was changed outside Keel.",
        ),
        (
            stranger,
            "containers.publication.error.foreign",
            "Another container now has the name api.",
        ),
    ] {
        one["ports"] = json!([port("127.0.0.1", 8081, "80/tcp")]);
        let all = listing(vec![one], Vec::new());
        agent.answers("containers.list", Answer::Gives(all));
        polled(&harness).await;
        assert_eq!(kept(&harness, "api").await, UNPUBLISH_FIRST);
        let row = ports(&harness, "api").await.remove(0);
        assert_eq!(can(&row), [false, false, true]);
        let told = row["note"].as_str().expect("a note");
        assert!(told.starts_with(note), "{told}");
        assert!(told.contains("port 8081 of the server"), "{told}");
        wanted["container"] = json!(id_of(&harness, "container", "api").await);
        assert_eq!(
            on_field(&harness, CREATE, wanted.clone()).await,
            at("container", key)
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_container_of_another_server_is_not_published_and_not_taken_for_its_namesake() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let (_, mut wanted) = published(&harness).await;
    far_api(&harness).await;
    wanted["container"] = json!("far");
    wanted["domain"] = json!("far.example");
    for (told, confirmed, panel_known, key) in [
        ("", "", false, UNCONFIRMED),
        ("10.20.0.5", "", true, UNCONFIRMED),
        ("127.0.0.1", "127.0.0.1", true, UNCONFIRMED),
        ("203.0.113.10", "203.0.113.10", true, UNCONFIRMED),
        ("10.20.0.6", "10.20.0.5", true, ADDRESS_CHANGED),
        ("10.20.0.5", "10.20.0.5", false, PANEL_UNKNOWN),
    ] {
        far_names(&harness, told, confirmed, panel_known).await;
        assert_eq!(
            on_field(&harness, CREATE, wanted.clone()).await,
            at("container", key),
            "{told} {confirmed}"
        );
    }
    leads_to(&harness, 8081).await;
    let page = data(&harness, LIST, json!({ "scope": { "container": "far" } })).await;
    let shown = page["data"].as_array().expect("rows");
    assert_eq!(shown.len(), 4);
    for row in shown {
        assert_eq!(row["publication"], Value::Null, "{row}");
        assert_eq!(can(row), [false; 3], "{row}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_website_leads_to_the_confirmed_address_of_another_server_and_stays_when_it_changes() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    far_api(&harness).await;
    far_names(&harness, "10.20.0.5", "10.20.0.5", true).await;
    far_ports(&harness, "10.20.0.5", [8081, 8082]).await;
    let mut wanted =
        json!({ "container": "far", "domain": DOMAIN, "port": "80/tcp", "user": user });
    let first = data(&harness, CREATE, wanted.clone()).await;
    tried(&harness).await;
    assert_eq!(
        rows(&harness, SITES).await,
        ["shop.example http://10.20.0.5:8081"]
    );

    far_ports(&harness, "10.20.0.5", [8090, 8082]).await;
    assert_eq!(ran(&harness, CATCH_UP).await, Outcome::Ok);
    let moved = ["shop.example http://10.20.0.5:8090"];
    assert_eq!(rows(&harness, SITES).await, moved);
    assert_eq!(rows(&harness, HELD).await, ["8081 api shop.example"]);

    far_names(&harness, "10.20.0.6", "10.20.0.5", true).await;
    far_ports(&harness, "10.20.0.6", [8090, 8082]).await;
    assert_eq!(ran(&harness, CATCH_UP).await, Outcome::Ok);
    assert_eq!(rows(&harness, SITES).await, moved);
    assert_eq!(
        rows(&harness, PUBLISHED).await,
        ["shop.example 80 http://10.20.0.5:8090"]
    );
    wanted["port"] = json!("81/tcp");
    wanted["domain"] = json!("next.example");
    assert_eq!(
        on_field(&harness, CREATE, wanted).await,
        at("container", ADDRESS_CHANGED)
    );
    let other = json!({ "id": first["id"], "port": "81/tcp" });
    assert_eq!(
        on_field(&harness, EDIT, other).await,
        at("port", ADDRESS_CHANGED)
    );
    let taken = json!({
        "server": "zz-silent", "name": "next", "variables": [], "files": [],
        "file": "services:\n  web:\n    image: nginx:1.29\n    ports: ['8090:80']\n",
    });
    let checked = data(&harness, "containers.stack.check", taken).await;
    let blocked = checked["blocked"].as_array().expect("messages").iter();
    let blocked: Vec<&Value> = blocked.map(|one| &one["key"]).collect();
    assert!(blocked.contains(&&json!(SERVER_PORT_TAKEN)), "{checked}");
    harness.finish().await;
}

fn site_told(agent: &Agent, panel_known: bool) {
    let site = json!({ "addresses": [], "site": "10.20.0.5", "panel_known": panel_known });
    agent.answers("containers.addresses", Answer::Gives(site));
}

#[tokio::test]
async fn a_website_leads_to_the_server_of_the_panel_itself_and_to_the_address_it_tells() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let mut api = own("api", 'a', true, 1);
    api["ports"] = json!([
        port("10.20.0.5", 8081, "80/tcp"),
        port("127.0.0.1", 8082, "81/tcp"),
        port("10.20.0.5", 8083, "82/tcp"),
        port("127.0.0.1", 8084, "82/tcp"),
    ]);
    let all = listing(vec![api.clone()], Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
    site_told(&agent, false);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let wanted =
        async |inside: &str, domain: &str| asked(&harness, "api", &user, inside, domain).await;
    let fit = async || {
        let shown = ports(&harness, "api").await;
        let shown = shown.iter();
        let shown = shown.map(|row| json!([row["address"], row["forWebsites"], row["canPublish"]]));
        shown.collect::<Vec<Value>>()
    };
    let page = async || {
        let page = picked(&harness, "api").await;
        let page = data(&harness, "containers.container.get", page).await;
        let ports = page["ports"].as_array().expect("the ports").iter();
        ports
            .map(|port| port["forWebsites"].as_bool().expect("a mark"))
            .collect::<Vec<bool>>()
    };
    assert_eq!(
        fit().await,
        [
            json!(["10.20.0.5:8081", false, false]),
            json!(["127.0.0.1:8082", true, true]),
            json!(["127.0.0.1:8084", true, true]),
        ]
    );
    assert_eq!(page().await, [false, false, true, true]);
    assert_eq!(
        on_field(&harness, CREATE, wanted("80/tcp", DOMAIN).await).await,
        at("container", PANEL_UNKNOWN)
    );
    data(&harness, CREATE, wanted("81/tcp", "one.example").await).await;
    assert_eq!(
        rows(&harness, SITES).await,
        ["one.example http://127.0.0.1:8082"]
    );

    site_told(&agent, true);
    polled(&harness).await;
    assert_eq!(fit().await[0], json!(["10.20.0.5:8081", true, true]));
    assert_eq!(page().await, [true; 4]);
    data(&harness, CREATE, wanted("80/tcp", DOMAIN).await).await;
    data(&harness, CREATE, wanted("82/tcp", "two.example").await).await;
    assert_eq!(
        rows(&harness, SITES).await,
        [
            "one.example http://127.0.0.1:8082",
            "shop.example http://10.20.0.5:8081",
            "two.example http://127.0.0.1:8084",
        ]
    );

    api["ports"] = json!([
        port("10.20.0.5", 8081, "80/tcp"),
        port("127.0.0.1", 8081, "80/tcp"),
    ]);
    let all = listing(vec![api], Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
    for panel_known in [true, false] {
        site_told(&agent, panel_known);
        polled(&harness).await;
        assert_eq!(
            fit().await[0],
            json!(["10.20.0.5:8081", panel_known, false])
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_server_that_cannot_be_looked_at_does_not_keep_the_websites_of_another_back() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let (_, mut wanted) = published(&harness).await;
    far_api(&harness).await;
    far_names(&harness, "10.20.0.5", "10.20.0.5", true).await;
    far_ports(&harness, "10.20.0.5", [8081, 8082]).await;
    wanted["container"] = json!("far");
    wanted["domain"] = json!("far.example");
    data(&harness, CREATE, wanted).await;
    tried(&harness).await;
    let broken = "UPDATE containers_container SET reasons = '{}' WHERE id = 'far'";
    run(harness.db(), broken).await;
    api_on(&agent, 8090);
    polled(&harness).await;
    assert_eq!(ran(&harness, CATCH_UP).await, Outcome::Ok);
    assert_eq!(
        rows(&harness, PUBLISHED).await,
        [
            "far.example 80 http://10.20.0.5:8081",
            "shop.example 80 http://127.0.0.1:8090",
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_deleted_account_leaves_its_ports_and_they_rest_for_a_minute() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    for table in ["hosting_site", "hosting_user"] {
        run(harness.db(), &format!("DELETE FROM {table}")).await;
    }
    assert_eq!(rows(&harness, LEFT).await, ["active false"]);
    assert_eq!(account_deleted(&harness).await, TaskState::Done);
    eventually("the port is known to be free", async || {
        rows(&harness, LEFT).await == ["leaving true"]
    })
    .await;
    data(&harness, REMOVE, picked(&harness, "api").await).await;
    waits(&harness, &agent).await;
    harness.clock().advance(TimeDelta::seconds(60));
    removed(&harness, &agent).await;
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
        ("api", "9000/tcp", "port", PORT_ADDRESS),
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
    ] {
        let wanted = asked(&harness, name, &user, port, DOMAIN).await;
        assert_eq!(
            on_field(&harness, CREATE, wanted).await,
            at(field, key),
            "{name} {port}"
        );
    }
    assert_eq!(can(&ports(&harness, "stranger").await[0]), [false; 3]);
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
    published(&harness).await;
    let site = rows(&harness, "SELECT id FROM hosting_site").await;
    data(&harness, "hosting.site.delete", json!({ "ids": site })).await;
    assert!(rows(&harness, PUBLISHED).await.is_empty());
    let row = ports(&harness, "api").await.remove(0);
    assert_eq!(row["publication"], Value::Null);
    assert_eq!(can(&row), [false; 3]);
    data(&harness, REMOVE, picked(&harness, "api").await).await;
    waits(&harness, &agent).await;
    finished(&harness).await;
    assert_eq!(rows(&harness, LEFT).await, ["leaving true"]);
    harness.clock().advance(TimeDelta::seconds(60));
    removed(&harness, &agent).await;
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
    web_off(&harness).await;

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
    let api = confirmed(&harness, "api").await;
    let kept = error(&harness, REMOVE, api).await;
    assert_eq!(kept.key, UNPUBLISH_FIRST_WEB_OFF);
    assert_eq!(rows(&harness, SITES).await.len(), 1);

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
    assert_eq!(kept(&harness, "api").await, UNPUBLISH_FIRST_OFF);
    let api = confirmed(&harness, "api").await;
    assert_eq!(error(&harness, REMOVE, api).await.key, UNPUBLISH_FIRST_OFF);
    assert_eq!(account_deleted(&harness).await, TaskState::Failed);
    assert_eq!(rows(&harness, LEFT).await, ["active false"]);
    run(harness.db(), LEAVE).await;
    assert_eq!(kept(&harness, "api").await, STILL_LEAVING_OFF);
    let gone = "UPDATE containers_publication SET gone_at = '2026-01-01T00:00:00Z'";
    run(harness.db(), gone).await;
    data(&harness, REMOVE, picked(&harness, "api").await).await;
    removed(&harness, &agent).await;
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

#[tokio::test]
async fn a_website_follows_its_container_once_and_its_former_port_is_held_for_ten_minutes() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    agent.answers(
        "containers.image.pull",
        failed("containers.failed.engine_refused", json!({})),
    );
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    api_on(&agent, 8090);
    polled(&harness).await;
    leads_to(&harness, 8090).await;
    works(&harness).await;
    stays_on(&harness, 8090).await;
    assert_eq!(rows(&harness, MOVES).await, ["1"]);
    assert_eq!(rows(&harness, HELD).await, ["8081 api shop.example"]);

    assert_eq!(refused_on(&harness, 8081).await, SERVER_PORT_RESTS);
    assert_eq!(refused_on(&harness, 8090).await, SERVER_PORT_TAKEN);
    let none = listing(Vec::new(), Vec::new());
    agent.answers("containers.list", Answer::Gives(none));
    polled(&harness).await;
    data(&harness, NEW, new_on("api", 8081)).await;
    ended(&harness, NEW, "failed").await;

    harness.clock().advance(TimeDelta::minutes(10));
    data(&harness, NEW, new_on("next", 8081)).await;
    ended(&harness, NEW, "failed").await;
    stays_on(&harness, 8090).await;
    assert!(rows(&harness, HELD).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_former_port_is_held_until_the_website_works_on_the_new_one() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    api_on(&agent, 8090);
    polled(&harness).await;
    leads_to(&harness, 8090).await;
    tried(&harness).await;
    harness.clock().advance(TimeDelta::minutes(10));
    assert_eq!(refused_on(&harness, 8081).await, SERVER_PORT_RESTS);
    stays_on(&harness, 8090).await;
    assert_eq!(rows(&harness, HELD).await, ["8081 api shop.example"]);

    works(&harness).await;
    assert_eq!(refused_on(&harness, 8081).await, SERVER_PORT_RESTS);
    harness.clock().advance(TimeDelta::minutes(10));
    data(&harness, NEW, new_on("next", 8081)).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_former_port_is_held_while_the_website_leads_to_its_number_at_a_former_address() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    api_on(&agent, 8090);
    polled(&harness).await;
    leads_to(&harness, 8090).await;
    works(&harness).await;
    let back = "UPDATE hosting_site SET target = 'http://10.20.0.5:8081'";
    run(harness.db(), back).await;
    harness.clock().advance(TimeDelta::minutes(10));
    assert_eq!(refused_on(&harness, 8081).await, SERVER_PORT_RESTS);
    harness.finish().await;
}

#[tokio::test]
async fn a_website_follows_a_stopped_container_only_after_its_start_and_everyone_is_told_so() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    api_is(&agent, false, &[8090]);
    polled(&harness).await;
    stays_on(&harness, 8081).await;
    let told = note(&harness).await;
    assert!(told.contains("follows it by itself while"), "{told}");
    let mut token = harness.principal(Who::Admin).clone();
    token.scope = Scope::Functions(vec!["containers.*".to_owned()]);
    let api = id_of(&harness, "container", "api").await;
    let scope = json!({ "scope": { "container": api } });
    let reply = harness.call_as_principal(&token, LIST, scope).await;
    assert_eq!(
        reply.data().expect("the ports")["data"][0]["note"],
        json!(told)
    );

    api_on(&agent, 8090);
    polled(&harness).await;
    leads_to(&harness, 8090).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_stopped_container_does_not_come_up_on_a_port_of_another_domain() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let (publication, _) = published(&harness).await;
    let see = async |jobs: &str| {
        let containers = [("api", 'a', "exited", 1), ("jobs", 'b', jobs, 2)];
        let containers = containers.map(|(name, digit, status, number)| {
            let mut one = own(name, digit, status != "exited", number);
            one["status"] = json!(status);
            one["ports"] = json!([port("127.0.0.1", 8081, "80/tcp")]);
            one
        });
        let all = listing(Vec::from(containers), Vec::new());
        agent.answers("containers.list", Answer::Gives(all));
        polled(&harness).await;
    };
    agent.answers("containers.start", done(json!({ "container": 1 })));
    agent.answers(
        "containers.image.pull",
        failed("containers.failed.no_container", json!({})),
    );
    see("exited").await;
    let jobs = picked(&harness, "jobs").await;
    for function in [START, UPDATE] {
        let refused = error(&harness, function, jobs.clone()).await;
        assert_eq!(refused.key, SERVER_PORT_TAKEN, "{function}");
        assert_eq!(refused.code, ErrorCode::Conflict);
        assert!(refused.fields.is_empty(), "{refused:?}");
        assert_eq!(refused.params["domain"], json!(DOMAIN));
        assert_eq!(refused.params["port"], json!("8081"));
    }
    see("restarting").await;
    for function in [RESTART, UPDATE] {
        let refused = error(&harness, function, jobs.clone()).await;
        assert_eq!(refused.key, SERVER_PORT_TAKEN, "{function}");
    }
    assert!(rows(&harness, OPERATIONS).await.is_empty());
    assert!(rows(&harness, RUNS).await.is_empty());

    data(&harness, START, picked(&harness, "api").await).await;
    ended(&harness, START, "done").await;
    see("running").await;
    data(&harness, UPDATE, jobs.clone()).await;
    ended(&harness, UPDATE, "failed").await;

    see("exited").await;
    data(&harness, DELETE, json!({ "id": publication })).await;
    finished(&harness).await;
    let resting = error(&harness, START, jobs.clone()).await;
    assert_eq!(resting.key, SERVER_PORT_RESTS);
    harness.clock().advance(TimeDelta::seconds(60));
    data(&harness, START, jobs).await;
    ended(&harness, START, "done").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_stopped_container_is_not_published_on_a_port_another_one_listens_on() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let see = async |api_runs: bool, other_runs: bool| {
        let mut api = own("api", 'a', api_runs, 1);
        api["ports"] = json!([
            port("127.0.0.1", 8081, "80/tcp"),
            port("127.0.0.1", 8082, "81/tcp"),
        ]);
        let mut other = container("stranger", 'd', "foreign", other_runs);
        other["ports"] = json!([port("0.0.0.0", 8081, "80/tcp")]);
        let all = listing(vec![api, other], Vec::new());
        agent.answers("containers.list", Answer::Gives(all));
        polled(&harness).await;
    };
    see(false, true).await;
    let mut wanted = asked(&harness, "api", &user, "80/tcp", DOMAIN).await;
    let refused = error(&harness, CREATE, wanted.clone()).await;
    assert_eq!(refused.code, ErrorCode::Validation);
    let field = refused.fields.first().expect("a field");
    assert_eq!(field.path, "port");
    assert_eq!(field.key.as_deref(), Some(PORT_TAKEN));
    assert_eq!(field.params["port"], json!("8081"));
    assert!(rows(&harness, PUBLICATION).await.is_empty());

    wanted["port"] = json!("81/tcp");
    let id = data(&harness, CREATE, wanted).await["id"].clone();
    let to = |port: &str| json!({ "id": id, "port": port });
    assert_eq!(
        on_field(&harness, EDIT, to("80/tcp")).await,
        at("port", PORT_TAKEN)
    );
    let site = |number: u16| [format!("{DOMAIN} http://127.0.0.1:{number}")];
    assert_eq!(rows(&harness, SITES).await, site(8082));
    for (api_runs, other_runs) in [(false, false), (true, true)] {
        see(api_runs, other_runs).await;
        data(&harness, EDIT, to("80/tcp")).await;
        assert_eq!(rows(&harness, SITES).await, site(8081));
        data(&harness, EDIT, to("81/tcp")).await;
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_publication_passes_over_a_taken_address_and_waits_for_a_container_being_made() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = Agent::start();
    site_told(&agent, true);
    let mut api = own("api", 'a', false, 1);
    api["ports"] = json!([
        port("127.0.0.1", 8081, "80/tcp"),
        port("10.20.0.5", 8081, "80/tcp"),
    ]);
    let mut jobs = own("jobs", 'b', false, 2);
    jobs["ports"] = json!([port("127.0.0.1", 8083, "80/tcp")]);
    let mut stranger = container("stranger", 'd', "foreign", true);
    stranger["ports"] = json!([port("127.0.0.1", 8081, "80/tcp")]);
    let all = listing(vec![api, jobs, stranger], Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let wanted = asked(&harness, "api", &user, "80/tcp", DOMAIN).await;
    data(&harness, CREATE, wanted).await;
    let beside = "shop.example http://10.20.0.5:8081";
    assert_eq!(rows(&harness, SITES).await, [beside]);

    agent.answers("containers.image.pull", running());
    agent.answers("containers.op.wait", running());
    data(&harness, NEW, new_on("next", 8083)).await;
    let wanted = asked(&harness, "jobs", &user, "80/tcp", "jobs.example").await;
    assert_eq!(
        on_field(&harness, CREATE, wanted.clone()).await,
        at("port", PORT_TAKEN)
    );
    let refusal = failed("containers.failed.no_container", json!({}));
    agent.answers("containers.op.wait", refusal);
    ended(&harness, NEW, "failed").await;
    polled(&harness).await;

    far_api(&harness).await;
    far_ports(&harness, "127.0.0.1", [8083, 8084]).await;
    let far_runs = "UPDATE containers_container SET running = true WHERE id = 'far'";
    run(harness.db(), far_runs).await;
    data(&harness, CREATE, wanted).await;
    assert_eq!(
        rows(&harness, SITES).await,
        ["jobs.example http://127.0.0.1:8083", beside]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_website_waits_for_a_port_that_another_website_leads_to_or_has_just_left() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let (_, mut wanted) = published(&harness).await;
    wanted["container"] = json!(id_of(&harness, "container", "jobs").await);
    wanted["domain"] = json!("jobs.example");
    data(&harness, CREATE, wanted).await;
    tried(&harness).await;
    serves(
        &agent,
        &[
            ("api", port("127.0.0.1", 8083, "80/tcp")),
            ("jobs", port("127.0.0.1", 8091, "80/tcp")),
        ],
    );
    polled(&harness).await;
    let lead_to = async |api: u16, jobs: u16| {
        eventually("the websites lead to the ports", async || {
            rows(&harness, SITES).await
                == [
                    format!("jobs.example http://127.0.0.1:{jobs}"),
                    format!("shop.example http://127.0.0.1:{api}"),
                ]
        })
        .await;
    };
    lead_to(8081, 8091).await;
    works(&harness).await;
    assert_eq!(ran(&harness, CATCH_UP).await, Outcome::Ok);
    lead_to(8081, 8091).await;
    assert_eq!(rows(&harness, HELD).await, ["8083 jobs jobs.example"]);

    harness.clock().advance(TimeDelta::minutes(10));
    assert_eq!(ran(&harness, CATCH_UP).await, Outcome::Ok);
    lead_to(8083, 8091).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_website_stays_on_its_port_while_the_container_still_has_it_beside_another() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    api_is(&agent, true, &[8070, 8081]);
    polled(&harness).await;
    stays_on(&harness, 8081).await;
    let row = ports(&harness, "api").await.remove(0);
    assert_ne!(row["state"], json!("waiting"), "{row}");
    assert_eq!(row["address"], json!("127.0.0.1:8081"));
    harness.finish().await;
}

#[tokio::test]
async fn a_website_passes_over_a_port_that_is_not_admitted_for_the_next_one_that_is() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    api_is(&agent, true, &[3306, 8081]);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let row = ports(&harness, "api").await.remove(0);
    assert_eq!(row["address"], json!("127.0.0.1:8081"));
    assert_eq!(row["canPublish"], json!(true));
    published(&harness).await;
    leads_to(&harness, 8081).await;

    api_is(&agent, true, &[3306, 8090]);
    polled(&harness).await;
    leads_to(&harness, 8090).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_website_that_is_lost_is_not_followed_again_and_its_port_is_published_no_more() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    run(harness.db(), "DELETE FROM hosting_site").await;
    api_on(&agent, 8090);
    polled(&harness).await;
    assert_eq!(ran(&harness, CATCH_UP).await, Outcome::Ok);
    assert_eq!(rows(&harness, LEFT).await, ["leaving true"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_port_that_is_gone_is_waited_for_and_followed_when_it_is_back() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    serves(&agent, &[("api", port("127.0.0.1", 8090, "81/tcp"))]);
    polled(&harness).await;
    stays_on(&harness, 8081).await;
    let shown = ports(&harness, "api").await;
    let waiting = shown.last().expect("the published port");
    assert_eq!(waiting["note"], json!("Waits for port 80/tcp"));

    api_on(&agent, 8091);
    polled(&harness).await;
    leads_to(&harness, 8091).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_website_stays_when_the_container_is_changed_outside_or_its_port_is_not_admitted() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    for (kind, address, server_port, told) in [
        ("foreign", "127.0.0.1", 8090, "was changed outside Keel"),
        (
            "own",
            "192.0.2.1",
            8090,
            "an address a domain cannot lead to",
        ),
        (
            "own",
            "127.0.0.1",
            3306,
            "an address a domain cannot lead to",
        ),
    ] {
        let mut api = own("api", 'a', true, 1);
        api["kind"] = json!(kind);
        api["ports"] = json!([port(address, server_port, "80/tcp")]);
        let all = listing(vec![api], Vec::new());
        agent.answers("containers.list", Answer::Gives(all));
        polled(&harness).await;
        stays_on(&harness, 8081).await;
        let note = note(&harness).await;
        assert!(note.contains(told), "{note}");
        assert!(note.contains("unpublish it"), "{note}");
    }
    assert!(rows(&harness, HELD).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_website_does_not_follow_until_the_operation_on_its_container_ends() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    agent.answers("containers.restart", running());
    agent.answers("containers.op.wait", running());
    let api = json!({ "id": id_of(&harness, "container", "api").await });
    data(&harness, RESTART, api).await;
    api_on(&agent, 8090);
    polled(&harness).await;
    stays_on(&harness, 8081).await;
    let told = note(&harness).await;
    assert!(told.starts_with("Port 80/tcp moved to another"), "{told}");
    let row = ports(&harness, "api").await.remove(0);
    assert_eq!(can(&row), [false, false, true]);

    agent.answers("containers.op.wait", done(json!({ "container": 1 })));
    ended(&harness, RESTART, "done").await;
    leads_to(&harness, 8090).await;
    let row = ports(&harness, "api").await.remove(0);
    assert_eq!(can(&row), [false, true, true]);
    harness.finish().await;
}

#[tokio::test]
async fn a_move_missed_while_keelpanel_was_off_is_caught_up_when_it_is_on() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    let database = harness.stop().await;

    let alone = with_panel(transfer.path()).enabled([MANIFEST.id]);
    let harness = agent.boot_on_of(database, alone).await;
    api_on(&agent, 8090);
    polled(&harness).await;
    stays_on(&harness, 8081).await;
    let told = note(&harness).await;
    assert!(told.contains("once KeelPanel"), "{told}");
    let database = harness.stop().await;

    let harness = agent
        .boot_on_of(database, with_panel(transfer.path()))
        .await;
    stays_on(&harness, 8090).await;
    assert_eq!(rows(&harness, HELD).await, ["8081 api shop.example"]);
    harness.finish().await;
}

#[tokio::test]
async fn with_keelpanel_off_a_port_a_website_may_still_lead_to_is_not_given_to_another() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let (id, _) = published(&harness).await;
    data(&harness, EDIT, json!({ "id": id, "port": "81/tcp" })).await;
    data(&harness, DELETE, json!({ "id": id })).await;
    assert_eq!(rows(&harness, LEFT).await, ["leaving false"]);
    let database = harness.stop().await;

    let alone = with_panel(transfer.path()).enabled([MANIFEST.id]);
    let harness = agent.boot_on_of(database, alone).await;
    harness.clock().advance(TimeDelta::minutes(10));
    assert_eq!(ran(&harness, CATCH_UP).await, Outcome::Ok);
    assert_eq!(rows(&harness, HELD).await, ["8081 api shop.example"]);
    for server_port in [8081, 8082] {
        let key = refused_on(&harness, server_port).await;
        assert_eq!(key, SERVER_PORT_RESTS_OFF, "{server_port}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn two_checks_at_once_move_a_website_once() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let (id, _) = published(&harness).await;
    run(
        harness.db(),
        "UPDATE containers_container SET ports = '[{\"address\": \"127.0.0.1\", \"server_port\": 8090, \"container_port\": \"80/tcp\"}]' WHERE name = 'api'",
    )
    .await;
    let caller = harness.registry().services().get::<dyn Caller>();
    let caller = caller.expect("the kernel provides the caller");
    let check = || {
        let options = CallerOptions {
            request_id: None,
            task: None,
        };
        caller.call(owner(), FOLLOW, json!({ "id": id }), options)
    };
    let (one, other) = tokio::join!(check(), check());
    let moved = [one, other].map(|answer| answer.expect("an answer")["target"].clone());
    assert!(moved.contains(&json!("http://127.0.0.1:8090")), "{moved:?}");
    assert!(moved.contains(&Value::Null), "{moved:?}");
    leads_to(&harness, 8090).await;
    assert_eq!(rows(&harness, MOVES).await, ["1"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_website_that_cannot_follow_does_not_keep_the_next_one_back() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    for (name, domain) in [("api", "stuck.example"), ("jobs", DOMAIN)] {
        let wanted = asked(&harness, name, &user, "80/tcp", domain).await;
        data(&harness, CREATE, wanted).await;
    }
    tried(&harness).await;
    run(
        harness.db(),
        "UPDATE hosting_site SET state = 'removing' WHERE domain = 'stuck.example'",
    )
    .await;
    serves(
        &agent,
        &[
            ("api", port("127.0.0.1", 8090, "80/tcp")),
            ("jobs", port("127.0.0.1", 8091, "80/tcp")),
        ],
    );
    polled(&harness).await;
    assert_eq!(ran(&harness, CATCH_UP).await, Outcome::Failed);
    assert_eq!(
        rows(&harness, PUBLISHED).await,
        [
            "shop.example 80 http://127.0.0.1:8091",
            "stuck.example 80 http://127.0.0.1:8081"
        ]
    );
    assert_eq!(
        rows(&harness, SITES).await,
        ["shop.example http://127.0.0.1:8091"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_publication_adds_the_record_when_it_is_asked_to_and_a_refusal_leaves_nothing() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_dns(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let defaults = data(&harness, DEFAULTS, json!({})).await;
    assert_eq!(defaults["dnsOffered"], json!(true));
    let offered = data(&harness, "host.address.options", json!({})).await;
    assert!(defaults["ip"].is_string(), "{defaults}");
    assert_eq!(defaults["ip"], offered["data"][0]["value"]);
    let account = harness.fixtures().accounts.a1;
    let zone = json!({ "name": DOMAIN, "account": account });
    data(&harness, "dns.zone.create", zone).await;

    let plain = asked(&harness, "api", &user, "80/tcp", "www.shop.example").await;
    let mut unaddressed = plain.clone();
    unaddressed["dnsRecord"] = json!(true);
    assert_eq!(
        on_field(&harness, CREATE, unaddressed).await,
        at("ip", "containers.publication.error.address")
    );
    assert_eq!(
        on_field(&harness, CREATE, recorded(plain.clone(), "app.example")).await,
        at("domain", NO_ZONE)
    );
    data(
        &harness,
        "dns.zone.create",
        json!({ "name": "main.example" }),
    )
    .await;
    let root = json!({ "values": [harness.fixtures().accounts.root] });
    let label = data(&harness, "keel.account.options", root).await["data"][0]["label"].clone();
    let refused = error(
        &harness,
        CREATE,
        recorded(plain.clone(), "app.main.example"),
    )
    .await;
    assert_eq!(refused.fields[0].path, "domain");
    assert_eq!(refused.fields[0].key.as_deref(), Some(ZONE_OF_ACCOUNT));
    assert_eq!(
        json!(refused.fields[0].params),
        json!({ "name": "app.main.example", "zone": "main.example", "account": label })
    );
    assert!(rows(&harness, PUBLICATION).await.is_empty());
    assert!(rows(&harness, SITES).await.is_empty());

    let mut unasked = plain.clone();
    unasked["ip"] = json!("192.0.2.1");
    data(&harness, CREATE, unasked).await;
    assert!(rows(&harness, RECORDS).await.is_empty());
    data(&harness, CREATE, recorded(plain, "www.shop.example")).await;
    assert_eq!(
        rows(&harness, RECORDS).await,
        ["shop.example www A 192.0.2.1"]
    );
    let id = rows(&harness, PUBLICATION).await.remove(0);
    data(&harness, DELETE, json!({ "id": id })).await;
    assert_eq!(rows(&harness, RECORDS).await.len(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn the_record_needs_a_mask_of_its_own_and_keeldns_that_is_on() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_dns(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let account = harness.fixtures().accounts.a1;
    let zone = json!({ "name": DOMAIN, "account": account });
    data(&harness, "dns.zone.create", zone).await;
    let plain = asked(&harness, "api", &user, "80/tcp", DOMAIN).await;
    let wanted = recorded(plain, DOMAIN);

    let mut token = harness.principal(Who::Admin).clone();
    token.scope = Scope::Functions(vec!["containers.*".to_owned(), "hosting.*".to_owned()]);
    let reply = harness
        .call_as_principal(&token, CREATE, wanted.clone())
        .await;
    let refused = reply.error().expect("the token has no mask for the record");
    assert_eq!(refused.key, TOKEN_SCOPE);
    assert_eq!(refused.params["function"], json!("dns.record.create"));
    let reply = harness.call_as_principal(&token, DEFAULTS, json!({})).await;
    let defaults = reply.data().expect("the defaults");
    assert_eq!(defaults["dnsOffered"], json!(false));

    let off = json!({ "ids": ["dns"], "hide": true });
    data(&harness, crate::OFF, off).await;
    eventually("the component is off", async || {
        harness.registry().components().off().contains("dns")
    })
    .await;
    let refused = error(&harness, CREATE, wanted).await;
    assert_eq!(refused.key, COMPONENT_OFF);
    assert_eq!(refused.params["component"], json!("dns"));
    let defaults = data(&harness, DEFAULTS, json!({})).await;
    assert_eq!(defaults["dnsOffered"], json!(false));
    assert!(rows(&harness, PUBLICATION).await.is_empty());
    assert!(rows(&harness, SITES).await.is_empty());
    assert!(rows(&harness, RECORDS).await.is_empty());
    let database = harness.stop().await;

    let alone = with_dns(transfer.path()).enabled([MANIFEST.id, keel_panel::MANIFEST.id]);
    let harness = agent.boot_on_of(database, alone).await;
    let defaults = data(&harness, DEFAULTS, json!({})).await;
    assert_eq!(defaults["dnsOffered"], json!(false));
    let plain = asked(&harness, "api", &user, "80/tcp", DOMAIN).await;
    assert_eq!(
        on_field(&harness, CREATE, recorded(plain, DOMAIN)).await,
        at("domain", "dns_peer.error.elsewhere")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_previous_version_without_the_published_port_does_not_return_whatever_the_caller_says() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = updated(json!([opened(8081, 81)]));
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    let mut wanted = picked(&harness, "api").await;
    let same = json!([opened(8081, 80)]);
    let forged = json!({ "engine_id": hex('a'), "ports": same, "previous": same });
    for recorded in [Value::Null, forged] {
        wanted["recorded"] = recorded;
        let refused = not_returned(&harness, &agent, wanted.clone()).await;
        assert_eq!(refused.key, PORT_PUBLISHED);
        assert_eq!(refused.code, ErrorCode::Conflict);
        assert_eq!(refused.params["domain"], json!(DOMAIN));
    }
    leads_to(&harness, 8081).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_previous_version_on_an_address_a_website_may_not_lead_to_is_refused_for_the_address() {
    let transfer = tempfile::tempdir().expect("a directory");
    let mut before = opened(8090, 80);
    before["address"] = json!("10.20.0.5");
    let agent = updated(json!([before]));
    site_told(&agent, false);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    let api = picked(&harness, "api").await;
    let refused = not_returned(&harness, &agent, api).await;
    assert_eq!(refused.key, PANEL_UNKNOWN);
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert_eq!(refused.params["domain"], json!(DOMAIN));
    leads_to(&harness, 8081).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_previous_version_does_not_return_to_a_port_of_another_domain() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = updated(json!([opened(8083, 80)]));
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let taken = asked(&harness, "jobs", &user, "80/tcp", DOMAIN).await;
    data(&harness, CREATE, taken).await;
    let api = picked(&harness, "api").await;
    let refused = not_returned(&harness, &agent, api).await;
    assert_eq!(refused.key, SERVER_PORT_TAKEN);
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert_eq!(refused.params["domain"], json!(DOMAIN));
    harness.finish().await;
}

#[tokio::test]
async fn a_previous_version_does_not_return_to_a_former_address_a_website_leads_to() {
    let transfer = tempfile::tempdir().expect("a directory");
    let mut before = opened(8083, 80);
    before["address"] = json!("10.20.0.5");
    let agent = updated(json!([before]));
    let mut api = own("api", 'a', true, 1);
    api["record"]["has_previous"] = json!(true);
    let mut jobs = own("jobs", 'b', true, 2);
    jobs["ports"] = json!([port("10.20.0.5", 8083, "80/tcp")]);
    let all = listing(vec![api, jobs], Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
    site_told(&agent, true);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let taken = asked(&harness, "jobs", &user, "80/tcp", DOMAIN).await;
    data(&harness, CREATE, taken).await;
    let other = json!({ "addresses": [], "site": "10.20.0.6", "panel_known": true });
    agent.answers("containers.addresses", Answer::Gives(other));
    polled(&harness).await;
    let mut wanted = picked(&harness, "api").await;
    wanted["open"] = json!(true);
    let refused = not_returned(&harness, &agent, wanted).await;
    assert_eq!(refused.key, SERVER_PORT_TAKEN);
    assert_eq!(refused.params["domain"], json!(DOMAIN));
    harness.finish().await;
}

#[tokio::test]
async fn a_previous_version_does_not_return_while_its_ports_are_not_known() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = updated(Value::Null);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let api = picked(&harness, "api").await;
    let refused = not_returned(&harness, &agent, api.clone()).await;
    assert_eq!(refused.key, PORTS_CHANGED);
    let another = own("api", 'c', true, 1);
    remembers(&agent, another, json!([]));
    let refused = not_returned(&harness, &agent, api.clone()).await;
    assert_eq!(refused.key, PORTS_CHANGED);
    agent.answers("containers.get", Answer::Silent);
    let refused = not_returned(&harness, &agent, api).await;
    assert_eq!(refused.key, "containers.server.error.no_answer");
    harness.finish().await;
}

#[tokio::test]
async fn a_website_follows_a_previous_version_that_had_another_port_of_the_server() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = updated(json!([opened(8090, 80)]));
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    let made = json!({ "container": 1, "id": hex('c'), "image": new_digest() });
    let state = json!({ "step": "commit", "outcome": { "done": made.clone() } });
    agent.answers(OP_REVERT, done(made));
    agent.answers("containers.update.state", Answer::Gives(state));
    let mut api = own("api", 'c', true, 1);
    api["ports"] = json!([port("127.0.0.1", 8090, "80/tcp")]);
    let all = listing(vec![api], Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
    data(&harness, REVERT, picked(&harness, "api").await).await;
    ended(&harness, REVERT, "done").await;
    assert_eq!(agent.asked(OP_REVERT)[0]["id"], json!(hex('a')));
    leads_to(&harness, 8090).await;
    harness.finish().await;
}
