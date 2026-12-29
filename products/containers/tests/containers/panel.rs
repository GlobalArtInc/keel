use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::sdk::sea_orm::ConnectionTrait;
use keel::sdk::serde_json;
use keel::types::{AssistantRight, Scope};
use keel_system::audit::api::Flush;
use keel_system::tasks::api::Drain;
use keel_testkit::{CallOptions, Harness, Who, tokio};

use crate::publications::remembers;
use crate::support::{
    Agent, Answer, container, done, eventually, failed, hex, id_of, listed, listing, nodes_audited,
    own, polled, record, refused, rows, running,
};

const OPERATIONS: &str = "SELECT concat_ws('|', function, name, state) FROM containers_operation ORDER BY created_at, id";
const REASONS: &str = "SELECT error FROM containers_operation";
const TASKS: &str = "SELECT state FROM task_job";
const PROGRESS: &str =
    "SELECT concat_ws('|', progress_done, progress_total, message) FROM task_job";
const WAIT: &str = "containers.op.wait";
const PULL: &str = "containers.image.pull";
const STATE: &str = "containers.update.state";
const BROKEN_NUMBER: &str = "node-1";
const NGINX: &str = "docker.io/library/nginx:1.29";
const CLOSED: &str = "SELECT concat_ws('|', principal_login, after->>'function', after->>'name', after->>'server', after->>'outcome') FROM audit_call WHERE function = 'containers.container.operation.close'";
const ACTIONS: [&str; 14] = [
    "containers.container.create",
    "containers.container.start",
    "containers.container.stop",
    "containers.container.restart",
    "containers.container.remove",
    "containers.container.update",
    "containers.container.revert",
    "containers.image.pull",
    "containers.image.remove",
    "containers.volume.create",
    "containers.volume.remove",
    "containers.network.create",
    "containers.network.remove",
    "containers.server.engine_restart",
];

const REACTIONS: [&str; 2] = [
    "call containers.publication.behind",
    "call containers.publication.follow",
];

fn wanted(function: &str) -> Value {
    match function {
        "containers.container.create" => json!({ "image": "nginx", "name": "fresh" }),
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
                .all(|state| ["done", "failed", "cancelled"].contains(&state.as_str()))
    })
    .await;
    assert_eq!(rows(harness, OPERATIONS).await, [expected]);
}

async fn acted(harness: &Harness, action: &str, name: &str) -> Value {
    let id = id_of(harness, "container", name).await;
    let function = format!("containers.container.{action}");
    crate::data(harness, &function, json!({ "id": id })).await
}

async fn started(harness: &Harness, name: &str) -> Value {
    acted(harness, "start", name).await
}

fn stopped() -> Answer {
    Answer::Gives(listing(vec![own("web", 'a', false, 1)], Vec::new()))
}

#[tokio::test]
async fn a_container_offers_only_what_its_kind_and_state_allow() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    let mut replaced = own("own-on", '1', true, 1);
    replaced["record"]["has_previous"] = json!(true);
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
                replaced,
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
            ("canUpdate", "update"),
            ("canRevert", "revert"),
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
            "own-off start update remove",
            "own-on stop restart update revert remove",
            "shared stop remove",
            "violator-off start",
            "violator-on stop restart",
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_violator_says_why_it_breaks_the_policy() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    let mut violator = container("root", '1', "violator", true);
    violator["reasons"] = json!([
        { "key": "containers.violation.privileged", "params": {} },
        { "key": "containers.violation.capability", "params": { "capability": "SYS_ADMIN" } },
    ]);
    agent.answers(
        "containers.list",
        Answer::Gives(listing(vec![violator], Vec::new())),
    );
    polled(&harness).await;

    let page = listed(&harness, "containers.container.list").await;
    assert_eq!(
        page["data"][0]["note"],
        json!("It runs with all the rights of the server; the capability SYS_ADMIN is given")
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_action_reaches_the_agent_once_is_audited_and_is_followed_by_a_poll() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.list", stopped());
    agent.answers("containers.start", running());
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
async fn an_assistant_with_the_right_to_change_starts_stops_and_restarts_and_leaves_its_mark() {
    for (action, is_up, comes_up) in [
        ("start", false, true),
        ("stop", true, false),
        ("restart", true, true),
    ] {
        let agent = Agent::start();
        let harness = agent.boot().await;
        let web = |is_up| Answer::Gives(listing(vec![own("web", 'a', is_up, 1)], Vec::new()));
        let op = format!("containers.{action}");
        agent.answers("containers.list", web(is_up));
        agent.answers(&op, running());
        polled(&harness).await;
        agent.answers("containers.list", web(comes_up));
        let function = format!("containers.container.{action}");
        let params = json!({ "id": id_of(&harness, "container", "web").await });

        let removing = harness.assistant(Who::Admin, &[AssistantRight::Remove]);
        let reply = harness
            .call_as_principal(&removing, &function, params.clone())
            .await;
        assert_eq!(
            reply.error().expect("a refusal").key,
            "keel.error.token_scope"
        );
        assert!(rows(&harness, OPERATIONS).await.is_empty());
        assert!(rows(&harness, TASKS).await.is_empty());

        let changing = harness.assistant(Who::Admin, &[AssistantRight::Change]);
        let options = CallOptions {
            request_id: Some("req-assistant".to_owned()),
            ..CallOptions::default()
        };
        let reply = harness
            .call_with(&changing, &function, params, options)
            .await;
        assert!(reply.data().is_some(), "{:?}", reply.error());
        settled(&harness, &format!("{function}|web|done")).await;
        let asked = agent.asked(&op);
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0]["keep"], json!(true));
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
            [format!("{login}|{function}|web|local|done")]
        );
        let unmarked = harness.unmarked("req-assistant").await;
        assert!(
            unmarked
                .iter()
                .all(|line| REACTIONS.contains(&line.as_str())),
            "{unmarked:?}"
        );
        harness.finish().await;
    }
}

#[tokio::test]
async fn a_server_whose_number_is_not_one_says_so_and_gets_no_operation_and_no_task() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    let id = id_of(&harness, "container", "db").await;
    let page = crate::data(&harness, "containers.container.get", json!({ "id": id })).await;
    assert_eq!(page["canChangePorts"], json!(true));
    let ops = ["containers.get", "containers.start", WAIT];
    let before = agent.order(&ops);
    let joined = format!("UPDATE containers_server SET node = '{BROKEN_NUMBER}'");
    crate::run(harness.db(), &joined).await;

    let page = crate::data(&harness, "containers.container.get", json!({ "id": id })).await;
    assert_eq!(page["isStale"], json!(true));
    assert_eq!(page["reason"], json!("The host agent does not answer"));
    assert_eq!(page["canChangePorts"], json!(false));
    let function = "containers.container.start";
    assert_eq!(
        refused(&harness, function, json!({ "id": id })).await,
        "containers.server.error.no_answer"
    );
    assert!(rows(&harness, OPERATIONS).await.is_empty());
    assert!(rows(&harness, TASKS).await.is_empty());
    assert_eq!(agent.order(&ops), before);
    assert_eq!(nodes_audited(&harness, function).await, [""]);
    harness.finish().await;
}

#[tokio::test]
async fn the_task_of_an_action_is_titled_with_the_action_and_the_name() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.restart", running());
    polled(&harness).await;

    let accepted = acted(&harness, "restart", "web").await;
    let task = crate::data(&harness, "task.get", accepted["task"].clone()).await;
    assert_eq!(
        task["title"],
        json!({ "key": "containers.task.container.restart", "params": { "name": "web" } })
    );
    settled(&harness, "containers.container.restart|web|done").await;
    harness.finish().await;
}

#[tokio::test]
async fn the_same_key_gives_the_former_operation() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.list", stopped());
    agent.answers("containers.start", running());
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
    polled(&harness).await;

    let accepted = started(&harness, "web").await;
    settled(&harness, "containers.container.start|web|done").await;
    assert_eq!(agent.asked("containers.start").len(), 1);
    assert_eq!(agent.asked(WAIT), [json!({ "op": accepted["operation"] })]);
    harness.finish().await;
}

#[tokio::test]
async fn an_action_the_agent_never_got_is_sent_again_under_the_same_number() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.list", stopped());
    agent.answers_next("containers.start", Answer::Silent);
    agent.answers("containers.start", running());
    agent.answers_next(
        WAIT,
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
    agent.answers("containers.start", running());
    agent.answers(
        WAIT,
        failed(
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
async fn a_work_lost_with_the_agent_is_told_as_lost_and_not_begun_again() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.list", stopped());
    agent.answers("containers.start", running());
    agent.answers(WAIT, Answer::Gives(json!({ "state": "lost" })));
    polled(&harness).await;

    started(&harness, "web").await;
    settled(&harness, "containers.container.start|web|lost").await;
    assert_eq!(agent.asked("containers.start").len(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_work_the_busy_agent_did_not_take_is_sent_until_it_is_taken() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.list", stopped());
    agent.answers_next(
        "containers.start",
        Answer::Refuses("containers.failed.busy", json!({})),
    );
    agent.answers("containers.start", running());
    polled(&harness).await;

    started(&harness, "web").await;
    settled(&harness, "containers.container.start|web|done").await;
    let asked = agent.asked("containers.start");
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0], asked[1]);
    harness.finish().await;
}

#[tokio::test]
async fn a_short_name_of_an_image_is_pulled_whole_and_a_wrong_one_is_refused() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers(PULL, running());
    polled(&harness).await;

    let wrong = json!({ "reference": "No such image" });
    let reply = harness.call(Who::Admin, PULL, wrong).await;
    let error = reply.error().expect("a refusal");
    let told: Vec<(&str, Option<&str>)> = error
        .fields
        .iter()
        .map(|field| (field.path.as_str(), field.key.as_deref()))
        .collect();
    assert_eq!(
        told,
        [("reference", Some("containers.image.error.reference"))]
    );
    let accepted = crate::data(&harness, PULL, json!({ "reference": "nginx:1.29" })).await;
    settled(&harness, &format!("{PULL}|{NGINX}|done")).await;
    assert_eq!(
        agent.asked(PULL),
        [json!({ "reference": NGINX, "credentials": null, "op": accepted["operation"] })]
    );
    harness.finish().await;
}

#[tokio::test]
async fn while_an_image_is_pulled_its_percent_is_shown_and_the_poll_goes_on() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers(PULL, running());
    agent.answers(
        WAIT,
        Answer::Gives(json!({ "state": "running", "percent": 40 })),
    );
    polled(&harness).await;
    crate::data(&harness, PULL, json!({ "reference": "nginx:1.29" })).await;
    let forty = "40|100|containers.container.progress.pull";
    eventually("the percent is shown", async || {
        rows(&harness, PROGRESS).await == [forty]
    })
    .await;

    let polls = agent.asked("containers.engine.info").len();
    agent.answers("containers.list", stopped());
    polled(&harness).await;
    assert!(agent.asked("containers.engine.info").len() > polls);
    assert_eq!(
        rows(&harness, "SELECT name FROM containers_container").await,
        ["web"]
    );
    assert_eq!(rows(&harness, TASKS).await, ["running"]);

    agent.answers(WAIT, done(json!({ "image": "sha256:1" })));
    settled(&harness, &format!("{PULL}|{NGINX}|done")).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_cancelled_pull_is_stopped_on_the_server() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers(PULL, running());
    agent.answers(WAIT, running());
    agent.answers("containers.op.cancel", running());
    polled(&harness).await;
    let accepted = crate::data(&harness, PULL, json!({ "reference": "nginx:1.29" })).await;
    eventually("the pull is asked about", async || {
        !agent.asked(WAIT).is_empty()
    })
    .await;

    crate::data(
        &harness,
        "task.cancel",
        json!({ "id": accepted["task"]["id"] }),
    )
    .await;
    eventually("the agent is told to stop", async || {
        !agent.asked("containers.op.cancel").is_empty()
    })
    .await;
    agent.answers(WAIT, failed("containers.failed.interrupted", json!({})));
    settled(&harness, &format!("{PULL}|{NGINX}|cancelled")).await;
    assert_eq!(rows(&harness, TASKS).await, ["cancelled"]);
    assert_eq!(
        agent.asked("containers.op.cancel"),
        [json!({ "op": accepted["operation"] })]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_update_pulls_the_image_and_goes_on_only_with_another_digest() {
    let new = format!("sha256:{}", hex('9'));
    let same = format!("sha256:{}", hex('e'));
    let healthy = json!({ "step": "commit", "outcome": { "done": { "container": 1 } } });
    let sick = json!({ "step": "undo-start", "outcome": { "failed": {
        "key": "containers.failed.not_healthy", "params": {},
    } } });
    for (digest, state, ended, is_changed) in [
        (&new, healthy.clone(), "done", true),
        (&same, healthy, "done", false),
        (&new, sick, "failed", true),
    ] {
        let agent = Agent::start();
        let harness = agent.boot().await;
        let update = "containers.update.start";
        agent.answers(PULL, running());
        agent.answers(update, running());
        agent.answers(WAIT, done(json!({ "image": digest })));
        agent.answers("containers.update.state", Answer::Gives(state));
        agent.answers_next(
            "containers.update.state",
            Answer::Gives(json!({ "step": "check", "outcome": null })),
        );
        polled(&harness).await;

        let accepted = acted(&harness, "update", "web").await;
        settled(
            &harness,
            &format!("containers.container.update|web|{ended}"),
        )
        .await;
        let pulled = agent.asked(PULL);
        assert_eq!(pulled.len(), 1);
        assert_eq!(pulled[0]["reference"], json!(NGINX));
        assert_ne!(pulled[0]["op"], accepted["operation"]);
        let expected = is_changed.then(|| {
            json!({
                "op": accepted["operation"], "id": hex('a'), "reference": NGINX, "digest": digest,
            })
        });
        assert_eq!(agent.asked(update), Vec::from_iter(expected));
        let shown = if is_changed {
            "4|6|containers.container.progress.check"
        } else {
            "100|100|containers.container.progress.same"
        };
        assert_eq!(rows(&harness, PROGRESS).await, [shown]);
        if ended == "failed" {
            let reasons = rows(&harness, REASONS).await;
            assert!(
                reasons[0].contains("The container did not become healthy in time"),
                "{reasons:?}"
            );
        }
        harness.finish().await;
    }
}

fn at(step: &str, stuck: &Value) -> Answer {
    Answer::Gives(json!({ "step": step, "stuck": stuck, "outcome": null }))
}

async fn updated(agent: &Agent, harness: &Harness, state: Answer) {
    agent.answers(PULL, running());
    agent.answers("containers.update.start", running());
    let digest = format!("sha256:{}", hex('9'));
    agent.answers(WAIT, done(json!({ "image": digest })));
    agent.answers(STATE, state);
    acted(harness, "update", "web").await;
    eventually("the update goes on", async || {
        !agent.asked(STATE).is_empty()
    })
    .await;
}

#[tokio::test]
async fn a_foreign_key_of_a_failed_update_is_told_as_a_reason_without_words() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    let undone = json!({ "step": "undo-start", "outcome": { "failed": {
        "key": "panel.site.error.name", "params": { "name": "x" },
    } } });
    updated(&agent, &harness, Answer::Gives(undone)).await;
    settled(&harness, "containers.container.update|web|failed").await;
    let reasons = rows(&harness, REASONS).await;
    let reason: Value = serde_json::from_str(&reasons[0]).expect("a reason");
    assert_eq!(
        reason,
        json!({ "key": "containers.container.error.rolled_back", "params": {
            "cause": "The server refused for a reason without a description: panel.site.error.name",
            "key": "panel.site.error.name",
        } })
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_operation_ends_although_the_number_it_made_has_a_character_no_table_takes() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    agent.answers("containers.engine.info", Answer::Silent);
    let new = json!({
        "id": format!("{}\u{0}", hex('9')), "image": format!("sha256:\u{0}{}", hex('9')),
    });
    let made = json!({ "step": "commit", "outcome": { "done": new } });
    updated(&agent, &harness, Answer::Gives(made)).await;
    settled(&harness, "containers.container.update|web|done").await;
    let numbers =
        "SELECT concat_ws('|', engine_id, digest) FROM containers_container WHERE name = 'web'";
    assert_eq!(
        rows(&harness, numbers).await,
        [format!("{}|sha256:{}", hex('9'), hex('9'))]
    );
    harness.finish().await;
}

#[tokio::test]
async fn while_an_operation_goes_on_no_other_is_offered_and_the_next_one_knows_the_new_number() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    updated(&agent, &harness, at("check", &Value::Null)).await;
    let id = id_of(&harness, "container", "web").await;
    let offered = async || {
        let page = listed(&harness, "containers.container.list").await;
        let rows = page["data"].as_array().expect("the rows").clone();
        let row = rows.into_iter().find(|row| row["name"] == json!("web"));
        row.expect("the container")["canStop"].clone()
    };
    assert_eq!(offered().await, json!(false));
    let stop = "containers.container.stop";
    assert_eq!(
        refused(&harness, stop, json!({ "id": id })).await,
        "containers.failed.in_progress"
    );

    agent.answers("containers.engine.info", Answer::Silent);
    let new = json!({ "container": 1, "id": hex('9'), "image": format!("sha256:{}", hex('9')) });
    agent.answers(
        STATE,
        Answer::Gives(json!({ "step": "commit", "outcome": { "done": new } })),
    );
    settled(&harness, "containers.container.update|web|done").await;
    assert_eq!(offered().await, json!(true));
    agent.answers("containers.stop", done(new));
    let accepted = acted(&harness, "stop", "web").await;
    eventually("the container is stopped", async || {
        !agent.asked("containers.stop").is_empty()
    })
    .await;
    assert_eq!(
        agent.asked("containers.stop"),
        [json!({ "id": hex('9'), "op": accepted["operation"] })]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_operation_whose_task_is_gone_does_not_hold_its_container() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.list", stopped());
    agent.answers("containers.start", running());
    polled(&harness).await;
    let id = id_of(&harness, "container", "web").await;
    harness
        .db()
        .execute_unprepared(&format!(
            "INSERT INTO containers_operation (id, server_id, function, name, op, args, state, object, task, created_at, updated_at) SELECT 'old', server_id, 'containers.container.stop', name, 'containers.stop', '{{}}', 'waiting', 'container:{id}', '{}', now(), now() FROM containers_container WHERE id = '{id}'",
            Id::generate()
        ))
        .await
        .expect("the former operation");
    started(&harness, "web").await;
    eventually("the new operation ends", async || {
        rows(&harness, TASKS).await == ["done"]
    })
    .await;
    let mut states = rows(&harness, "SELECT state FROM containers_operation").await;
    states.sort();
    assert_eq!(states, ["cancelled", "done"]);
    harness.finish().await;
}

#[tokio::test]
async fn an_update_that_does_not_move_names_the_service() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    updated(&agent, &harness, at("check", &Value::Null)).await;
    let step = "4|6|containers.container.progress.check";
    eventually("the step is shown", async || {
        rows(&harness, PROGRESS).await == [step]
    })
    .await;
    harness.clock().advance(TimeDelta::minutes(15));
    let asked = agent.asked(STATE).len();
    eventually("the state is asked again", async || {
        agent.asked(STATE).len() > asked + 1
    })
    .await;
    assert_eq!(rows(&harness, TASKS).await, ["running"]);
    harness.clock().advance(TimeDelta::minutes(1));
    settled(&harness, "containers.container.update|web|lost").await;
    let reasons = rows(&harness, REASONS).await;
    assert!(
        reasons[0].contains("systemctl status keel-containers.service"),
        "{reasons:?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn why_the_former_version_does_not_return_is_shown_while_it_is_tried() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    let stuck = json!({ "key": "containers.failed.engine_off", "params": {} });
    updated(&agent, &harness, at("undo-stop", &stuck)).await;
    let shown = "0|The former version is not back yet, it is being tried again. The reason: The container engine is not running";
    eventually("the reason is shown", async || {
        rows(&harness, PROGRESS).await == [shown]
    })
    .await;
    agent.answers(STATE, at("undo-start", &Value::Null));
    eventually("the way back goes on", async || {
        rows(&harness, PROGRESS).await == ["0|containers.container.progress.undo"]
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn an_outcome_that_is_not_written_down_is_not_told_as_a_way_back() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    let stuck = json!({ "key": "containers.failed.no_room", "params": {} });
    updated(&agent, &harness, at("commit", &stuck)).await;
    let shown = "5|6|The chosen version is in place, but the outcome could not be written down yet, it is being tried again. The reason: There is too little free space on the disk of the server";
    eventually("the reason is shown", async || {
        rows(&harness, PROGRESS).await == [shown]
    })
    .await;
    harness.clock().advance(TimeDelta::minutes(16));
    settled(&harness, "containers.container.update|web|lost").await;
    let reasons = rows(&harness, REASONS).await;
    let reason: Value = serde_json::from_str(&reasons[0]).expect("a reason");
    assert_eq!(
        reason["key"],
        json!("containers.container.error.unrecorded")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_stopped_engine_is_started_from_the_panel_while_the_agent_answers() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    agent.answers("containers.engine.restart", running());
    let restart = "containers.server.engine_restart";
    let volume = json!({ "name": "fresh" });
    let engine = json!({ "engine": "Docker", "command": "systemctl start docker.service" });
    for (answer, may_restart) in [
        (Answer::Silent, false),
        (
            Answer::Refuses("containers.failed.engine_stopped", engine),
            true,
        ),
    ] {
        agent.answers("containers.engine.info", answer);
        polled(&harness).await;
        polled(&harness).await;
        let servers = listed(&harness, "containers.server.list").await;
        let server = &servers["data"][0];
        assert_eq!(server["canRestart"], json!(may_restart), "{server}");
        assert_eq!(
            refused(&harness, "containers.volume.create", volume.clone()).await,
            "containers.server.error.not_connected"
        );
        let one = json!({ "id": server["id"] });
        if may_restart {
            crate::data(&harness, restart, one).await;
        } else {
            assert_eq!(
                refused(&harness, restart, one).await,
                "containers.server.error.not_connected"
            );
        }
    }
    settled(&harness, &format!("{restart}|docker|done")).await;
    assert_eq!(agent.asked("containers.engine.restart").len(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_revert_that_failed_tells_which_version_is_left() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    let mut web = own("web", 'a', true, 1);
    web["record"]["has_previous"] = json!(true);
    remembers(&agent, web.clone(), json!([]));
    agent.answers(
        "containers.list",
        Answer::Gives(listing(vec![web], Vec::new())),
    );
    agent.answers("containers.update.revert", running());
    agent.answers(
        STATE,
        Answer::Gives(json!({ "step": "undo-start", "outcome": { "failed": {
            "key": "containers.failed.not_healthy", "params": {},
        } } })),
    );
    polled(&harness).await;

    let accepted = acted(&harness, "revert", "web").await;
    settled(&harness, "containers.container.revert|web|failed").await;
    assert_eq!(
        agent.asked("containers.update.revert"),
        [json!({ "op": accepted["operation"], "id": hex('a') })]
    );
    let reasons = rows(&harness, REASONS).await;
    let reason: Value = serde_json::from_str(&reasons[0]).expect("a reason");
    assert_eq!(
        reason,
        json!({ "key": "containers.container.error.not_reverted", "params": {
            "present": "nginx:1.29 (eeeeeeeeeeee)",
            "cause": "The container did not become healthy in time",
        } })
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_action_the_drain_of_the_tasks_left_unsent_goes_on_after_the_start() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers("containers.list", stopped());
    agent.answers(
        "containers.start",
        Answer::Refuses("containers.failed.busy", json!({})),
    );
    agent.answers_next(
        WAIT,
        Answer::Refuses("containers.failed.not_found", json!({})),
    );
    polled(&harness).await;
    let accepted = started(&harness, "web").await;
    eventually("the agent is busy", async || {
        !agent.asked("containers.start").is_empty()
    })
    .await;
    let drain = harness.registry().services().get::<Drain>();
    let drain = drain.expect("the tasks module provides the drain");
    drain.quiesce(Id::generate()).await.expect("a quiet panel");
    assert_eq!(rows(&harness, TASKS).await, ["interrupted"]);
    assert_eq!(
        rows(&harness, OPERATIONS).await,
        ["containers.container.start|web|sent"]
    );

    let database = harness.stop().await;
    let before = agent.asked("containers.start").len();
    agent.answers("containers.start", running());
    let harness = agent.boot_on(database).await;
    settled(&harness, "containers.container.start|web|done").await;
    assert_eq!(
        agent.asked("containers.start")[before..],
        [json!({ "id": hex('a'), "op": accepted["operation"] })]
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
            "containers.server.invite",
            json!({ "id": "one" }),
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
    let before = agent.asked("containers.engine.info").len();
    polled(&harness).await;
    assert_eq!(agent.asked("containers.engine.info").len(), before);
    harness.finish().await;
}
