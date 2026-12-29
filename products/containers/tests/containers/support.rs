use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufRead, BufReader, IoSlice, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;
use std::{env, fs, process, thread};

use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::sdk::serde_json::{self, Value};
use keel_system::audit::api::Flush;
use keel_system::cron::ERROR_RUNNING;
use keel_system::cron::api::{Outcome, Scheduler};
use keel_testkit::{Builder, Harness, Key, TestDatabase, Who, tokio};
use nix::sys::socket::{ControlMessage, MsgFlags, sendmsg};

use crate::composed;

pub(crate) const POLL: &str = "containers.container.poll";
pub(crate) const PATIENCE: Duration = Duration::from_secs(20);
const UNKNOWN_OPERATION: &str = "host.error.args";

const ENDED_POLLS: &str = "SELECT count(*)::text FROM cron_run WHERE job = 'containers.container.poll' AND outcome IN ('ok', 'failed')";

static SOCKETS: AtomicU32 = AtomicU32::new(0);
static JOURNAL: LazyLock<Journal> = LazyLock::new(|| {
    let journal = Journal::default();
    let writer = journal.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("debug,keel=trace")
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("the only journal of the process");
    tracing::callsite::rebuild_interest_cache();
    journal
});

pub(crate) type Talk = Arc<dyn Fn(Caller) + Send + Sync>;

#[derive(Clone)]
pub(crate) enum Answer {
    Gives(Value),
    Talks(Talk),
    Refuses(&'static str, Value),
    Fails(&'static str),
    Silent,
}

pub(crate) struct Caller {
    socket: UnixStream,
    request: Value,
}

#[derive(Clone, Default)]
pub(crate) struct Journal(Arc<Mutex<Vec<u8>>>);

#[derive(Default)]
struct State {
    usual: Mutex<BTreeMap<String, Answer>>,
    next: Mutex<BTreeMap<String, VecDeque<Answer>>>,
    asked: Mutex<Vec<(String, Value)>>,
}

pub(crate) struct Agent {
    path: PathBuf,
    state: Arc<State>,
}

impl Journal {
    pub(crate) fn of_the_process() -> &'static Self {
        &JOURNAL
    }

    pub(crate) fn about(&self, mark: &str) -> String {
        let kept = String::from_utf8_lossy(&held(&self.0)).into_owned();
        let own = kept.lines().filter(|line| line.contains(mark));
        own.collect::<Vec<_>>().join("\n")
    }
}

impl Write for Journal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        held(&self.0).extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Agent {
    pub(crate) fn start() -> Self {
        let number = SOCKETS.fetch_add(1, Ordering::SeqCst);
        let path = env::temp_dir().join(format!("keel-ct-{}-{number}.sock", process::id()));
        let listener = UnixListener::bind(&path).expect("a socket");
        let state = Arc::new(State::default());
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let state = Arc::clone(&shared);
                thread::spawn(move || state.serve(socket));
            }
        });
        let agent = Self { path, state };
        for (op, answer) in world() {
            agent.answers(op, Answer::Gives(answer));
        }
        agent
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn answers(&self, op: &str, answer: Answer) {
        held(&self.state.usual).insert(op.to_owned(), answer);
    }

    pub(crate) fn answers_next(&self, op: &str, answer: Answer) {
        held(&self.state.next)
            .entry(op.to_owned())
            .or_default()
            .push_back(answer);
    }

    pub(crate) fn asked(&self, op: &str) -> Vec<Value> {
        held(&self.state.asked)
            .iter()
            .filter(|(asked, _)| asked == op)
            .map(|(_, args)| args.clone())
            .collect()
    }

    pub(crate) fn order(&self, ops: &[&str]) -> Vec<String> {
        held(&self.state.asked)
            .iter()
            .map(|(asked, _)| asked.clone())
            .filter(|asked| ops.contains(&asked.as_str()))
            .collect()
    }

    pub(crate) async fn boot_with(&self, module: &'static ModuleDef) -> Harness {
        self.boot_of(composed().module(module)).await
    }

    pub(crate) async fn boot_of(&self, builder: Builder) -> Harness {
        self.asked_by(builder).boot().await
    }

    pub(crate) async fn boot(&self) -> Harness {
        let harness = self.boot_of(composed()).await;
        first_polled(&harness, "0").await;
        harness
    }

    pub(crate) async fn boot_on(&self, database: TestDatabase) -> Harness {
        self.boot_on_of(database, composed()).await
    }

    pub(crate) async fn boot_on_of(&self, database: TestDatabase, builder: Builder) -> Harness {
        let before = database.rows(ENDED_POLLS).await.remove(0);
        let harness = self.boot_of(builder.database(database)).await;
        first_polled(&harness, &before).await;
        harness
    }

    fn asked_by(&self, builder: Builder) -> Builder {
        builder
            .clock("2026-01-02T03:04:10Z".parse().expect("a moment"))
            .key(Key::from_slice(&[7; 32]).expect("a key"))
            .section("host", json!({ "socket": self.path }))
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.path) {
            eprintln!("{}: {error}", self.path.display());
        }
    }
}

impl Caller {
    pub(crate) fn args(&self) -> &Value {
        &self.request["args"]
    }

    pub(crate) fn told(mut self, data: &Value) {
        let answer = json!({ "id": self.request["id"], "ok": true, "data": data });
        writeln!(self.socket, "{answer}").expect("the panel takes the answer");
    }

    pub(crate) fn opened(self) -> UnixStream {
        let (handed, kept) = UnixStream::pair().expect("a pair of sockets");
        let answer = json!({ "id": self.request["id"], "ok": true, "data": {} });
        sendmsg::<()>(
            self.socket.as_raw_fd(),
            &[IoSlice::new(format!("{answer}\n").as_bytes())],
            &[ControlMessage::ScmRights(&[handed.as_raw_fd()])],
            MsgFlags::empty(),
            None,
        )
        .expect("the panel takes the stream");
        kept
    }
}

impl State {
    fn serve(&self, socket: UnixStream) {
        let mut line = String::new();
        BufReader::new(&socket)
            .read_line(&mut line)
            .expect("a request");
        if line.is_empty() {
            return;
        }
        let request: Value = serde_json::from_str(&line).expect("a request in JSON");
        let op = request["op"].as_str().expect("an operation").to_owned();
        let next = held(&self.next).get_mut(&op).and_then(VecDeque::pop_front);
        let answer = next.or_else(|| held(&self.usual).get(&op).cloned());
        held(&self.asked).push((op, request["args"].clone()));
        let failed = |key: &str, detail: String| json!({ "id": request["id"], "ok": false, "error": { "key": key, "detail": detail } });
        let answer = match answer {
            Some(Answer::Gives(data)) => json!({ "id": request["id"], "ok": true, "data": data }),
            Some(Answer::Refuses(key, params)) => {
                failed(key, json!({ "params": params, "refusals": [] }).to_string())
            }
            Some(Answer::Fails(key)) => failed(key, "as the\n\u{202e}test asked".to_owned()),
            None => failed(UNKNOWN_OPERATION, "not in the world of the test".to_owned()),
            Some(Answer::Talks(talk)) => return talk(Caller { socket, request }),
            Some(Answer::Silent) => return,
        };
        let mut socket = &socket;
        if let Err(error) = writeln!(socket, "{answer}") {
            eprintln!("the panel did not wait for the answer: {error}");
        }
    }
}

fn held<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn hex(digit: char) -> String {
    digit.to_string().repeat(64)
}

pub(crate) fn container(name: &str, digit: char, kind: &str, running: bool) -> Value {
    json!({
        "id": hex(digit), "name": name, "kind": kind, "reasons": [], "shares_ids": false,
        "drifted": false, "is_previous": false, "running": running,
        "status": if running { "running" } else { "exited" }, "health": null, "exit_code": 0,
        "created": "2026-01-02T03:00:00Z", "started_at": "2026-01-02T03:01:00.123456789Z",
        "finished_at": "0001-01-01T00:00:00Z", "restarts": 0,
        "image": "docker.io/library/nginx:1.29", "labels": {}, "volumes": [], "networks": [],
        "ports": [], "record": null,
    })
}

pub(crate) fn record(number: u32, name: &str, want: &str) -> Value {
    json!({
        "number": number, "stack": null, "service": null, "name": name, "want": want,
        "reference": "docker.io/library/nginx:1.29",
        "image": format!("sha256:{}", hex('e')), "has_previous": false, "operation": null,
    })
}

pub(crate) fn own(name: &str, digit: char, running: bool, number: u32) -> Value {
    let mut one = container(name, digit, "own", running);
    one["record"] = record(number, name, "running");
    one
}

pub(crate) fn listing(containers: Vec<Value>, missing: Vec<Value>) -> Value {
    json!({ "containers": containers, "missing": missing, "broken": [] })
}

pub(crate) fn running() -> Answer {
    Answer::Gives(json!({ "state": "running" }))
}

pub(crate) fn done(answer: Value) -> Answer {
    Answer::Gives(json!({ "state": "done", "answer": answer }))
}

pub(crate) fn failed(key: &str, params: Value) -> Answer {
    let failure = json!({ "key": key, "params": params, "refusals": [] });
    Answer::Gives(json!({ "state": "refused", "failure": failure }))
}

fn world() -> [(&'static str, Value); 10] {
    let mut web = own("web", 'a', true, 1);
    web["ports"] = json!([{ "address": "", "server_port": 8080, "container_port": "80/tcp" }]);
    web["labels"] = json!({ "com.docker.compose.project": "site" });
    let mut proxy = container("proxy", 'd', "foreign", true);
    proxy["labels"] = web["labels"].clone();
    let mut failed = own("db", 'b', false, 2);
    failed["exit_code"] = json!(1);
    let mut previous = own("web-previous", 'c', false, 1);
    previous["is_previous"] = json!(true);
    [
        (
            "containers.engine.info",
            json!({
                "kind": "docker", "version": "29.1.3", "root_dir": "/var/lib/docker",
                "shares_ids": true, "accepts_shared_ids": true, "problems": [],
            }),
        ),
        (
            "containers.list",
            listing(
                vec![
                    web,
                    failed,
                    previous,
                    proxy,
                    container("root", 'e', "violator", true),
                ],
                vec![record(3, "gone", "running")],
            ),
        ),
        (
            "containers.samples",
            json!({ hex('a'): {
                "cpu_total": 1, "cpu_system": 10, "online_cpus": 2, "memory_usage": 3_145_728,
                "memory_inactive_file": 1_048_576, "memory_limit": 0,
            } }),
        ),
        (
            "containers.image.list",
            json!([
                { "id": "sha256:1", "tags": ["docker.io/library/nginx:1.29"], "digests": [], "size": 100, "used_by": ["web"] },
                { "id": "sha256:2", "tags": [], "digests": ["docker.io/library/nginx@sha256:0"], "size": 90, "used_by": ["web-previous"] },
                { "id": "sha256:3", "tags": ["registry.example.com:5000/shop:3"], "digests": [], "size": 80, "used_by": [] },
            ]),
        ),
        (
            "containers.volume.list",
            json!([
                { "name": "data", "driver": "local", "is_ours": true, "used_by": [] },
                { "name": "kept", "driver": "local", "is_ours": true, "used_by": ["web"] },
            ]),
        ),
        (
            "containers.network.list",
            json!([{ "id": hex('f'), "name": "site", "driver": "bridge", "is_ours": true, "used_by": [] }]),
        ),
        (
            "containers.usage",
            json!({ "layers": 5000, "volumes": { "data": 2048 } }),
        ),
        ("containers.problems", json!([])),
        (
            "containers.op.wait",
            json!({ "state": "done", "answer": { "container": 1 } }),
        ),
        (
            "host.system.info",
            json!({
                "cpu": { "cores": 4 }, "memory": { "total": 8_000_000_000_u64, "used": 2_000_000_000_u64 },
                "disks": [{ "mount": "/", "total": 1000, "used": 400 }], "ticks": { "busy": 1, "total": 10 },
            }),
        ),
    ]
}

pub(crate) async fn first_polled(harness: &Harness, before: &str) {
    eventually("the first poll ends", async || {
        rows(harness, ENDED_POLLS).await != [before]
    })
    .await;
}

pub(crate) async fn polled(harness: &Harness) {
    ran(harness, POLL).await;
}

pub(crate) async fn ran(harness: &Harness, job: &str) -> Outcome {
    let scheduler = harness
        .registry()
        .services()
        .get::<Scheduler>()
        .expect("the cron module provides the scheduler");
    eventually("the leader takes the lock", async || scheduler.is_leader()).await;
    harness.clock().advance(TimeDelta::seconds(1));
    let started = loop {
        match scheduler.run_now(job).await {
            Ok(started) => break started,
            Err(error) if error.key() == ERROR_RUNNING => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("{job} did not start: {error:?}"),
        }
    };
    tokio::time::timeout(PATIENCE, scheduler.wait(started.run))
        .await
        .expect("the job ends in time")
        .expect("the outcome is read")
}

pub(crate) async fn eventually<F>(what: &str, mut done: F)
where
    F: AsyncFnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while !done().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{what} did not happen within {PATIENCE:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub(crate) async fn nodes_audited(harness: &Harness, function: &str) -> Vec<String> {
    harness
        .registry()
        .services()
        .get::<Flush>()
        .expect("the audit module provides the flush")
        .flush()
        .await
        .expect("the audit is written");
    let sql = format!(
        "SELECT DISTINCT array_to_string(nodes, ',') FROM audit_call WHERE function = '{function}'"
    );
    rows(harness, &sql).await
}

pub(crate) async fn rows(harness: &Harness, sql: &str) -> Vec<String> {
    harness.database().rows(sql).await
}

pub(crate) async fn id_of(harness: &Harness, table: &str, name: &str) -> String {
    let found = rows(
        harness,
        &format!("SELECT id FROM containers_{table} WHERE name = '{name}'"),
    )
    .await;
    found.into_iter().next().expect("the row")
}

pub(crate) async fn listed(harness: &Harness, function: &str) -> Value {
    crate::data(harness, function, json!({})).await
}

pub(crate) async fn refused(harness: &Harness, function: &str, params: Value) -> String {
    let reply = harness.call(Who::Admin, function, params).await;
    let error = reply.error().unwrap_or_else(|| panic!("{function} passed"));
    error.key.clone()
}
