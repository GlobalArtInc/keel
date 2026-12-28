use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use keel::prelude::*;
use keel_host::api::{HostExecutor, Origin};
use keel_testkit::{Builder, FakeNodes, Harness, tokio};

use crate::create::{
    CREATE, MAKE, NO_ANSWER, PROBER, PULL, VOLUME, WAIT, ended, keep_password, new_digest, nowhere,
    quieted, ready, reason,
};
use crate::support::{
    Agent, Answer, Caller, Journal, PATIENCE, done, eventually, first_polled, id_of, listing,
    nodes_audited, own, polled, rows, running,
};
use crate::terminal::{AGENT_OPEN, entered, framed, rest, talking, until, window};
use crate::{composed, data, run};

const REGISTRY: &str = "registry.example.net";
const PASSWORD: &str = "hunter2-of-the-registry-over-the-link";
const INFO: &str = "containers.engine.info";
const LIST: &str = "containers.list";
const OPERATIONS: &str = "SELECT state FROM containers_operation";
const VOLUMES: &str = "SELECT name FROM containers_volume WHERE server_id = 'build' ORDER BY name";
const THERE: &str = "SELECT concat_ws('|', server.state, one.name) FROM containers_server server JOIN containers_container one ON one.server_id = server.id WHERE server.id = 'build'";
const HERE: &str = "SELECT concat_ws('|', server.state, one.name) FROM containers_server server JOIN containers_container one ON one.server_id = server.id WHERE server.node IS NULL";
const JOINED: &str = "INSERT INTO containers_server (id, name, node, state, created_at, updated_at) VALUES ('build', 'build-01', 'node-1', 'new', now(), now())";
const BROKEN_NUMBER: &str = "UPDATE containers_server SET node = 'node-1' WHERE id = 'build'";
const CUT: &str =
    "\r\nThe connection to the server was lost. What was started here may still be running\r\n";
const MOMENT: Duration = Duration::from_millis(500);

struct Two {
    here: Agent,
    there: Agent,
    nodes: FakeNodes,
    node: Id,
    harness: Harness,
}

fn linked(nodes: &FakeNodes) -> Builder {
    composed().module(&PROBER).nodes(nodes)
}

fn only(name: &str) -> Answer {
    Answer::Gives(listing(vec![own(name, '5', true, 1)], Vec::new()))
}

fn lost() -> Answer {
    Answer::Gives(json!({ "state": "lost" }))
}

impl Two {
    async fn start() -> Self {
        let (here, there) = (Agent::start(), Agent::start());
        let (nodes, node) = (FakeNodes::new(), Id::generate());
        there.answers(LIST, only("shop"));
        ready(&there);
        nodes.plug(node, there.path());
        let harness = here.boot_of(linked(&nodes)).await;
        first_polled(&harness, "0").await;
        let joined = JOINED.replace("node-1", &node.to_string());
        run(harness.db(), &joined).await;
        polled(&harness).await;
        Self {
            here,
            there,
            nodes,
            node,
            harness,
        }
    }

    async fn asks(&self, function: &str, mut params: Value) -> Value {
        params["server"] = json!("build");
        data(&self.harness, function, params).await["operation"].clone()
    }

    async fn asks_and_loses(&self, op: &str, function: &str, params: Value) -> Value {
        let is_cut = Arc::new(AtomicBool::new(false));
        let (nodes, node, cut) = (self.nodes.clone(), self.node, Arc::clone(&is_cut));
        let talk = move |_: Caller| {
            nodes.unplug(node);
            cut.store(true, Ordering::SeqCst);
        };
        self.there.answers_next(op, Answer::Talks(Arc::new(talk)));
        let operation = self.asks(function, params).await;
        eventually("the link breaks", async || is_cut.load(Ordering::SeqCst)).await;
        tokio::time::sleep(MOMENT).await;
        self.nodes.plug(self.node, self.there.path());
        operation
    }

    fn asked_once(&self, op: &str) -> Value {
        assert!(self.here.asked(op).is_empty(), "{op}");
        let mut asked = self.there.asked(op);
        assert_eq!(asked.len(), 1, "{asked:?}");
        asked.remove(0)
    }
}

#[tokio::test]
async fn another_server_is_polled_by_itself_and_its_loss_touches_only_its_own_rows() {
    let two = Two::start().await;
    let harness = &two.harness;
    assert_eq!(rows(harness, THERE).await, ["connected|shop"]);
    two.nodes.version(two.node, "0.5.0");
    let late = json!([{ "name": "late", "driver": "local", "is_ours": true, "used_by": [] }]);
    two.there
        .answers("containers.volume.list", Answer::Gives(late));
    polled(harness).await;
    assert_eq!(rows(harness, VOLUMES).await, ["late"]);

    let hang = |_caller: Caller| thread::sleep(PATIENCE);
    two.there.answers_next(INFO, Answer::Talks(Arc::new(hang)));
    two.here.answers(LIST, only("fresh"));
    tokio::join!(polled(harness), async {
        eventually("the server of the panel is read", async || {
            rows(harness, HERE).await == ["connected|fresh"]
        })
        .await;
        two.nodes.unplug(two.node);
    });
    polled(harness).await;
    assert_eq!(rows(harness, THERE).await, ["silent|shop"]);
    two.nodes.plug(two.node, two.there.path());
    polled(harness).await;
    assert_eq!(rows(harness, THERE).await, ["connected|shop"]);

    two.nodes.busy(two.node, true);
    polled(harness).await;
    polled(harness).await;
    assert_eq!(rows(harness, THERE).await, ["silent|shop"]);
    assert_eq!(rows(harness, HERE).await, ["connected|fresh"]);
    two.harness.finish().await;
}

#[tokio::test]
async fn what_did_not_leave_waits_for_the_way_and_is_done_once() {
    let two = Two::start().await;
    two.nodes.busy(two.node, true);
    let operation = two.asks(VOLUME, json!({ "name": "fresh" })).await;
    eventually("the operation begins", async || {
        rows(&two.harness, OPERATIONS).await == ["sent"]
    })
    .await;
    tokio::time::sleep(MOMENT).await;
    assert!(two.there.asked(VOLUME).is_empty());
    two.nodes.busy(two.node, false);
    ended(&two.harness, VOLUME, "done").await;
    let made = two.asked_once(VOLUME);
    assert_eq!(made, json!({ "name": "fresh", "op": operation }));
    let node = two.node.to_string();
    assert_eq!(nodes_audited(&two.harness, VOLUME).await, [node]);
    two.harness.finish().await;
}

#[tokio::test]
async fn a_creation_whose_answer_is_lost_is_finished_under_its_number_and_made_once() {
    let two = Two::start().await;
    let asked = json!({ "image": "nginx", "name": "fresh" });
    let operation = two.asks_and_loses(MAKE, CREATE, asked).await;
    ended(&two.harness, CREATE, "done").await;
    assert_eq!(two.asked_once(MAKE)["op"], operation);
    assert_eq!(two.asked_once(WAIT), json!({ "op": operation }));
    two.harness.finish().await;
}

#[tokio::test]
async fn a_volume_of_unknown_fate_is_neither_made_again_nor_called_a_failure() {
    let two = Two::start().await;
    two.there.answers(WAIT, lost());
    let read = two.there.asked(INFO).len();
    let asked = json!({ "name": "fresh" });
    let operation = two.asks_and_loses(VOLUME, VOLUME, asked).await;
    ended(&two.harness, VOLUME, "lost").await;
    let told = json!({ "key": "containers.container.error.lost", "params": { "name": "fresh" } });
    assert_eq!(reason(&two.harness).await, told);
    assert_eq!(two.asked_once(VOLUME)["op"], operation);
    assert!(two.there.asked(INFO).len() > read);
    two.harness.finish().await;
}

#[tokio::test]
async fn an_outdated_and_a_frozen_server_end_an_operation_at_once_in_their_own_words() {
    let two = Two::start().await;
    two.nodes.version(two.node, "0.5.0");
    for (is_frozen, refusal, key, asked) in [
        (false, "host.error.unknown_op", "host.error.outdated", 1),
        (true, "host.error.unknown_op", "host.error.frozen", 1),
        (false, "host.error.io", "host.error.io", 2),
    ] {
        two.there.answers(VOLUME, Answer::Fails(refusal));
        two.nodes.doubt(two.node, is_frozen);
        two.asks(VOLUME, json!({ "name": "fresh" })).await;
        ended(&two.harness, VOLUME, "failed").await;
        assert_eq!(reason(&two.harness).await["key"], json!(key));
        assert_eq!(two.there.asked(VOLUME).len(), asked);
    }
    let told = json!({ "detail": "as the test asked", "node": two.node.to_string() });
    assert_eq!(reason(&two.harness).await["params"], told);
    two.harness.finish().await;
}

#[tokio::test]
async fn an_operation_without_a_way_is_refused_when_it_waited_and_kept_when_it_was_sent() {
    let two = Two::start().await;
    two.there.answers(WAIT, running());
    let asked = json!({ "image": "nginx", "name": "fresh" });
    two.asks(CREATE, asked).await;
    eventually("the container is being made", async || {
        !two.there.asked(WAIT).is_empty()
    })
    .await;
    quieted(&two.harness).await;
    two.asks(VOLUME, json!({ "name": "later" })).await;
    run(two.harness.db(), BROKEN_NUMBER).await;
    let database = two.harness.stop().await;
    let before = two.there.asked(WAIT).len();

    two.there
        .answers(WAIT, done(json!({ "image": new_digest() })));
    let harness = two.here.boot_on_of(database, linked(&two.nodes)).await;
    let states = "SELECT concat_ws('|', function, state) FROM containers_operation ORDER BY id";
    let kept = [format!("{CREATE}|sent"), format!("{VOLUME}|failed")];
    eventually("the one that waited is refused", async || {
        rows(&harness, states).await == kept
    })
    .await;
    assert_eq!(reason(&harness).await["key"], json!(NO_ANSWER));
    assert_eq!(two.there.asked(WAIT).len(), before);
    let mended = BROKEN_NUMBER.replace("node-1", &two.node.to_string());
    run(harness.db(), &mended).await;
    let ended = [format!("{CREATE}|done"), format!("{VOLUME}|failed")];
    eventually("the one that was sent is finished", async || {
        rows(&harness, states).await == ended
    })
    .await;
    assert_eq!(two.there.asked(MAKE).len(), 1);
    assert!(two.there.asked(VOLUME).is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_terminal_on_another_server_closes_with_the_link() {
    let two = Two::start().await;
    two.there.answers(AGENT_OPEN, talking());
    let id = id_of(&two.harness, "container", "shop").await;
    let http = two.harness.http().await;
    let mut pipe = entered(&http, &window(&id, "sh")).await;
    pipe.send(&framed(b"ping")).await;
    until(&mut pipe, "ping").await;
    two.nodes.unplug(two.node);
    assert_eq!(rest(&mut pipe).await, CUT);
    two.asked_once(AGENT_OPEN);
    http.stop().await.expect("the server stops");
    two.harness.finish().await;
}

#[tokio::test]
async fn the_password_of_a_registry_goes_to_the_server_in_the_pull_alone() {
    let journal = Journal::of_the_process();
    let two = Two::start().await;
    keep_password(&two.harness, REGISTRY, PASSWORD).await;
    two.there.answers(WAIT, lost());
    let shop = json!({ "reference": format!("{REGISTRY}/shop:3") });
    let operation = two.asks_and_loses(PULL, PULL, shop).await;
    ended(&two.harness, PULL, "lost").await;
    let credentials = json!({ "username": "ci", "password": PASSWORD });
    assert_eq!(two.asked_once(PULL)["credentials"], credentials);
    assert!(!two.asked_once(WAIT).to_string().contains(PASSWORD));
    nowhere(&two.harness, &[PASSWORD]).await;
    let own = journal.about(operation.as_str().expect("a number"));
    assert!(own.contains("is not known yet"), "{own}");
    assert!(journal.about(PASSWORD).is_empty());
    two.harness.finish().await;
}

#[tokio::test]
async fn an_agent_of_the_same_version_serves_every_operation_the_panel_calls() {
    let (agent, nodes, node) = (Agent::start(), FakeNodes::new(), Id::generate());
    let policy = "policy:\n  products:\n    containers: { classes: { containers: {} } }\n";
    nodes.agent(node, policy);
    let harness = agent.boot_of(linked(&nodes)).await;
    let executor = harness.registry().services().get::<dyn HostExecutor>();
    let executor = executor.expect("the host module provides the executor");
    let asked = Origin::installation("containers", "req-1").at(node);
    let facts = executor.execute(&asked, "host.node.facts", json!({})).await;
    let served = facts.expect("the facts of the node")["ops"].clone();
    let served = served.as_array().expect("the operations");
    let mut called = include_str!("../../crates/containers-core/src/ops.rs")
        .lines()
        .filter_map(|line| line.split_once(": &str = \"")?.1.strip_suffix("\";"))
        .filter(|name| name.starts_with("containers.") && !name.contains(".failed."));
    assert!(called.clone().any(|op| op == MAKE));
    assert_eq!(called.find(|op| !served.contains(&json!(op))), None);
    drop(executor);
    harness.finish().await;
}
