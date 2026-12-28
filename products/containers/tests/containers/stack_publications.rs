use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::types::{ErrorCode, Scope};
use keel_containers::MANIFEST;
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Who, tokio};

use crate::create::{ended, new_digest, reason};
use crate::publications::{
    CANCELLED, CREATE, DELETE, DOMAIN, EDIT, IN_PROGRESS, LEAVE, LEFT, LIST, OP_REMOVE, OP_REVERT,
    OP_STOP, OPERATIONS, PORT_LEAVING, PORT_PUBLISHED, PORTS_CHANGED, PUBLICATION, PUBLISHED,
    REVERT, SERVER_PORT_RESTS, SERVER_PORT_TAKEN, SITES, STILL_LEAVING, STILL_LEAVING_OFF,
    TOKEN_SCOPE, UNPUBLISH_FIRST, asked, at, booted, can, error, finished, finished_on, hosted,
    leads_to, on_field, port, ports, remembers, tried, waits, web_off, with_panel,
};
use crate::support::{
    Agent, Answer, container, done, failed, hex, id_of, listing, own, polled, rows, running,
};
use crate::{PANEL_SERVER, data, run};

const GET: &str = "containers.stack.get";
const SAVE: &str = "containers.stack.save";
const PLAN: &str = "containers.stack.plan";
const APPLY: &str = "containers.stack.apply";
const START: &str = "containers.stack.start";
const RESTART: &str = "containers.stack.restart";
const STOP: &str = "containers.stack.stop";
const REMOVE: &str = "containers.stack.remove";
const PREVIEW: &str = "containers.stack.remove.preview";
const STACK: &str = "SELECT name FROM containers_stack";
const FOLLOW_OFF: &str = "containers.publication.error.follow_off";
const FOLLOW_CLOSED: &str = "containers.publication.error.follow_closed";
const NOT_APPLICABLE: &str = "containers.stack.error.not_applicable";
const PLAN_CHANGED: &str = "containers.stack.error.plan_changed";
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

fn web_on(server_port: u16) -> Agent {
    let agent = Agent::start();
    let opened = [port("127.0.0.1", server_port, "80/tcp")];
    serves(&agent, vec![service("web", 'a', 1, &opened)]);
    agent
}

fn web(rest: &str) -> String {
    format!("{FILE}    {rest}\n")
}

async fn published(harness: &Harness) -> Value {
    published_from(harness, WEB).await
}

async fn published_from(harness: &Harness, name: &str) -> Value {
    let user = hosted(harness, "alice", 30001).await;
    let wanted = asked(harness, name, &user, "80/tcp", DOMAIN).await;
    data(harness, CREATE, wanted.clone()).await;
    tried(harness).await;
    wanted
}

async fn unpublished(harness: &Harness) {
    let id = rows(harness, PUBLICATION).await.remove(0);
    data(harness, DELETE, json!({ "id": id })).await;
}

async fn saves(harness: &Harness, file: &str, before: Option<&Value>) -> Value {
    let stack = json!({
        "server": rows(harness, PANEL_SERVER).await.remove(0), "name": "site", "file": file,
        "variables": [], "files": [],
        "stack": before.map(|saved| &saved["id"]),
        "revision": before.map(|saved| &saved["revision"]),
    });
    data(harness, SAVE, stack).await
}

async fn saved(harness: &Harness) -> Value {
    saves(harness, FILE, None).await["id"].clone()
}

async fn planned(harness: &Harness, stack: &Value) -> Value {
    data(harness, PLAN, json!({ "id": stack["id"] })).await
}

async fn looked_at(harness: &Harness, stack: &mut Value, file: &str) -> Value {
    let saved = saves(harness, file, Some(&*stack)).await;
    *stack = saved;
    let plan = planned(harness, stack).await;
    assert_eq!(stack["checked"]["blocked"], plan["checked"]["blocked"]);
    plan
}

fn blocked(plan: &Value) -> Vec<&str> {
    let told = plan["checked"]["blocked"].as_array().expect("messages");
    assert_eq!(plan["plan"].is_null(), !told.is_empty(), "{plan}");
    for one in told {
        assert_eq!(one["params"]["domain"], json!(DOMAIN), "{plan}");
    }
    let keys = told.iter().map(|one| one["key"].as_str().expect("a key"));
    keys.collect()
}

fn to_apply(stack: &Value, plan: &Value) -> Value {
    json!({ "id": stack["id"], "revision": plan["revision"], "plan": plan["plan"] })
}

fn remakes_web(agent: &Agent, digit: char) {
    let made = json!({ "container": 1, "id": hex(digit), "image": new_digest() });
    let mut up = container(WEB, digit, "own", true);
    up["health"] = json!("healthy");
    up["previous"] = Value::Null;
    up["mounts"] = json!([]);
    up["spec"] = json!({
        "name": WEB, "image": { "reference": "docker.io/library/nginx:1.29" }, "restart": "always",
    });
    let nothing = json!({ "container": null });
    let state = json!({ "step": "commit", "outcome": { "done": made.clone() } });
    for (op, answer) in [
        (
            "containers.image.pull",
            done(json!({ "image": new_digest() })),
        ),
        ("containers.network.create", Answer::Gives(nothing)),
        ("containers.recreate", done(made)),
        ("containers.update.state", Answer::Gives(state)),
        ("containers.get", Answer::Gives(up)),
    ] {
        agent.answers(op, answer);
    }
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
    let rights = [[false, true, true], [true, false, false]];
    let before = of_stack(&harness, "site").await;
    assert_eq!([&before[0], &before[1]].map(can), rights);
    agent.answers("containers.restart", running());
    agent.answers("containers.op.wait", running());
    data(&harness, RESTART, stack).await;
    let busy = of_stack(&harness, "site").await;
    assert_eq!(
        [&busy[0], &busy[1]].map(can),
        [[false, false, true], [false; 3]]
    );
    assert_eq!(busy[0]["state"], before[0]["state"]);
    assert_eq!(busy[0]["note"], before[0]["note"]);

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
    let after = of_stack(&harness, "site").await;
    assert_eq!([&after[0], &after[1]].map(can), rights);
    data(&harness, EDIT, moved).await;
    assert_eq!(
        rows(&harness, PUBLISHED).await,
        ["shop.example 81 http://127.0.0.1:8082"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_operation_on_the_stack_that_failed_holds_its_containers_until_they_are_read_again() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = web_on(8081);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let user = hosted(&harness, "alice", 30001).await;
    let wanted = asked(&harness, WEB, &user, "80/tcp", DOMAIN).await;
    let stack = json!({ "id": saved(&harness).await });
    let refusal = failed("containers.failed.no_container", json!({}));
    agent.answers("containers.restart", refusal);
    data(&harness, RESTART, stack).await;
    ended(&harness, RESTART, "failed").await;
    assert_eq!(
        on_field(&harness, CREATE, wanted.clone()).await,
        at("container", IN_PROGRESS)
    );
    assert_eq!(can(&ports(&harness, WEB).await[0]), [false; 3]);

    polled(&harness).await;
    data(&harness, CREATE, wanted).await;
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
    assert_eq!(row["containerName"], json!(WEB));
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
    finished_on(&harness, "next.example").await;
    harness.clock().advance(TimeDelta::seconds(60));
    waits(&harness, &agent).await;
    assert_eq!(rows(&harness, LEFT).await, ["leaving false"]);
    finished_on(&harness, DOMAIN).await;
    harness.clock().advance(TimeDelta::seconds(59));
    waits(&harness, &agent).await;
    harness.clock().advance(TimeDelta::seconds(1));
    removed(&harness, &agent).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_previous_version_does_not_replace_a_container_made_while_its_return_was_queued() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = Agent::start();
    let opened = [port("127.0.0.1", 8081, "80/tcp")];
    let mut web = service("web", 'a', 1, &opened);
    web["record"]["has_previous"] = json!(true);
    serves(&agent, vec![web.clone()]);
    remembers(&agent, web, json!([]));
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let drain = harness.registry().services().get::<Drain>();
    let drain = drain.expect("the tasks module provides the drain");
    drain.quiesce(Id::generate()).await.expect("a quiet panel");
    let picked = json!({ "id": id_of(&harness, "container", WEB).await });
    data(&harness, REVERT, picked).await;

    serves(&agent, vec![service("web", 'd', 1, &opened)]);
    polled(&harness).await;
    drain.resume().expect("the queue goes on");
    ended(&harness, REVERT, "failed").await;
    assert_eq!(reason(&harness).await["key"], json!(PORTS_CHANGED));
    assert!(agent.asked(OP_REVERT).is_empty());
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

#[tokio::test]
async fn a_port_of_another_domain_is_not_given_to_a_service_until_it_has_rested() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = Agent::start();
    let mut api = own("api", 'a', true, 1);
    api["ports"] = json!([port("127.0.0.1", 8081, "80/tcp")]);
    serves(&agent, vec![api]);
    let here = json!({ "addresses": ["203.0.113.10"] });
    agent.answers("containers.addresses", Answer::Gives(here));
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published_from(&harness, "api").await;

    let mut stack = saves(&harness, FILE, None).await;
    let beside = web("ports: ['203.0.113.10:8081:80']");
    let plan = looked_at(&harness, &mut stack, &beside).await;
    assert!(blocked(&plan).is_empty());
    let plan = looked_at(&harness, &mut stack, &web("ports: ['8081:80']")).await;
    assert_eq!(blocked(&plan), [SERVER_PORT_TAKEN]);
    unpublished(&harness).await;
    let plan = planned(&harness, &stack).await;
    assert_eq!(blocked(&plan), [SERVER_PORT_RESTS]);
    finished(&harness).await;
    harness.clock().advance(TimeDelta::seconds(60));
    assert!(blocked(&planned(&harness, &stack).await).is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_stopped_service_does_not_start_on_a_port_of_another_domain_by_itself_or_by_an_apply() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = Agent::start();
    let opened = [port("127.0.0.1", 8081, "80/tcp")];
    let mut api = own("api", 'c', true, 2);
    api["ports"] = json!(opened);
    serves(&agent, vec![service("web", 'a', 1, &opened), api.clone()]);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let stack = saves(&harness, &web("ports: ['8081:80']"), None).await;
    let plan = planned(&harness, &stack).await;
    remakes_web(&agent, 'd');
    let mut fallen = service("web", 'd', 1, &opened);
    fallen["running"] = json!(false);
    fallen["status"] = json!("exited");
    fallen["exit_code"] = json!(1);
    serves(&agent, vec![fallen, api]);
    data(&harness, APPLY, to_apply(&stack, &plan)).await;
    ended(&harness, APPLY, "done").await;
    polled(&harness).await;
    published_from(&harness, "api").await;

    let before = rows(&harness, OPERATIONS).await;
    let pick = json!({ "id": stack["id"] });
    let refused = error(&harness, START, pick.clone()).await;
    assert_eq!(refused.key, SERVER_PORT_TAKEN);
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert_eq!(refused.params["domain"], json!(DOMAIN));
    let mut plan = planned(&harness, &stack).await;
    assert_eq!(plan["checked"]["changes"][0]["action"], json!("start"));
    assert_eq!(blocked(&plan), [SERVER_PORT_TAKEN]);
    plan["plan"] = json!("none");
    let refused = error(&harness, APPLY, to_apply(&stack, &plan)).await;
    assert_eq!(refused.key, NOT_APPLICABLE);
    assert_eq!(rows(&harness, OPERATIONS).await, before);

    unpublished(&harness).await;
    finished(&harness).await;
    assert_eq!(
        blocked(&planned(&harness, &stack).await),
        [SERVER_PORT_RESTS]
    );
    harness.clock().advance(TimeDelta::seconds(60));
    assert!(blocked(&planned(&harness, &stack).await).is_empty());
    agent.answers("containers.start", done(json!({ "container": 1 })));
    data(&harness, START, pick).await;
    ended(&harness, START, "done").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_service_that_keeps_restarting_is_stopped_but_not_restarted_on_a_port_of_another_domain()
{
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = Agent::start();
    let see = |status: &str| {
        let opened = [port("127.0.0.1", 8081, "80/tcp")];
        let mut web = service("web", 'a', 1, &opened);
        web["status"] = json!(status);
        let mut api = own("api", 'c', true, 2);
        api["ports"] = json!(opened);
        serves(&agent, vec![web, api]);
    };
    see("restarting");
    for op in [OP_STOP, "containers.restart"] {
        agent.answers(op, done(json!({ "container": 1 })));
    }
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published_from(&harness, "api").await;
    let stack = json!({ "id": saved(&harness).await });
    let refused = error(&harness, RESTART, stack.clone()).await;
    assert_eq!(refused.key, SERVER_PORT_TAKEN);
    assert_eq!(refused.params["domain"], json!(DOMAIN));
    assert!(rows(&harness, OPERATIONS).await.is_empty());
    data(&harness, STOP, stack.clone()).await;
    ended(&harness, STOP, "done").await;

    see("running");
    polled(&harness).await;
    data(&harness, RESTART, stack).await;
    ended(&harness, RESTART, "done").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_port_at_a_former_address_of_the_server_is_not_given_while_a_website_leads_to_it() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = Agent::start();
    let mut api = own("api", 'a', true, 1);
    api["ports"] = json!([port("10.20.0.5", 8081, "80/tcp")]);
    serves(&agent, vec![api]);
    let tells = |site: &str| {
        let own = ["10.20.0.5", "10.20.0.6", "10.20.0.7"];
        let told = json!({ "addresses": own, "site": site, "panel_known": true });
        agent.answers("containers.addresses", Answer::Gives(told));
    };
    tells("10.20.0.5");
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published_from(&harness, "api").await;
    tells("10.20.0.6");
    polled(&harness).await;
    assert_eq!(
        rows(&harness, SITES).await,
        ["shop.example http://10.20.0.5:8081"]
    );

    let mut stack = saves(&harness, FILE, None).await;
    let taken = web("ports: ['10.20.0.5:8081:80']");
    let plan = looked_at(&harness, &mut stack, &taken).await;
    assert_eq!(blocked(&plan), [SERVER_PORT_TAKEN]);
    for free in ["10.20.0.5:8090:80", "10.20.0.7:8081:80"] {
        let free = web(&format!("ports: ['{free}']"));
        let plan = looked_at(&harness, &mut stack, &free).await;
        assert!(blocked(&plan).is_empty(), "{plan}");
    }

    looked_at(&harness, &mut stack, &taken).await;
    unpublished(&harness).await;
    let plan = planned(&harness, &stack).await;
    assert_eq!(blocked(&plan), [SERVER_PORT_RESTS]);
    finished(&harness).await;
    let plan = planned(&harness, &stack).await;
    assert_eq!(blocked(&plan), [SERVER_PORT_RESTS]);
    harness.clock().advance(TimeDelta::seconds(60));
    assert!(blocked(&planned(&harness, &stack).await).is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_file_that_drops_a_published_port_is_saved_and_not_applied_until_the_port_has_rested() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = web_on(8081);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    let mut stack = saves(&harness, FILE, None).await;

    let other = "services:\n  other:\n    image: nginx:1.29\n".to_owned();
    let heir = web("container_name: site-web\n    ports: ['8081:80']");
    let heir = heir.replace("  web:", "  heir:");
    for file in [other, heir, web("ports: ['8081:81']"), FILE.to_owned()] {
        let plan = looked_at(&harness, &mut stack, &file).await;
        assert_eq!(blocked(&plan), [PORT_PUBLISHED], "{file}");
        assert_eq!(
            plan["checked"]["blocked"][0]["params"],
            json!({ "name": WEB, "domain": DOMAIN, "port": "80/tcp" })
        );
    }
    let mut asked = to_apply(&stack, &planned(&harness, &stack).await);
    asked["plan"] = json!("0");
    assert_eq!(error(&harness, APPLY, asked).await.key, NOT_APPLICABLE);
    let renamed = web("ports: ['8081:80']\n    container_name: shop");
    let plan = looked_at(&harness, &mut stack, &renamed).await;
    assert_eq!(blocked(&plan), [SERVER_PORT_TAKEN, PORT_PUBLISHED]);
    let plan = looked_at(&harness, &mut stack, &web("ports: ['8081:80']")).await;
    assert!(blocked(&plan).is_empty());
    assert_eq!(plan["checked"]["websites"], json!([]));

    looked_at(&harness, &mut stack, FILE).await;
    run(harness.db(), LEAVE).await;
    let away = "ALTER TABLE hosting_site RENAME TO hosting_site_away";
    run(harness.db(), away).await;
    let unread = error(&harness, PLAN, json!({ "id": stack["id"] })).await;
    assert_eq!(unread.code, ErrorCode::Internal);
    let back = "ALTER TABLE hosting_site_away RENAME TO hosting_site";
    run(harness.db(), back).await;
    run(harness.db(), "DELETE FROM hosting_site").await;
    assert_eq!(blocked(&planned(&harness, &stack).await), [PORT_LEAVING]);
    assert_eq!(rows(&harness, LEFT).await, ["leaving true"]);
    harness.clock().advance(TimeDelta::seconds(59));
    assert_eq!(blocked(&planned(&harness, &stack).await), [PORT_LEAVING]);
    harness.clock().advance(TimeDelta::seconds(1));
    assert!(blocked(&planned(&harness, &stack).await).is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_website_stays_on_the_port_of_the_server_itself_when_another_one_opens_to_the_world() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = web_on(8081);
    let here = json!({ "addresses": ["203.0.113.10"] });
    agent.answers("containers.addresses", Answer::Gives(here));
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    let mut stack = saves(&harness, &web("ports: ['8081:80']"), None).await;

    let moved = web("ports: ['203.0.113.10:8081:80']");
    let plan = looked_at(&harness, &mut stack, &moved).await;
    assert_eq!(blocked(&plan), [PORT_PUBLISHED]);

    let beside = web("ports: ['203.0.113.10:8082:80', '127.0.0.1:8081:80']");
    let plan = looked_at(&harness, &mut stack, &beside).await;
    assert!(blocked(&plan).is_empty());
    assert_eq!(plan["checked"]["websites"], json!([]));
    assert_eq!(plan["checked"]["opens"][0]["port"], json!(8082));
    harness.finish().await;
}

#[tokio::test]
async fn a_domain_follows_a_service_that_an_apply_moves_to_another_port_of_the_server() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = web_on(8081);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    let mut stack = saves(&harness, FILE, None).await;
    let plan = looked_at(&harness, &mut stack, &web("ports: ['3306:80']")).await;
    assert_eq!(blocked(&plan), [FOLLOW_CLOSED]);
    assert_eq!(plan["checked"]["blocked"][0]["params"]["to"], json!("3306"));

    let moves = json!([{ "service": "web", "domain": DOMAIN, "from": 8081, "to": 8090 }]);
    let beside = web("ports: ['3306:80', '8090:80']");
    let plan = looked_at(&harness, &mut stack, &beside).await;
    assert!(blocked(&plan).is_empty());
    assert_eq!(plan["checked"]["websites"], moves);
    let plan = looked_at(&harness, &mut stack, &web("ports: ['8090:80']")).await;
    assert!(blocked(&plan).is_empty());
    assert_eq!(plan["checked"]["websites"], moves);
    let mut token = harness.principal(Who::Admin).clone();
    token.scope = Scope::Functions(vec!["containers.stack.*".to_owned()]);
    let pick = json!({ "id": stack["id"] });
    let reply = harness.call_as_principal(&token, PLAN, pick).await;
    let unlisted = reply.data().expect("a plan");
    assert!(blocked(unlisted).is_empty());
    assert_eq!(unlisted["checked"]["websites"], json!([]));

    remakes_web(&agent, 'd');
    let opened = [port("127.0.0.1", 8090, "80/tcp")];
    serves(&agent, vec![service("web", 'd', 1, &opened)]);
    data(&harness, APPLY, to_apply(&stack, &plan)).await;
    ended(&harness, APPLY, "done").await;
    leads_to(&harness, 8090).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_plan_names_both_addresses_when_a_website_follows_a_port_to_another_one() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = web_on(8081);
    let there = json!({ "addresses": ["10.20.0.5"], "site": "10.20.0.5", "panel_known": true });
    agent.answers("containers.addresses", Answer::Gives(there));
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    let mut stack = saves(&harness, FILE, None).await;

    let moved = web("ports: ['10.20.0.5:8081:80']");
    let plan = looked_at(&harness, &mut stack, &moved).await;
    assert!(blocked(&plan).is_empty());
    assert_eq!(
        plan["checked"]["websites"],
        json!([{
            "service": "web", "domain": DOMAIN, "from": 8081, "to": 8081,
            "fromAddress": "127.0.0.1:8081", "toAddress": "10.20.0.5:8081",
        }])
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_published_service_keeps_its_port_while_its_website_cannot_follow() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = web_on(8081);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness).await;
    let mut stack = saves(&harness, FILE, None).await;
    web_off(&harness).await;
    let plan = looked_at(&harness, &mut stack, &web("ports: ['8090:80']")).await;
    assert_eq!(blocked(&plan), [FOLLOW_OFF]);
    let database = harness.stop().await;

    let alone = with_panel(transfer.path()).enabled([MANIFEST.id]);
    let harness = agent.boot_on_of(database, alone).await;
    assert_eq!(blocked(&planned(&harness, &stack).await), [FOLLOW_OFF]);
    let plan = looked_at(&harness, &mut stack, &web("ports: ['8081:80']")).await;
    assert!(blocked(&plan).is_empty());
    run(harness.db(), LEAVE).await;
    let plan = looked_at(&harness, &mut stack, FILE).await;
    assert_eq!(blocked(&plan), [STILL_LEAVING_OFF]);
    harness.finish().await;
}

#[tokio::test]
async fn a_plan_is_not_applied_once_its_port_was_published_or_unpublished_after_the_look() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = web_on(8081);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    let mut stack = saves(&harness, FILE, None).await;
    let before = looked_at(&harness, &mut stack, &web("ports: ['8090:80']")).await;
    assert!(blocked(&before).is_empty());
    published(&harness).await;
    let refused = error(&harness, APPLY, to_apply(&stack, &before)).await;
    assert_eq!(refused.key, PLAN_CHANGED);

    let shown = planned(&harness, &stack).await;
    assert!(blocked(&shown).is_empty());
    unpublished(&harness).await;
    let refused = error(&harness, APPLY, to_apply(&stack, &shown)).await;
    assert_eq!(refused.key, NOT_APPLICABLE);
    assert!(rows(&harness, OPERATIONS).await.is_empty());
    harness.finish().await;
}
