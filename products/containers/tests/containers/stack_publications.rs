use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::types::Scope;
use keel_testkit::{Harness, Who, tokio};

use crate::create::{ended, reason};
use crate::publications::{
    CANCELLED, CREATE, DELETE, DOMAIN, EDIT, IN_PROGRESS, LIST, OP_REMOVE, OP_STOP, OPERATIONS,
    PUBLICATION, PUBLISHED, SITES, STILL_LEAVING, TOKEN_SCOPE, UNPUBLISH_FIRST, asked, at, booted,
    can, error, finished, hosted, leads_to, on_field, port, ports, tried, waits, with_panel,
};
use crate::support::{Agent, Answer, done, id_of, listing, own, polled, rows, running};
use crate::{PANEL_SERVER, data};

const GET: &str = "containers.stack.get";
const SAVE: &str = "containers.stack.save";
const RESTART: &str = "containers.stack.restart";
const REMOVE: &str = "containers.stack.remove";
const PREVIEW: &str = "containers.stack.remove.preview";
const STACK: &str = "SELECT name FROM containers_stack";
const STEPS: [&str; 2] = [OP_STOP, OP_REMOVE];
const WEB: &str = "site-web";
const BOTH: &str = "next.example, shop.example";
const FILE: &str = "services:\n  web:\n    image: nginx:1.29\n";

fn service(name: &str, digit: char, number: u32, opened: &[Value]) -> Value {
    let mut one = own(&format!("site-{name}"), digit, true, number);
    one["record"]["stack"] = json!("site");
    one["record"]["service"] = json!(name);
    one["ports"] = json!(opened);
    one
}

fn serves(agent: &Agent, containers: Vec<Value>) {
    let all = listing(containers, Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
}

async fn published(harness: &Harness) -> Value {
    let user = hosted(harness, "alice", 30001).await;
    let wanted = asked(harness, WEB, &user, "80/tcp", DOMAIN).await;
    data(harness, CREATE, wanted.clone()).await;
    tried(harness).await;
    wanted
}

async fn saved(harness: &Harness) -> Value {
    let stack = json!({
        "server": rows(harness, PANEL_SERVER).await.remove(0), "name": "site", "file": FILE,
        "variables": [], "files": [],
    });
    data(harness, SAVE, stack).await["id"].clone()
}

fn pair() -> Agent {
    let agent = Agent::start();
    let on = |server_port: u16| [port("127.0.0.1", server_port, "80/tcp")];
    let api = service("api", 'b', 2, &on(8082));
    serves(&agent, vec![api, service("web", 'a', 1, &on(8081))]);
    for op in STEPS {
        agent.answers(op, done(json!({ "container": 1 })));
    }
    agent
}

async fn published_twice(harness: &Harness) -> Value {
    let mut next = published(harness).await;
    next["container"] = json!(id_of(harness, "container", "site-api").await);
    next["domain"] = json!("next.example");
    data(harness, CREATE, next).await;
    tried(harness).await;
    json!({ "id": saved(harness).await })
}

fn confirmed(stack: &Value) -> Value {
    let mut wanted = stack.clone();
    wanted["unpublish"] = json!(true);
    wanted
}

async fn removed(harness: &Harness, agent: &Agent) {
    ended(harness, REMOVE, "done").await;
    let steps = [OP_STOP, OP_STOP, OP_REMOVE, OP_REMOVE];
    assert_eq!(agent.order(&STEPS), steps);
    assert!(rows(harness, PUBLICATION).await.is_empty());
    assert!(rows(harness, STACK).await.is_empty());
}

async fn of_stack(harness: &Harness, project: &str) -> Vec<Value> {
    let server = rows(harness, PANEL_SERVER).await.remove(0);
    let scope = json!({ "scope": { "server": server, "project": project } });
    let page = data(harness, LIST, scope).await;
    let listed = page["data"].as_array().expect("rows").clone();
    assert_eq!(page["total"], json!(listed.len()));
    listed
}

#[tokio::test]
async fn a_service_is_published_shown_with_its_stack_and_followed_when_it_is_made_again() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = Agent::start();
    let db = service("db", 'b', 2, &[port("::1", 5433, "5432/tcp")]);
    let web = service("web", 'a', 1, &[port("127.0.0.1", 8081, "80/tcp")]);
    let mut api = own("api", 'c', true, 3);
    api["ports"] = json!([port("127.0.0.1", 8083, "80/tcp")]);
    serves(&agent, vec![web, api.clone(), db.clone()]);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let wanted = published(&harness).await;

    let listed = of_stack(&harness, "site").await;
    let shown: Vec<Value> = listed
        .iter()
        .map(|row| json!([row["port"], row["address"], row["domain"]]))
        .collect();
    assert_eq!(
        shown,
        [
            json!(["5432/tcp", "[::1]:5433", null]),
            json!(["80/tcp", "127.0.0.1:8081", DOMAIN]),
        ]
    );
    assert_eq!(listed[1]["container"], wanted["container"]);
    assert_eq!(can(&listed[0]), [false; 3]);
    assert!(can(&listed[1])[2]);
    assert!(of_stack(&harness, "none").await.is_empty());
    let half = json!({ "scope": { "project": "site" } });
    let refused = error(&harness, LIST, half).await;
    assert_eq!(refused.key, "keel.error.not_found");

    let again = service("web", 'd', 1, &[port("127.0.0.1", 8090, "80/tcp")]);
    serves(&agent, vec![again, api, db]);
    polled(&harness).await;
    leads_to(&harness, 8090).await;
    harness.finish().await;
}

#[tokio::test]
async fn nothing_is_published_or_moved_while_an_operation_on_the_stack_is_under_way() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = Agent::start();
    let opened = [
        port("127.0.0.1", 8081, "80/tcp"),
        port("127.0.0.1", 8082, "81/tcp"),
    ];
    serves(&agent, vec![service("web", 'a', 1, &opened)]);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let mut wanted = published(&harness).await;
    let stack = json!({ "id": saved(&harness).await });
    agent.answers("containers.restart", running());
    agent.answers("containers.op.wait", running());
    data(&harness, RESTART, stack).await;

    wanted["port"] = json!("81/tcp");
    wanted["domain"] = json!("next.example");
    assert_eq!(
        on_field(&harness, CREATE, wanted).await,
        at("container", IN_PROGRESS)
    );
    let publication = ports(&harness, WEB).await[0]["publication"].clone();
    let moved = json!({ "id": publication, "port": "81/tcp" });
    assert_eq!(
        on_field(&harness, EDIT, moved.clone()).await,
        at("port", IN_PROGRESS)
    );

    agent.answers("containers.op.wait", done(json!({ "container": 1 })));
    ended(&harness, RESTART, "done").await;
    data(&harness, EDIT, moved).await;
    assert_eq!(
        rows(&harness, PUBLISHED).await,
        ["shop.example 81 http://127.0.0.1:8082"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_service_changed_outside_keeps_its_domain_and_only_unpublishing_is_offered() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = Agent::start();
    let mut web = service("web", 'a', 1, &[port("127.0.0.1", 8081, "80/tcp")]);
    serves(&agent, vec![web.clone()]);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let wanted = published(&harness).await;
    web["kind"] = json!("foreign");
    serves(&agent, vec![web]);
    polled(&harness).await;

    let row = of_stack(&harness, "site").await.remove(0);
    assert_eq!(row["state"], json!("waiting"));
    let note = row["note"].as_str().expect("a note");
    assert!(
        note.starts_with("site-web was changed outside Keel."),
        "{note}"
    );
    assert_eq!(can(&row), [false, false, true]);
    assert_eq!(
        on_field(&harness, CREATE, wanted).await,
        at("container", "containers.publication.error.changed")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_stack_on_two_domains_is_removed_a_minute_after_both_websites_are_gone() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = pair();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let stack = published_twice(&harness).await;

    let kept = error(&harness, REMOVE, stack.clone()).await;
    assert_eq!(kept.key, UNPUBLISH_FIRST);
    assert_eq!(kept.params["name"], json!("site"));
    assert_eq!(kept.params["domain"], json!(BOTH));
    assert_eq!(rows(&harness, PUBLISHED).await.len(), 2);
    assert_eq!(rows(&harness, SITES).await.len(), 2);
    let preview = data(&harness, PREVIEW, stack.clone()).await;
    let banner = preview["banner"].as_str().expect("a banner");
    assert!(banner.contains(BOTH), "{banner}");
    assert_eq!(preview["option"]["param"], json!("unpublish"));
    assert_eq!(preview["option"]["always"], json!(true));

    data(&harness, REMOVE, confirmed(&stack)).await;
    assert!(rows(&harness, SITES).await.is_empty());
    let preview = data(&harness, PREVIEW, stack).await;
    assert_eq!(preview, json!({ "items": [] }));
    waits(&harness, &agent).await;
    finished(&harness).await;
    harness.clock().advance(TimeDelta::seconds(59));
    waits(&harness, &agent).await;
    harness.clock().advance(TimeDelta::seconds(1));
    removed(&harness, &agent).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_stack_whose_removal_is_cancelled_or_gives_up_waiting_stays_as_it_was() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = pair();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let stack = published_twice(&harness).await;
    let accepted = data(&harness, REMOVE, confirmed(&stack)).await;
    waits(&harness, &agent).await;
    let again = error(&harness, REMOVE, stack.clone()).await;
    assert_eq!(again.key, IN_PROGRESS);
    let task = json!({ "id": accepted["task"]["id"] });
    data(&harness, "task.cancel", task).await;
    ended(&harness, REMOVE, "cancelled").await;
    assert_eq!(reason(&harness).await["key"], json!(CANCELLED));

    data(&harness, REMOVE, stack.clone()).await;
    waits(&harness, &agent).await;
    harness.clock().advance(TimeDelta::minutes(10));
    ended(&harness, REMOVE, "failed").await;
    assert_eq!(reason(&harness).await["key"], json!(STILL_LEAVING));
    assert!(agent.order(&STEPS).is_empty());
    let shown = data(&harness, GET, stack).await;
    let told = shown["error"].as_str().expect("the reason");
    let expected = "next.example still leads to site-api, so nothing is deleted.";
    assert!(told.starts_with(expected), "{told}");
    harness.finish().await;
}

#[tokio::test]
async fn a_token_removes_a_published_stack_only_with_masks_for_all_that_goes() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = pair();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let stack = published_twice(&harness).await;
    let mut token = harness.principal(Who::Admin).clone();
    for (masks, function) in [
        (vec!["containers.*"], "hosting.site.unpublish"),
        (vec!["containers.stack.*", "hosting.*"], DELETE),
    ] {
        token.scope = Scope::Functions(masks.into_iter().map(str::to_owned).collect());
        let wanted = confirmed(&stack);
        let reply = harness.call_as_principal(&token, REMOVE, wanted).await;
        let refused = reply.error().expect("the token lacks a mask");
        assert_eq!(refused.key, TOKEN_SCOPE);
        assert_eq!(refused.params["function"], json!(function));
        assert_eq!(rows(&harness, PUBLISHED).await.len(), 2);
        assert_eq!(rows(&harness, SITES).await.len(), 2);
        assert!(rows(&harness, OPERATIONS).await.is_empty());
    }
    assert_eq!(rows(&harness, STACK).await, ["site"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_stack_whose_removal_waits_is_removed_once_after_a_restart() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = pair();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let stack = published_twice(&harness).await;
    data(&harness, REMOVE, confirmed(&stack)).await;
    waits(&harness, &agent).await;
    let database = harness.stop().await;

    let harness = agent
        .boot_on_of(database, with_panel(transfer.path()))
        .await;
    waits(&harness, &agent).await;
    finished(&harness).await;
    harness.clock().advance(TimeDelta::seconds(60));
    removed(&harness, &agent).await;
    harness.finish().await;
}
