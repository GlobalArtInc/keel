use std::collections::BTreeSet;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keel_host::api::{Host, HostExecutor, Origin};
use keel_sdk::prelude::*;
use keel_testkit::{Builder, FakeNodes, Harness};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PRODUCT: &str = "probe";
const PATIENCE: Duration = Duration::from_secs(20);

static LEDGER: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

struct Entry {
    name: String,
    operation: u64,
    attempt: u64,
    done: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

#[derive(Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
struct Named {
    name: String,
    caller: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Start {
    machine: String,
    operation: u64,
    attempt: u64,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
struct Started {
    operation: u64,
}

type Answered<T> = std::result::Result<T, AgentOpError>;

fn name(scope: &dyn AgentScope) -> String {
    scope.policy()["name"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn named(scope: &dyn AgentScope, _: Nothing) -> Answered<Named> {
    Ok(Named {
        name: name(scope),
        caller: format!("{:?}", scope.caller()),
    })
}

fn seen(scope: &dyn AgentScope, _: Nothing) -> Answered<Option<i64>> {
    let contact = scope.contact().and_then(|contact| contact.recorded_at);
    Ok(contact.map(|at| at.timestamp_millis()))
}

fn start(scope: &dyn AgentScope, args: Start) -> Answered<Started> {
    let (name, operation) = (name(scope), args.operation);
    let mut ledger = LEDGER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let known = ledger
        .iter()
        .any(|entry| entry.name == name && entry.operation == operation);
    ledger.push(Entry {
        name,
        operation,
        attempt: args.attempt,
        done: !known,
    });
    Ok(Started { operation })
}

fn echo(scope: &dyn AgentScope, _: Nothing) -> Answered<(String, AgentStream)> {
    let (near, far) = UnixStream::pair()
        .map_err(|error| AgentOpError::new("host.error.io", error.to_string()))?;
    std::thread::spawn(move || std::io::copy(&mut &far, &mut &far));
    Ok((name(scope), AgentStream::from(near)))
}

static PROBE: ModuleDef = ModuleDef {
    id: "probe",
    version: "0.1.0",
    sdk: VERSION,
    requires: &["host"],
    migrations: None,
    init: probe,
};

fn probe(r: &mut Registrar) -> Result<()> {
    r.require::<dyn HostExecutor>()
        .contribute(AgentOp::read::<Nothing, Named>("probe.name", named))
        .contribute(AgentOp::read::<Nothing, Option<i64>>("probe.seen", seen))
        .contribute(AgentOp::on_object::<Start, Started>(
            "probe.start",
            |args| args.machine.clone(),
            start,
        ))
        .contribute(AgentOp::stream::<Nothing, String>("probe.echo", echo));
    Ok(())
}

struct Cluster {
    nodes: FakeNodes,
    ids: [Id; 3],
    executor: Arc<dyn HostExecutor>,
    harness: Harness,
}

impl Cluster {
    async fn start() -> Self {
        let nodes = FakeNodes::new();
        let ids = ["first", "second", "third"].map(|name| {
            let id = Id::generate();
            nodes.agent(id, &policy(name));
            id
        });
        Self::booted(nodes, ids, Harness::new()).await
    }

    async fn restarted(self) -> Self {
        let Self {
            nodes,
            ids,
            executor,
            harness,
        } = self;
        drop(executor);
        let (instance, key) = (harness.instance(), harness.key().clone());
        let database = harness.stop().await;
        let builder = Harness::new().instance(instance).key(key);
        Self::booted(nodes, ids, builder.database(database)).await
    }

    async fn booted(nodes: FakeNodes, ids: [Id; 3], builder: Builder) -> Self {
        let harness = builder
            .module(&keel_host::MODULE)
            .module(&PROBE)
            .agent(&policy("panel"))
            .nodes(&nodes)
            .boot()
            .await;
        let executor = harness
            .registry()
            .services()
            .get::<dyn HostExecutor>()
            .expect("the host module provides the executor");
        Self {
            nodes,
            ids,
            executor,
            harness,
        }
    }

    fn node(&self, id: Id) -> Host<'_> {
        self.executor.node(id).on(origin())
    }

    async fn named(&self, id: Id) -> Result<Named> {
        self.node(id).op("probe.name", &Nothing {}).await
    }

    async fn finish(self) {
        drop(self.executor);
        self.harness.finish().await;
    }
}

fn policy(name: &str) -> String {
    format!("policy:\n  products:\n    {PRODUCT}: {{ classes: {{ probe: {{ name: {name} }} }} }}\n")
}

fn origin() -> Origin {
    Origin::installation(PRODUCT, "req-1")
}

fn is(name: &str, caller: AgentCaller) -> Named {
    Named {
        name: name.to_owned(),
        caller: format!("{caller:?}"),
    }
}

fn assert_failed(error: &KeelError, node: Id, key: &str, outcome: Option<&str>) {
    assert_eq!(error.key(), key, "{error}");
    assert_eq!(error.params()["node"], node.to_string(), "{error}");
    let told = error.params().get("outcome").and_then(Value::as_str);
    assert_eq!(told, outcome, "{error}");
}

#[tokio::test]
async fn three_nodes_answer_each_for_itself_and_two_of_them_go_on_when_the_third_is_pulled_out() {
    let cluster = Cluster::start().await;
    let [first, second, third] = cluster.ids;
    let panel: Named = cluster
        .executor
        .on(origin())
        .op("probe.name", &Nothing {})
        .await
        .unwrap();
    assert_eq!(panel, is("panel", AgentCaller::Kernel));
    for (id, name) in [(first, "first"), (second, "second"), (third, "third")] {
        let answer = cluster.named(id).await.unwrap();
        assert_eq!(answer, is(name, AgentCaller::Link));
    }
    let node = cluster.node(second);
    let opened = node.stream("probe.echo", &Nothing {}).await;
    let (name, mut stream): (String, _) = opened.unwrap();
    assert_eq!(name, "second");
    stream.write_all(b"ping").await.unwrap();
    let mut heard = [0_u8; 4];
    stream.read_exact(&mut heard).await.unwrap();
    assert_eq!(&heard, b"ping");

    let socket = cluster.nodes.unplug(second).expect("the node was there");
    let end = tokio::time::timeout(PATIENCE, stream.read(&mut heard)).await;
    let broken = end.expect("the stream breaks").unwrap_err();
    assert_eq!(broken.kind(), std::io::ErrorKind::BrokenPipe);
    let error = cluster.named(second).await.unwrap_err();
    assert_failed(&error, second, "host.error.unreachable", Some("none"));
    for (id, name) in [(first, "first"), (third, "third")] {
        let answer = cluster.named(id).await.unwrap();
        assert_eq!(answer, is(name, AgentCaller::Link));
    }
    cluster.nodes.plug(second, socket);
    let answer = cluster.named(second).await.unwrap();
    assert_eq!(answer, is("second", AgentCaller::Link));
    cluster.finish().await;
}

#[tokio::test]
async fn an_operation_lost_at_any_byte_is_done_once_when_it_is_sent_again_under_its_number() {
    let cluster = Cluster::start().await;
    let [first, ..] = cluster.ids;
    let start = |attempt: u64| Start {
        machine: "web".to_owned(),
        operation: 7,
        attempt,
    };
    let mut bytes = 0_u64;
    let started: Started = loop {
        cluster.nodes.cut_after(first, bytes);
        match cluster.node(first).op("probe.start", &start(bytes)).await {
            Ok(started) => break started,
            Err(error) => {
                let outcome = if bytes == 0 { "none" } else { "unknown" };
                assert_failed(&error, first, "host.error.unreachable", Some(outcome));
            }
        }
        bytes += 1;
        assert!(bytes < 1000, "the call never came through");
    };
    assert_eq!(started, Started { operation: 7 });
    let entries: Vec<(u64, bool)> = LEDGER
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.name == "first")
        .map(|entry| (entry.attempt, entry.done))
        .collect();
    assert!(entries.len() > 1, "no lost call reached its handler");
    assert_eq!(entries.iter().filter(|(_, done)| *done).count(), 1);
    let attempts: BTreeSet<u64> = entries.iter().map(|(attempt, _)| *attempt).collect();
    assert_eq!(attempts.len(), entries.len(), "a call was sent twice");
    cluster.finish().await;
}

#[tokio::test]
async fn a_panel_that_comes_back_finds_every_node_as_it_was_left() {
    const RECORDED: i64 = 1_800_000_000_000;
    let cluster = Cluster::start().await;
    let [first, second, third] = cluster.ids;
    let told = json!({ "recordedAt": RECORDED, "term": 1 });
    let node = cluster.node(first);
    let _: Value = node.op("host.panel.seen", &told).await.unwrap();
    let socket = cluster.nodes.unplug(second).expect("the node was there");

    let cluster = cluster.restarted().await;
    for (id, recorded) in [(first, Some(RECORDED)), (third, None)] {
        let seen: Option<i64> = cluster
            .node(id)
            .op("probe.seen", &Nothing {})
            .await
            .unwrap();
        assert_eq!(seen, recorded);
    }
    let error = cluster.named(second).await.unwrap_err();
    assert_failed(&error, second, "host.error.unreachable", Some("none"));
    cluster.nodes.plug(second, socket);
    let answer = cluster.named(second).await.unwrap();
    assert_eq!(answer, is("second", AgentCaller::Link));
    cluster.finish().await;
}

#[tokio::test]
async fn a_node_is_outdated_by_its_version_only_read_in_doubt_and_sent_nothing_while_busy() {
    let cluster = Cluster::start().await;
    let [older, doubted, busy] = cluster.ids;
    for version in [None, Some("0.8.0")] {
        cluster.nodes.version(older, version);
        for (op, args, key) in [
            ("probe.name", json!({ "since": 1 }), "host.error.args"),
            ("probe.rename", json!({}), "host.error.unknown_op"),
        ] {
            let told: Result<Value> = cluster.node(older).op(op, &args).await;
            let error = told.unwrap_err();
            if version.is_none() {
                assert_failed(&error, older, key, None);
                continue;
            }
            assert_failed(&error, older, "host.error.outdated", Some("none"));
            assert_eq!(error.params()["op"], op);
            assert_eq!(error.params()["version"], "0.8.0");
        }
        let answer = cluster.named(older).await.unwrap();
        assert_eq!(answer, is("first", AgentCaller::Link));
    }

    cluster.nodes.doubt(doubted, true);
    let answer = cluster.named(doubted).await.unwrap();
    assert_eq!(answer, is("second", AgentCaller::Link));
    let node = cluster.node(doubted);
    let start = json!({ "machine": "web", "operation": 8, "attempt": 1 });
    let changed: Result<Value> = node.op("probe.start", &start).await;
    let opened: Result<(String, _)> = node.stream("probe.echo", &Nothing {}).await;
    for error in [changed.unwrap_err(), opened.map(drop).unwrap_err()] {
        assert_failed(&error, doubted, "host.error.frozen", Some("none"));
    }
    cluster.nodes.doubt(doubted, false);
    let changed: Started = node.op("probe.start", &start).await.unwrap();
    assert_eq!(changed, Started { operation: 8 });

    cluster.nodes.busy(busy, true);
    let node = cluster.node(busy);
    let named = cluster.named(busy).await.map(drop);
    let opened: Result<(String, _)> = node.stream("probe.echo", &Nothing {}).await;
    for error in [named.unwrap_err(), opened.map(drop).unwrap_err()] {
        assert_failed(&error, busy, "host.error.busy", Some("none"));
    }
    cluster.nodes.busy(busy, false);
    let answer = cluster.named(busy).await.unwrap();
    assert_eq!(answer, is("third", AgentCaller::Link));
    cluster.finish().await;
}
