use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel_host::api::{HostExecutor, Origin};
use keel_link::message::{AgentState, Beat};
use keel_link::node::Address;
use keel_link::panel::{Beaten, Gate};
use keel_link::pki::NodeKey;
use keel_link::testing::Net;
use keel_sdk::chrono::TimeDelta;
use keel_sdk::prelude::*;
use keel_sdk::serde_json;
use keel_sdk::system::{NodeCall, NodeLinks, NodeRoute};
use keel_system::cluster::api::NodeLink;
use keel_system::cluster::{
    LINKS, Links, PROBLEM_COPIED, PROBLEM_NODES, PROBLEM_UNREACHABLE, REMOVE, RENAME, Routing,
};
use keel_testkit::{FakeNodes, Harness, tokio};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};
use tracing::{Dispatch, Level as Loudness};
use tracing_subscriber::fmt::MakeWriter;

use crate::cluster::{
    PATIENCE, answered, approved, begin, commit, composed, execute, nodes, polled, pool, rows,
    service,
};
use crate::cluster_links::{
    Disk, Machine, Panel, VERSION as AGENT, Writes, beat, free_port, listening, until,
};

const PASSWORD: &str = "hush-of-the-registry";
const LOOK: &str = "yard.look";
const PULL: &str = "yard.pull";
const TAIL: &str = "yard.tail";
const LATER: &str = "yard.later";
const BUILT_IN: &str = "host.node.facts";
const UNREACHABLE: &str = "host.error.unreachable";
const FROZEN: &str = "host.error.frozen";
const OUTDATED: &str = "host.error.outdated";

static YARD: ModuleDef = ModuleDef {
    id: "yard",
    version: "0.1.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        for operation in operations() {
            r.contribute(operation);
        }
        Ok(())
    },
};

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Credentials {
    password: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Pull {
    image: String,
    credentials: Credentials,
}

fn elsewhere<T>() -> std::result::Result<T, AgentOpError> {
    Err(AgentOpError::new("yard.error.here", "not on the panel"))
}

fn operations() -> [AgentOp; 4] {
    [
        AgentOp::read::<Nothing, String>(LOOK, |_, _| elsewhere()),
        AgentOp::read::<Nothing, String>(LATER, |_, _| elsewhere()),
        AgentOp::on_object::<Pull, String>(PULL, |args| args.image.clone(), |_, _| elsewhere()),
        AgentOp::stream::<Nothing, String>(TAIL, |_, _| elsewhere()),
    ]
}

struct Agent {
    socket: PathBuf,
    asked: Arc<Mutex<Vec<Value>>>,
    task: JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl Agent {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("agent.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = asked.clone();
        let task = tokio::spawn(async move {
            loop {
                let mut wire = BufReader::new(listener.accept().await.unwrap().0);
                let mut line = String::new();
                if wire.read_line(&mut line).await.unwrap() == 0 {
                    continue;
                }
                let request: Value = serde_json::from_str(&line).unwrap();
                let answer = match request["args"]["image"].as_str() {
                    Some("broken") => None,
                    Some("refused") => Some(json!({
                        "id": request["id"],
                        "ok": false,
                        "error": { "key": "yard.error.pull", "detail": "the registry said no" },
                    })),
                    _ => Some(json!({ "id": request["id"], "ok": true, "data": "done" })),
                };
                locked(&heard).push(request);
                if let Some(answer) = answer {
                    wire.write_all(format!("{answer}\n").as_bytes())
                        .await
                        .unwrap();
                }
            }
        });
        Self {
            socket,
            asked,
            task,
            _dir: dir,
        }
    }

    fn asked(&self) -> Vec<String> {
        let asked = locked(&self.asked);
        let names = asked.iter().map(|request| request["op"].as_str().unwrap());
        names.map(str::to_owned).collect()
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone, Default)]
struct Journal(Arc<Mutex<Vec<u8>>>);

impl Write for Journal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        locked(&self.0).extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Journal {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn linked(panel: &Panel) -> Links {
    let links = Links::new(panel.registry.clone());
    links.attach(Routing {
        db: pool(&panel.harness),
        clock: service::<dyn Clock>(&panel.harness),
        keel: "0.9.0".to_owned(),
        operations: operations().into(),
    });
    links
}

fn pull(image: &str) -> Value {
    json!({ "image": image, "credentials": { "password": PASSWORD } })
}

async fn asks(links: &dyn NodeLinks, node: &Id, op: &str, call: NodeCall) -> Result<String> {
    let args = if op == PULL { pull("site") } else { json!({}) };
    let route = links.open(node, op, &args, call).await?;
    let NodeRoute::Remote { mut stream, other } = route else {
        return Ok("local".to_owned());
    };
    let request = json!({ "id": 7, "op": op, "args": args });
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    let answer: Value = serde_json::from_str(&answer).unwrap();
    Ok(format!(
        "{} from {}",
        answer["data"].as_str().unwrap(),
        other.unwrap_or_default()
    ))
}

async fn answers(links: &dyn NodeLinks, node: &Id, op: &str) -> std::result::Result<(), String> {
    match asks(links, node, op, NodeCall::Answer).await {
        Ok(answer) => {
            assert_eq!(answer, format!("done from {AGENT}"));
            Ok(())
        }
        Err(error) => Err(error.key().to_owned()),
    }
}

fn refused(key: &str) -> std::result::Result<(), String> {
    Err(key.to_owned())
}

#[tokio::test]
async fn an_operation_goes_only_over_a_proven_session_to_an_agent_that_knows_it() {
    let panel = Panel::open().await;
    let (links, agent) = (linked(&panel), Agent::start());
    let disk = Disk::new(&panel.harness, "alpha")
        .await
        .beside(&agent.socket);
    assert_eq!(answers(&links, &disk.id, LOOK).await, refused(UNREACHABLE));
    assert_eq!(
        answers(&links, &Id::generate(), LOOK).await,
        refused(UNREACHABLE)
    );
    let (node, session) = panel.stands_still(&disk).await;
    let down = Beat {
        agent: AgentState::Down,
        ..beat()
    };
    let recorded = panel.keeper.beat(session.node(), &session, &down).await;
    assert_eq!(recorded, Beaten::Recorded);
    assert_eq!(answers(&links, &disk.id, LOOK).await, refused(UNREACHABLE));
    let disk = node.disk();
    drop(node);
    let node = panel.start(&disk, "run 1");
    node.hears("On").await;
    assert_eq!(answers(&links, &disk.id, LOOK).await, Ok(()));
    let error = asks(&links, &disk.id, LATER, NodeCall::Answer)
        .await
        .unwrap_err();
    assert_eq!(error.key(), OUTDATED);
    assert_eq!(
        (&error.params()["op"], &error.params()["version"]),
        (&json!(LATER), &json!(AGENT))
    );
    assert_eq!(agent.asked(), [LOOK]);
    let gone = format!(
        "UPDATE cluster_node SET state = 'revoked' WHERE id = '{}'",
        disk.id
    );
    execute(&panel.harness, &gone).await;
    assert_eq!(answers(&links, &disk.id, LOOK).await, refused(UNREACHABLE));
    panel.finish().await;
}

#[tokio::test]
async fn a_node_in_doubt_and_every_node_of_a_replaced_panel_answer_reads_alone() {
    let panel = Panel::open().await;
    let (links, agent) = (linked(&panel), Agent::start());
    let disk = Disk::new(&panel.harness, "alpha")
        .await
        .beside(&agent.socket);
    let node = panel.start(&disk, "run 1");
    node.hears("On").await;
    assert_eq!(answers(&links, &disk.id, PULL).await, Ok(()));
    for (doubted, settled) in [
        (
            "UPDATE cluster_node SET doubt = 'copied'",
            "UPDATE cluster_node SET doubt = NULL",
        ),
        (
            "UPDATE cluster_node SET doubt = 'restored'",
            "UPDATE cluster_node SET doubt = NULL",
        ),
        (
            "UPDATE cluster_state SET replaced_by = term + 1",
            "UPDATE cluster_state SET replaced_by = NULL",
        ),
    ] {
        execute(&panel.harness, doubted).await;
        assert_eq!(answers(&links, &disk.id, LOOK).await, Ok(()), "{doubted}");
        for (op, call) in [
            (PULL, NodeCall::Answer),
            (BUILT_IN, NodeCall::Answer),
            (TAIL, NodeCall::Answer),
            (TAIL, NodeCall::Stream),
            (LOOK, NodeCall::Stream),
        ] {
            let error = asks(&links, &disk.id, op, call).await.unwrap_err();
            assert_eq!(error.key(), FROZEN, "{doubted} {op}");
        }
        execute(&panel.harness, settled).await;
        assert_eq!(answers(&links, &disk.id, PULL).await, Ok(()), "{settled}");
    }
    assert_eq!(agent.asked(), [PULL, LOOK, PULL, LOOK, PULL, LOOK, PULL]);
    panel.finish().await;
}

#[tokio::test]
async fn while_the_database_fails_the_last_known_state_counts_until_somebody_decides() {
    let panel = Panel::open().await;
    let (links, agent) = (linked(&panel), Agent::start());
    let disk = Disk::new(&panel.harness, "alpha")
        .await
        .beside(&agent.socket);
    let node = panel.start(&disk, "run 1");
    node.hears("On").await;
    let fails = "ALTER TABLE cluster_node RENAME TO away";
    let works = "ALTER TABLE away RENAME TO cluster_node";
    execute(&panel.harness, fails).await;
    assert_eq!(answers(&links, &disk.id, PULL).await, Ok(()));
    panel.registry.changed();
    for op in [PULL, LOOK] {
        assert_eq!(answers(&links, &disk.id, op).await, refused(UNREACHABLE));
    }
    execute(&panel.harness, works).await;
    execute(&panel.harness, "UPDATE cluster_node SET doubt = 'restored'").await;
    assert_eq!(answers(&links, &disk.id, PULL).await, refused(FROZEN));
    execute(&panel.harness, fails).await;
    assert_eq!(answers(&links, &disk.id, PULL).await, refused(FROZEN));
    assert_eq!(answers(&links, &disk.id, LOOK).await, Ok(()));
    execute(&panel.harness, works).await;
    assert!(!node.heard("Off"));
    panel.finish().await;
}

#[tokio::test]
async fn a_node_the_database_closed_gets_nothing_after_the_database_fails_either() {
    let panel = Panel::open().await;
    let (links, agent) = (linked(&panel), Agent::start());
    let disk = Disk::new(&panel.harness, "alpha").await;
    let disk = disk.beside(&agent.socket).beating_once();
    let node = panel.start(&disk, "run 1");
    node.hears("On").await;
    assert_eq!(answers(&links, &disk.id, LOOK).await, Ok(()));
    for sql in [
        "UPDATE cluster_node SET state = 'revoked'",
        "ALTER TABLE cluster_node RENAME TO away",
    ] {
        execute(&panel.harness, sql).await;
        let answer = answers(&links, &disk.id, LOOK).await;
        assert_eq!(answer, refused(UNREACHABLE), "{sql}");
    }
    execute(&panel.harness, "ALTER TABLE away RENAME TO cluster_node").await;
    assert!(!node.heard("Off"));
    assert_eq!(agent.asked(), [LOOK]);
    panel.finish().await;
}

#[tokio::test]
async fn a_session_without_its_certificate_or_its_number_takes_nothing_before_its_next_beat() {
    let panel = Panel::open().await;
    let (links, agent) = (linked(&panel), Agent::start());
    for (name, reason) in [("alpha", "revoked"), ("beta", "replaced")] {
        let disk = Disk::new(&panel.harness, name).await;
        let disk = disk.beside(&agent.socket).beating_once();
        let node = panel.start(&disk, "run 1");
        node.hears("On").await;
        assert_eq!(answers(&links, &disk.id, LOOK).await, Ok(()), "{name}");
        if reason == "revoked" {
            let key = NodeKey::generate().unwrap();
            approved(&panel.harness, &disk.id, &key).await.unwrap();
        } else {
            let later = "UPDATE cluster_link SET session_issued = session_issued + 1";
            execute(&panel.harness, later).await;
        }
        let answer = answers(&links, &disk.id, LOOK).await;
        assert_eq!(answer, refused(UNREACHABLE), "{name}");
        node.hears(&format!("closed the session: {reason}")).await;
    }
    assert_eq!(agent.asked(), [LOOK, LOOK]);
    panel.finish().await;
}

#[tokio::test]
async fn a_tunnel_of_a_session_that_another_one_followed_meanwhile_is_given_to_nobody() {
    let panel = Panel::open().await;
    let (links, agent) = (linked(&panel), Agent::start());
    let disk = Disk::new(&panel.harness, "alpha").await;
    let disk = disk.beside(&agent.socket).beating_once();
    let (former, session) = panel.stands_still(&disk).await;
    let follows = async {
        let name = disk.id.to_string();
        panel.keeper.closed(&name, &session, "lost");
        let later = panel.start(&former.disk(), "run 2");
        later.hears("On").await;
        panel.registry.changed();
        panel.net.cables()[0].thaw();
        later
    };
    let (answer, _later) = tokio::join!(answers(&links, &disk.id, LOOK), follows);
    assert_eq!(answer, refused(UNREACHABLE));
    assert!(agent.asked().is_empty());
    assert_eq!(answers(&links, &disk.id, LOOK).await, Ok(()));
    panel.finish().await;
}

struct Site {
    harness: Harness,
    agent: Agent,
    node: Option<Machine>,
    id: Id,
}

impl Site {
    async fn open() -> Self {
        let address = free_port().await;
        let builder = Harness::new()
            .module(&keel_host::MODULE)
            .module(&LINKS)
            .module(&YARD);
        let harness = listening(address, builder).await;
        let agent = Agent::start();
        let disk = Disk::new(&harness, "alpha").await;
        let disk = disk.beside(&agent.socket).beating_once();
        answered(&harness, RENAME, json!({ "id": disk.id, "name": "beta" })).await;
        until(&harness, address, true).await;
        let address = Address::new(address.to_string());
        let node = Machine::start(&disk, "run 1", address, &Net::default(), Writes::Always);
        node.hears("On").await;
        Self {
            harness,
            agent,
            node: Some(node),
            id: disk.id,
        }
    }

    async fn link(&self) -> NodeLink {
        let known = nodes(&self.harness)
            .node(&pool(&self.harness), &self.id)
            .await;
        known.unwrap().expect("the node").link.expect("its link")
    }

    async fn raised(&self) -> Vec<String> {
        let raised = polled(&self.harness, PROBLEM_NODES).await.into_iter();
        let own = raised.filter(|raise| raise.subject == self.id.to_string());
        own.map(|raise| raise.key).collect()
    }

    async fn until_told(&self, events: &[&str]) {
        let told = "SELECT type FROM keel_outbox WHERE type IN \
            ('cluster.node.online', 'cluster.node.unreachable') ORDER BY seq";
        let deadline = Instant::now() + PATIENCE;
        while rows(&self.harness, told).await != events {
            assert!(Instant::now() < deadline, "not told: {events:?}");
            sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn a_password_among_the_arguments_is_seen_by_the_agent_of_the_node_and_nobody_else() {
    let journal = Journal::default();
    let subscriber = || {
        tracing_subscriber::fmt()
            .with_writer(journal.clone())
            .with_max_level(Loudness::TRACE)
            .finish()
    };
    let beside = Dispatch::new(subscriber());
    let watching = tracing::subscriber::set_default(subscriber());
    let Site {
        harness,
        agent,
        node,
        id,
    } = Site::open().await;
    let executor = service::<dyn HostExecutor>(&harness);
    let host = executor.node(id).on(Origin::installation("yard", "req-1"));
    let done: String = host.op(PULL, &pull("site")).await.unwrap();
    assert_eq!(done, "done");
    let doubted = "UPDATE cluster_node SET doubt = 'copied'";
    for (image, sql, key) in [
        ("refused", "SELECT 1", "yard.error.pull"),
        ("broken", "SELECT 1", UNREACHABLE),
        ("site", doubted, FROZEN),
    ] {
        execute(&harness, sql).await;
        let error = host.op::<_, String>(PULL, &pull(image)).await.unwrap_err();
        assert_eq!(error.key(), key, "{error}");
        let told = format!("{error} {error:?} {:?}", error.params());
        assert!(!told.contains(PASSWORD), "{told}");
    }
    let sent = locked(&agent.asked).clone();
    assert_eq!(sent.len(), 3);
    for request in sent {
        assert_eq!(request["args"]["credentials"]["password"], PASSWORD);
    }
    for table in ["cluster_link", "cluster_node", "keel_outbox"] {
        let stored = rows(&harness, &format!("SELECT kept::text FROM {table} kept")).await;
        assert!(!stored.is_empty(), "{table}");
        assert!(!stored.concat().contains(PASSWORD), "{table}");
    }
    drop((watching, beside));
    let logged = String::from_utf8(locked(&journal.0).clone()).unwrap();
    assert!(logged.contains("the panel listens for its nodes"));
    assert!(!logged.contains(PASSWORD));
    drop((executor, node));
    harness.finish().await;
}

#[tokio::test]
async fn a_node_that_comes_and_goes_is_told_once_each_time_and_its_silence_is_a_problem() {
    let mut site = Site::open().await;
    site.until_told(&["cluster.node.online"]).await;
    let link = site.link().await;
    assert!(link.connected && link.agent_up, "{link:?}");
    assert_eq!(
        (link.run.as_deref(), link.agent.as_deref(), link.lost_at),
        (Some("run 1"), Some(AGENT), None)
    );
    let tx = begin(&site.harness).await;
    let local = nodes(&site.harness).local(&tx, "panel").await.unwrap();
    commit(tx).await;
    let links = service::<dyn NodeLinks>(&site.harness);
    let here = asks(&*links, &local, PULL, NodeCall::Answer).await;
    assert_eq!(here.unwrap(), "local");
    execute(
        &site.harness,
        "UPDATE cluster_node SET doubt = 'copied' WHERE kind = 'remote'",
    )
    .await;
    let raised = site.raised().await;
    assert!(raised.contains(&PROBLEM_COPIED.to_owned()), "{raised:?}");
    assert!(
        !raised.contains(&PROBLEM_UNREACHABLE.to_owned()),
        "{raised:?}"
    );

    site.harness.clock().advance(TimeDelta::minutes(2));
    site.node.take().unwrap().stops().await;
    site.until_told(&["cluster.node.online", "cluster.node.unreachable"])
        .await;
    let link = site.link().await;
    assert!(!link.connected && !link.agent_up, "{link:?}");
    site.harness.clock().advance(TimeDelta::minutes(2));
    assert_eq!(site.raised().await, [PROBLEM_UNREACHABLE, PROBLEM_COPIED]);
    let Site { harness, .. } = site;
    harness.finish().await;
}

#[tokio::test]
async fn a_node_that_is_removed_is_cut_off_at_once_and_hears_that_it_is_revoked() {
    let site = Site::open().await;
    site.until_told(&["cluster.node.online"]).await;
    let named = json!({ "id": site.id, "name": "beta" });
    answered(&site.harness, REMOVE, named).await;
    let node = site.node.as_ref().unwrap();
    node.hears("closed the session: revoked").await;
    node.hears("refused Revoked").await;
    let links = service::<dyn NodeLinks>(&site.harness);
    assert!(answers(&*links, &site.id, LOOK).await.is_err());
    let Site { harness, .. } = site;
    harness.finish().await;
}

#[tokio::test]
async fn nodes_of_a_test_take_the_place_of_the_links_of_the_cluster() {
    let fakes = FakeNodes::new();
    let here = Id::generate();
    fakes.local(here);
    let harness = composed(Harness::new())
        .module(&LINKS)
        .nodes(&fakes)
        .boot()
        .await;
    let links = service::<dyn NodeLinks>(&harness);
    let answer = asks(&*links, &here, LOOK, NodeCall::Answer).await;
    assert_eq!(answer.unwrap(), "local");
    harness.finish().await;
}
