use keel::prelude::*;
use keel::types::Scope;
use keel_system::audit::api::Flush;
use keel_testkit::{CallOptions, Harness, Who, tokio};

use crate::support::{
    Agent, Answer, container, eventually, hex, id_of, listed, listing, own, polled, record,
    refused, rows,
};

const OPERATIONS: &str = "SELECT concat_ws('|', function, name, state) FROM containers_operation ORDER BY created_at, id";
const REASONS: &str = "SELECT error FROM containers_operation";
const TASKS: &str = "SELECT state FROM task_job";
const CLOSED: &str = "SELECT concat_ws('|', principal_login, after->>'function', after->>'name', after->>'server', after->>'outcome') FROM audit_call WHERE function = 'containers.container.operation.close'";
const ACTIONS: [&str; 11] = [
    "containers.container.start",
    "containers.container.stop",
    "containers.container.restart",
    "containers.container.remove",
    "containers.image.pull",
    "containers.image.remove",
    "containers.volume.create",
    "containers.volume.remove",
    "containers.network.create",
    "containers.network.remove",
    "containers.server.engine_restart",
];

fn wanted(function: &str) -> Value {
    match function {
        "containers.image.pull" => json!({ "reference": "nginx" }),
        "containers.volume.create" | "containers.network.create" => json!({ "name": "fresh" }),
        _ => json!({ "id": "one" }),
    }
}

async fn settled(harness: &Harness, expected: &str) {
    eventually("the operation ends", async || {
        let tasks = rows(harness, TASKS).await;
        !tasks.is_empty()
            && tasks
                .iter()
                .all(|state| state == "done" || state == "failed")
    })
    .await;
    assert_eq!(rows(harness, OPERATIONS).await, [expected]);
}

async fn started(harness: &Harness, name: &str) -> Value {
    let id = id_of(harness, "container", name).await;
    crate::data(harness, "containers.container.start", json!({ "id": id })).await
}

fn stopped() -> Answer {
    Answer::Gives(listing(vec![own("web", 'a', false, 1)], Vec::new()))
}

#[tokio::test]
async fn a_container_offers_only_what_its_kind_and_state_allow() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    let mut shared = own("shared", '7', true, 7);
    shared["shares_ids"] = json!(true);
    agent.answers(
        "containers.engine.info",
        Answer::Gives(json!({
            "kind": "podman", "version": "5.7.0", "root_dir": "/", "shares_ids": true,
            "accepts_shared_ids": false,
        })),
    );
    agent.answers(
        "containers.list",
        Answer::Gives(listing(
            vec![
                own("own-on", '1', true, 1),
                own("own-off", '2', false, 2),
                container("foreign-on", '3', "foreign", true),
                container("foreign-off", '4', "foreign", false),
                container("violator-on", '5', "violator", true),
                container("violator-off", '6', "violator", false),
                shared,
            ],
            vec![record(8, "missing", "running")],
        )),
    );
    polled(&harness).await;

    let page = listed(&harness, "containers.container.list").await;
    let mut offered: Vec<String> = Vec::new();
    for row in page["data"].as_array().expect("the rows") {
        let mut may = Vec::new();
        for (flag, action) in [
            ("canStart", "start"),
            ("canStop", "stop"),
            ("canRestart", "restart"),
            ("canRemove", "remove"),
        ] {
            if row[flag] == json!(true) {
                may.push(action);
            } else {
                let function = format!("containers.container.{action}");
                assert_eq!(
                    refused(&harness, &function, json!({ "id": row["id"] })).await,
                    "containers.container.error.not_offered",
                    "{row}"
                );
            }
        }
        offered.push(format!("{} {}", row["name"], may.join(" ")).replace('"', ""));
    }
    offered.sort();
    assert_eq!(
        offered,
        [
            "foreign-off start remove",
            "foreign-on stop restart",
            "missing remove",
            "own-off start remove",
            "own-on stop restart remove",
            "shared stop remove",
            "violator-off start",
            "violator-on stop restart",
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_action_reaches_the_agent_once_is_audited_and_is_followed_by_a_poll() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.list", stopped());
    agent.answers("containers.start", Answer::Gives(json!({ "container": 1 })));
    polled(&harness).await;
    agent.answers(
        "containers.list",
        Answer::Gives(listing(vec![own("web", 'a', true, 1)], Vec::new())),
    );

    let accepted = started(&harness, "web").await;
    settled(&harness, "containers.container.start|web|done").await;
    assert_eq!(
        agent.asked("containers.start"),
        [json!({ "id": hex('a'), "op": accepted["operation"] })]
    );
    assert_eq!(
        rows(&harness, "SELECT status FROM containers_container").await,
        ["running"]
    );
    harness
        .registry()
        .services()
        .get::<Flush>()
        .expect("the audit module provides the flush")
        .flush()
        .await
        .expect("the audit is written");
    let login = &harness.principal(Who::Admin).login;
    assert_eq!(
        rows(&harness, CLOSED).await,
        [format!("{login}|containers.container.start|web|local|done")]
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_same_key_gives_the_former_operation() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.list", stopped());
    agent.answers("containers.start", Answer::Gives(json!({ "container": 1 })));
    polled(&harness).await;
    let params = json!({ "id": id_of(&harness, "container", "web").await });
    let mut operations = Vec::new();
    for _ in 0..2 {
        let options = CallOptions {
            idempotency_key: Some("the-same-key".to_owned()),
            ..CallOptions::default()
        };
        let reply = harness
            .call_with(
                harness.principal(Who::Admin),
                "containers.container.start",
                params.clone(),
                options,
            )
            .await;
        operations.push(reply.data().expect("an answer")["operation"].clone());
    }
    assert_eq!(operations[0], operations[1]);
    settled(&harness, "containers.container.start|web|done").await;
    assert_eq!(agent.asked("containers.start").len(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn after_a_lost_answer_the_outcome_is_asked_and_the_action_is_not_repeated() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.list", stopped());
    agent.answers("containers.start", Answer::Silent);
    agent.answers(
        "containers.op.state",
        Answer::Gives(json!({ "outcome": { "done": { "container": 1 } } })),
    );
    polled(&harness).await;

    let accepted = started(&harness, "web").await;
    settled(&harness, "containers.container.start|web|done").await;
    assert_eq!(agent.asked("containers.start").len(), 1);
    assert_eq!(
        agent.asked("containers.op.state"),
        [json!({ "op": accepted["operation"] })]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_action_the_agent_never_got_is_sent_again_under_the_same_number() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.list", stopped());
    agent.answers_next("containers.start", Answer::Silent);
    agent.answers("containers.start", Answer::Gives(json!({ "container": 1 })));
    agent.answers(
        "containers.op.state",
        Answer::Refuses("containers.failed.not_found", json!({})),
    );
    polled(&harness).await;

    started(&harness, "web").await;
    settled(&harness, "containers.container.start|web|done").await;
    let asked = agent.asked("containers.start");
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0], asked[1]);
    harness.finish().await;
}

#[tokio::test]
async fn a_refusal_of_the_agent_is_kept_in_words() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.list", stopped());
    agent.answers(
        "containers.start",
        Answer::Refuses(
            "containers.denied.policy",
            json!({ "why": "containers.violation.engine_socket", "path": "/run/docker.sock" }),
        ),
    );
    polled(&harness).await;

    started(&harness, "web").await;
    settled(&harness, "containers.container.start|web|failed").await;
    let reasons = rows(&harness, REASONS).await;
    assert!(
        reasons[0].contains("it reaches the engine through /run/docker.sock"),
        "{reasons:?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_short_name_of_an_image_is_pulled_whole_and_a_wrong_one_is_refused() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.image.pull", Answer::Gives(json!({})));
    polled(&harness).await;

    let pull = "containers.image.pull";
    assert_eq!(
        refused(&harness, pull, json!({ "reference": "No such image" })).await,
        "containers.image.error.reference"
    );
    let accepted = crate::data(&harness, pull, json!({ "reference": "nginx:1.29" })).await;
    let name = "docker.io/library/nginx:1.29";
    settled(&harness, &format!("{pull}|{name}|done")).await;
    assert_eq!(
        agent.asked(pull),
        [json!({ "reference": name, "credentials": null, "op": accepted["operation"] })]
    );
    harness.finish().await;
}

#[tokio::test]
async fn what_is_used_is_not_removed_and_servers_are_not_added() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    let used = id_of(&harness, "volume", "kept").await;
    for (function, params, key) in [
        (
            "containers.volume.remove",
            json!({ "id": used }),
            "containers.volume.error.kept",
        ),
        (
            "containers.server.create",
            json!({ "name": "build-01" }),
            "containers.server.error.only_local",
        ),
        (
            "containers.server.delete",
            json!({ "id": "one" }),
            "containers.server.error.only_local",
        ),
    ] {
        assert_eq!(refused(&harness, function, params).await, key);
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_key_for_reading_does_nothing() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    for function in ACTIONS {
        let reply = harness
            .call_as_principal(&reader, function, wanted(function))
            .await;
        let key = reply.error().map(|error| error.key.as_str());
        assert_eq!(key, Some("keel.error.token_read_only"), "{function}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_turned_off_component_takes_its_actions_and_its_poll_away() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    crate::data(
        &harness,
        crate::OFF,
        json!({ "ids": ["containers.container"] }),
    )
    .await;
    eventually("the component is off", async || {
        harness
            .registry()
            .components()
            .off()
            .contains("containers.container")
    })
    .await;
    for function in ACTIONS {
        assert_eq!(
            refused(&harness, function, wanted(function)).await,
            "keel.error.component_off",
            "{function}"
        );
    }
    polled(&harness).await;
    assert!(agent.asked("containers.engine.info").is_empty());
    harness.finish().await;
}
