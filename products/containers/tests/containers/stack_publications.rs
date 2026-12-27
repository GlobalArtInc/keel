use keel::prelude::*;
use keel_testkit::{Harness, tokio};

use crate::create::ended;
use crate::publications::{
    CREATE, DOMAIN, EDIT, IN_PROGRESS, LIST, PUBLISHED, asked, at, booted, can, error, hosted,
    leads_to, on_field, port, ports, tried, with_panel,
};
use crate::support::{Agent, Answer, done, listing, own, polled, rows, running};
use crate::{PANEL_SERVER, data};

const SAVE: &str = "containers.stack.save";
const RESTART: &str = "containers.stack.restart";
const WEB: &str = "site-web";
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
    let stack = json!({
        "server": rows(&harness, PANEL_SERVER).await.remove(0), "name": "site", "file": FILE,
        "variables": [], "files": [],
    });
    let stack = data(&harness, SAVE, stack).await;
    agent.answers("containers.restart", running());
    agent.answers("containers.op.wait", running());
    data(&harness, RESTART, json!({ "id": stack["id"] })).await;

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
