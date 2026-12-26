use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel::types::ErrorCode;
use keel_testkit::{Harness, PRINCIPAL_HEADER, Who, tokio};

use crate::support::{Agent, Answer, container, hex, id_of, own, polled};

const GET: &str = "containers.container.get";
const LOGS: &str = "containers.container.logs";
const AGENT_GET: &str = "containers.get";
const AGENT_LOGS: &str = "containers.logs";

async fn shown(harness: &Harness, name: &str) -> Value {
    let id = id_of(harness, "container", name).await;
    crate::data(harness, GET, json!({ "id": id })).await
}

fn description(variables: Value) -> Value {
    json!({
        "name": "web",
        "image": { "reference": "docker.io/library/nginx:1.29" },
        "variables": variables,
        "secrets": [{ "name": "key", "target": "/run/secrets/key" }],
        "ports": [{ "server_port": 8080, "container_port": 80, "protocol": "tcp" }],
        "memory": 1_073_741_824_u64,
        "cpu_millis": 2000,
        "health": { "test": ["CMD", "curl", "localhost"], "interval": 30, "retries": 3 },
        "restart": "always",
    })
}

fn detail(mut view: Value, spec: Value) -> Answer {
    view["health"] = json!("healthy");
    view["ports"] = json!([
        { "address": "127.0.0.1", "server_port": 8081, "container_port": "81/tcp" },
        { "address": "10.0.0.5", "server_port": 8080, "container_port": "80/tcp" },
        { "address": "0.0.0.0", "server_port": 8443, "container_port": "443/tcp" },
    ]);
    view["previous"] = json!({
        "name": "web",
        "image": { "reference": "docker.io/library/nginx:1.28" },
        "restart": "always",
    });
    view["spec"] = spec;
    view["files"] = json!([]);
    view["mounts"] = json!([
        { "kind": "volume", "source": "data", "folder": null, "path": "/data", "read_only": false },
        { "kind": "bind", "source": "/srv/sites/uploads", "folder": "uploads", "path": "/up", "read_only": true },
        { "kind": "tmpfs", "source": "", "folder": null, "path": "/tmp", "read_only": false },
    ]);
    Answer::Gives(view)
}

#[tokio::test]
async fn the_page_of_an_own_container_shows_its_description_and_names_secrets_only() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    let variables = json!([
        { "name": "MODE", "value": "live", "secret": false },
        { "name": "TOKEN", "secret": true },
    ]);
    agent.answers(
        AGENT_GET,
        detail(own("web", 'a', true, 1), description(variables)),
    );

    let page = shown(&harness, "web").await;
    assert_eq!(agent.asked(AGENT_GET), [json!({ "id": hex('a') })]);
    assert_eq!(page["isStale"], json!(false));
    assert_eq!(page["server"], json!("This server"));
    assert_eq!(page["image"]["name"], json!("nginx"));
    assert_eq!(page["image"]["tag"], json!("1.29"));
    assert_eq!(page["image"]["previous"], json!("1.28"));
    assert_eq!(
        page["variables"],
        json!([{ "name": "MODE", "value": "live" }])
    );
    assert_eq!(
        page["secrets"],
        json!([
            { "name": "TOKEN", "path": null },
            { "name": "key", "path": "/run/secrets/key" },
        ])
    );
    let reach: Vec<&Value> = page["ports"]
        .as_array()
        .expect("ports")
        .iter()
        .map(|port| &port["reach"])
        .collect();
    assert_eq!(reach, ["server", "panel", "internet"]);
    assert_eq!(page["memoryLimit"], json!(1_073_741_824_u64));
    assert_eq!(page["cpuLimit"].as_f64(), Some(2.0));
    assert_eq!(page["restartsAfterFailure"], json!(true));
    assert_eq!(page["startsWithServer"], json!(true));
    assert_eq!(page["health"]["command"], json!("curl localhost"));
    assert_eq!(page["health"]["retries"], json!(3));
    let volumes = page["volumes"].as_array().expect("volumes");
    assert_eq!(volumes.len(), 2, "{volumes:?}");
    assert_eq!(volumes[0]["size"], json!(2048));
    assert_eq!(volumes[1]["name"], json!("uploads"));
    harness.finish().await;
}

#[tokio::test]
async fn a_value_marked_as_secret_never_reaches_the_page() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    let variables = json!([{ "name": "TOKEN", "value": "hunter2-token", "secret": true }]);
    agent.answers(
        AGENT_GET,
        detail(own("web", 'a', true, 1), description(variables)),
    );

    let page = shown(&harness, "web").await;
    assert!(!page.to_string().contains("hunter2"), "{page}");
    assert_eq!(page["isStale"], json!(true));
    harness.finish().await;
}

#[tokio::test]
async fn a_foreign_container_and_a_violator_have_no_description() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    let variables = json!([{ "name": "MODE", "value": "live", "secret": false }]);
    for (name, digit, kind) in [("proxy", 'd', "foreign"), ("root", 'e', "violator")] {
        agent.answers(
            AGENT_GET,
            detail(
                container(name, digit, kind, true),
                description(variables.clone()),
            ),
        );
        let page = shown(&harness, name).await;
        assert_eq!(page["variables"], json!([]), "{name}");
        assert_eq!(page["secrets"], json!([]), "{name}");
        assert_eq!(page["memoryLimit"], Value::Null, "{name}");
        assert_eq!(page["image"]["previous"], Value::Null, "{name}");
        assert_eq!(page["volumes"].as_array().map(Vec::len), Some(2), "{name}");
        assert_eq!(page["ports"][1]["reach"], json!("internet"), "{name}");
    }
    let foreign = shown(&harness, "proxy").await;
    assert_eq!(foreign["note"], json!("Not created by Keel"));
    harness.finish().await;
}

#[tokio::test]
async fn a_silent_agent_leaves_what_the_table_knows_and_says_since_when() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    agent.answers(AGENT_GET, Answer::Silent);

    let page = shown(&harness, "web").await;
    assert_eq!(page["isStale"], json!(true));
    assert_eq!(page["reason"], json!("The host agent does not answer"));
    assert!(page["seenAt"].is_string(), "{page}");
    assert_eq!(page["status"], json!("running"));
    assert_eq!(page["ports"][0]["serverPort"], json!(8080));
    assert_eq!(page["variables"], json!([]));

    let gone = shown(&harness, "gone").await;
    assert_eq!(gone["isStale"], json!(false));
    assert_eq!(agent.asked(AGENT_GET).len(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_reseller_and_a_user_read_neither_the_page_nor_the_log() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    let id = id_of(&harness, "container", "web").await;
    let http = harness.http().await;
    for who in [Who::Reseller, Who::A1] {
        let reply = harness.call(who, GET, json!({ "id": id })).await;
        let code = reply.error().map(|error| error.code);
        assert_eq!(code, Some(ErrorCode::Forbidden));
        let answer = http.get(who, &log_of(&id)).await;
        assert_eq!(answer.status, 403, "{}", answer.body);
    }
    assert!(agent.asked(AGENT_GET).is_empty());
    assert!(agent.asked(AGENT_LOGS).is_empty());
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

fn log_of(id: &str) -> String {
    format!("/api/v1/x/containers/container.logs?id={id}")
}

fn page_of_log(lines: Value, after: &str, has_more: bool) -> Answer {
    Answer::Gives(json!({ "lines": lines, "after": after, "has_more": has_more }))
}

fn chunk(at: Value, text: &str, is_error: bool, is_continued: bool) -> Value {
    json!({ "at": at, "is_error": is_error, "text": text, "is_cut": false, "is_continued": is_continued })
}

#[tokio::test]
async fn the_log_of_a_stopped_container_gives_its_tail_at_a_pace_and_ends() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    let at = json!("2026-01-02T03:00:00.500Z");
    agent.answers_next(
        AGENT_LOGS,
        page_of_log(
            json!([
                chunk(at.clone(), "one", false, false),
                chunk(Value::Null, "more of one", false, true),
            ]),
            "1767322800.500000000:1",
            true,
        ),
    );
    agent.answers_next(
        AGENT_LOGS,
        page_of_log(
            json!([chunk(at.clone(), "boom", true, false)]),
            "1767322800.500000000:2",
            false,
        ),
    );
    let id = id_of(&harness, "container", "db").await;
    let http = harness.http().await;
    let admin = [(PRINCIPAL_HEADER, Who::Admin.login())];

    let asked_at = tokio::time::Instant::now();
    let mut log = http.stream(&log_of(&id), &admin).await;
    assert_eq!(log.status(), 200);
    for (text, level) in [("one", "info"), ("more of one", "info"), ("boom", "error")] {
        let line = log.next_event().await.json();
        assert_eq!(line["text"], json!(text));
        assert_eq!(line["level"], json!(level), "{text}");
        assert_eq!(line["at"], at, "{text}");
    }
    assert!(asked_at.elapsed() >= Duration::from_secs(1));
    let end = log.next_event().await;
    assert_eq!(end.event.as_deref(), Some("end"));
    assert_eq!(
        agent.asked(AGENT_LOGS),
        [
            json!({ "id": hex('b'), "after": null, "lines": 500 }),
            json!({ "id": hex('b'), "after": "1767322800.500000000:1", "lines": 5000 }),
        ]
    );

    agent.answers(
        AGENT_LOGS,
        page_of_log(json!([]), "1767322800.000000000:0", false),
    );
    let since = format!("{}&since=2026-01-02T03:00:00Z", log_of(&id));
    let mut log = http.stream(&since, &admin).await;
    assert_eq!(log.next_event().await.event.as_deref(), Some("end"));
    assert_eq!(
        agent.asked(AGENT_LOGS)[2],
        json!({ "id": hex('b'), "after": "1767322800.000000000:0", "lines": 5000 })
    );
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn an_open_log_says_why_it_broke_and_is_refused_while_the_agent_is_silent() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    agent.answers(AGENT_LOGS, Answer::Silent);
    agent.answers_next(
        AGENT_LOGS,
        page_of_log(json!([]), "1767322800.000000000:0", false),
    );
    let id = id_of(&harness, "container", "web").await;
    let http = harness.http().await;
    let admin = [(PRINCIPAL_HEADER, Who::Admin.login())];

    let mut log = http.stream(&log_of(&id), &admin).await;
    let note = log.next_event().await.json();
    assert_eq!(note["level"], json!("warn"));
    assert_eq!(
        note["text"],
        json!("The log ended: The host agent does not answer")
    );

    let answer = http.get(Who::Admin, &log_of(&id)).await;
    assert!(
        answer
            .body
            .contains("containers.container.error.log_unread"),
        "{}",
        answer.body
    );
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn an_open_log_ends_when_its_container_is_replaced_and_stops_asking_when_it_is_closed() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    agent.answers(
        AGENT_LOGS,
        page_of_log(
            json!([chunk(Value::Null, "ready", false, false)]),
            "1767322800.000000000:1",
            false,
        ),
    );
    let id = id_of(&harness, "container", "web").await;
    let http = harness
        .http_with(keel_testkit::HttpOptions {
            sse_keep_alive: Duration::from_millis(200),
            ..Default::default()
        })
        .await;
    let admin = [(PRINCIPAL_HEADER, Who::Admin.login())];

    let mut log = http.stream(&log_of(&id), &admin).await;
    log.next_event().await;
    drop(log);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let asked = agent.asked(AGENT_LOGS).len();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(agent.asked(AGENT_LOGS).len(), asked);

    let mut log = http.stream(&log_of(&id), &admin).await;
    log.next_event().await;
    harness
        .db()
        .execute_unprepared(&format!(
            "UPDATE containers_container SET engine_id = '{}' WHERE id = '{id}'",
            hex('9')
        ))
        .await
        .expect("the statement");
    let note = loop {
        let line = log.next_event().await.json();
        if line["level"] != json!("info") {
            break line;
        }
    };
    assert_eq!(
        note["text"],
        json!("The container was replaced or removed, the log is closed")
    );
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
