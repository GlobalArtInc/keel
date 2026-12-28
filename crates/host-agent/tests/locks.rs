use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Once, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use keel_host_agent::{Access, Agent, Failure, Operation, Policy};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tracing_subscriber::fmt::MakeWriter;

const PATIENCE: Duration = Duration::from_secs(60);
const LONG: Duration = Duration::from_secs(600);
const BRIEF: Duration = Duration::from_secs(1);
const READS: usize = 8;
const CHANGES: usize = 64;
const LINE_LIMIT: usize = 1024 * 1024;

static JOURNAL: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static INIT: Once = Once::new();

struct Capture;

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        locked(&JOURNAL).extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Capture {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        Self
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Stage {
    scene: Mutex<Scene>,
    changed: Condvar,
}

#[derive(Default)]
struct Scene {
    entered: BTreeSet<String>,
    inside: BTreeSet<String>,
    released: BTreeSet<String>,
    over: bool,
}

impl Stage {
    fn play(&self, call: &str) {
        let mut scene = locked(&self.scene);
        scene.entered.insert(call.to_owned());
        scene.inside.insert(call.to_owned());
        self.changed.notify_all();
        let mut scene = self
            .changed
            .wait_while(scene, |scene| !scene.over && !scene.released.contains(call))
            .unwrap_or_else(PoisonError::into_inner);
        scene.inside.remove(call);
    }

    fn release(&self, call: &str) {
        locked(&self.scene).released.insert(call.to_owned());
        self.changed.notify_all();
    }

    fn end(&self) {
        locked(&self.scene).over = true;
        self.changed.notify_all();
    }

    fn await_inside(&self, calls: &[&str]) {
        let (scene, waited) = self
            .changed
            .wait_timeout_while(locked(&self.scene), PATIENCE, |scene| {
                !calls.iter().all(|call| scene.inside.contains(*call))
            })
            .unwrap_or_else(PoisonError::into_inner);
        assert!(
            !waited.timed_out(),
            "{calls:?} are not inside together: {:?}",
            scene.inside
        );
    }

    fn entered(&self, call: &str) -> bool {
        locked(&self.scene).entered.contains(call)
    }
}

struct Site {
    dir: tempfile::TempDir,
    stage: Arc<Stage>,
    prefix: &'static str,
    next_id: AtomicU64,
    stop: Option<oneshot::Sender<()>>,
    runtime: Option<tokio::runtime::Runtime>,
}

fn operations(stage: &Arc<Stage>) -> Vec<Operation> {
    let operation = |name: &str, class: &str| {
        let stage = Arc::clone(stage);
        Operation::new(name, class, move |_, args| {
            stage.play(args["call"].as_str().unwrap_or_default());
            if args["fails"] == true {
                return Err(Failure::new("probe.error.broken", "the disk is gone"));
            }
            Ok(json!({}))
        })
    };
    let object = |args: &Value| match args["object"].as_str() {
        Some(object) => Ok(Access::Object(object.to_owned())),
        None => Err(Failure::new("host.error.args", "no object")),
    };
    let read = |_: &Value| Ok(Access::Read);
    let looks = Arc::clone(stage);
    vec![
        operation("probe.object.looked", "probe")
            .access(move |args| {
                looks.play(&format!(
                    "look {}",
                    args["call"].as_str().unwrap_or_default()
                ));
                object(args)
            })
            .answers_within(LONG),
        operation("probe.host", "probe").answers_within(LONG),
        operation("probe.host.brief", "probe"),
        operation("probe.host.denied", "denied").answers_within(LONG),
        operation("probe.object", "probe")
            .access(object)
            .answers_within(LONG),
        operation("probe.object.brief", "probe")
            .access(object)
            .answers_within(BRIEF),
        operation("probe.read", "probe")
            .access(read)
            .answers_within(BRIEF),
        operation("probe.read.other", "probe")
            .access(read)
            .answers_within(LONG),
        Operation::new("probe.panic", "probe", |_, _| panic!("the handler broke"))
            .access(|args| match args["object"].as_str() {
                Some(object) => Ok(Access::Object(object.to_owned())),
                None => panic!("the key broke"),
            })
            .answers_within(LONG),
    ]
}

impl Site {
    fn start(prefix: &'static str, answer_seconds: u64) -> Self {
        INIT.call_once(|| {
            tracing_subscriber::fmt()
                .with_writer(Capture)
                .with_ansi(false)
                .without_time()
                .init();
        });
        let dir = tempfile::tempdir().expect("a temporary directory");
        fs::create_dir(dir.path().join("files")).expect("the root");
        let policy = format!(
            "policy:\n  file_roots: {{ files: {}/files }}\n  timeouts: {{ answer_seconds: {answer_seconds} }}\n  products:\n    demo: {{ drop_in_prefix: keel-demo-, classes: {{ probe: {{}} }} }}\n",
            dir.path().display()
        );
        fs::write(dir.path().join("agent.yaml"), policy).expect("the policy");
        let policy = Policy::load(&dir.path().join("agent.yaml")).expect("the policy parses");
        let uid = fs::metadata(dir.path()).expect("metadata").uid();
        let stage = Arc::new(Stage::default());
        let agent = Agent::new(policy, uid, dir.path().join("templates"))
            .extend(operations(&stage), Vec::new())
            .expect("the operations extend the agent");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime");
        let bound = runtime
            .block_on(agent.bind(&dir.path().join("agent.sock")))
            .expect("the agent binds");
        let (stop, stopped) = oneshot::channel();
        runtime.spawn(bound.serve(async {
            let _ = stopped.await;
        }));
        Self {
            dir,
            stage,
            prefix,
            next_id: AtomicU64::new(1),
            stop: Some(stop),
            runtime: Some(runtime),
        }
    }

    fn request(&self, op: &str, product: &str, args: Value) -> (String, Value) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request_id = format!("{}-{id}", self.prefix);
        let request = json!({
            "id": id,
            "op": op,
            "actor": { "login": "alice", "level": "user" },
            "request_id": request_id,
            "product": product,
            "args": args,
        });
        (request_id, request)
    }

    fn connect(&self) -> UnixStream {
        let stream = UnixStream::connect(self.dir.path().join("agent.sock")).expect("a connection");
        stream
            .set_read_timeout(Some(PATIENCE))
            .expect("a read timeout");
        stream
    }

    fn write(&self, mut stream: &UnixStream, op: &str, call: &str, object: &str) -> String {
        let (request_id, request) =
            self.request(op, "demo", json!({ "call": call, "object": object }));
        writeln!(stream, "{request}").expect("the request is sent");
        request_id
    }

    fn send(&self, op: &str, product: &str, args: Value) -> (String, JoinHandle<Value>) {
        let (request_id, request) = self.request(op, product, args);
        let socket: PathBuf = self.dir.path().join("agent.sock");
        let answer = std::thread::spawn(move || {
            let mut stream = UnixStream::connect(socket).expect("a connection");
            stream
                .set_read_timeout(Some(PATIENCE))
                .expect("a read timeout");
            writeln!(stream, "{request}").expect("the request is sent");
            let mut answer = String::new();
            BufReader::new(stream)
                .read_line(&mut answer)
                .expect("the answer is read");
            serde_json::from_str(&answer).expect("the answer is JSON")
        });
        (request_id, answer)
    }

    fn begin(&self, op: &str, call: &str, object: &str) -> (String, JoinHandle<Value>) {
        self.send(op, "demo", json!({ "call": call, "object": object }))
    }

    fn call(&self, op: &str, call: &str, object: &str) -> Value {
        joined(self.begin(op, call, object).1)
    }

    fn done(&self, op: &str, call: &str, object: &str) {
        self.stage.release(call);
        let answer = self.call(op, call, object);
        assert_eq!(answer["ok"], true, "{op}: {answer}");
    }

    fn journal(&self, request_id: &str, outcome: &str) -> String {
        let wanted = [
            format!("request_id={request_id} "),
            format!("outcome={outcome} "),
        ];
        let started = Instant::now();
        loop {
            let text = String::from_utf8_lossy(&locked(&JOURNAL)).into_owned();
            if let Some(line) = text
                .lines()
                .find(|line| wanted.iter().all(|field| line.contains(field)))
            {
                return line.to_owned();
            }
            assert!(started.elapsed() < PATIENCE, "no line with {wanted:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.stage.end();
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

fn joined(answer: JoinHandle<Value>) -> Value {
    answer.join().expect("the call is answered")
}

fn refused(answer: &Value, key: &str) -> String {
    assert_eq!(answer["error"]["key"], key, "{answer}");
    answer["error"]["detail"]
        .as_str()
        .expect("a detail")
        .to_owned()
}

#[test]
fn a_read_answers_while_a_change_holds_the_lock_of_the_host() {
    let site = Site::start("reads", 600);
    let (_, change) = site.begin("probe.host", "change", "");
    site.stage.await_inside(&["change"]);
    site.done("probe.read.other", "read", "");
    let (_, listed) = site.send("host.fs.list", "demo", json!({ "root": "files" }));
    assert_eq!(joined(listed)["data"], json!({ "entries": [] }));
    site.stage.await_inside(&["change"]);
    site.stage.release("change");
    assert_eq!(joined(change)["ok"], true);
}

#[test]
fn two_changes_of_the_host_never_overlap_whoever_declares_them() {
    let site = Site::start("host", 1);
    let (_, change) = site.begin("probe.host", "first", "");
    site.stage.await_inside(&["first"]);
    let detail = refused(
        &site.call("probe.host.brief", "second", ""),
        "host.error.busy",
    );
    assert_eq!(
        detail,
        "the operation did not start within 1s: it was waiting for the lock of the host"
    );
    let write =
        json!({ "dest": { "root": "files", "name": "keel-demo-a" }, "content": "written\n" });
    let (_, written) = site.send("host.fs.write", "demo", write);
    refused(&joined(written), "host.error.busy");
    site.stage.release("first");
    assert_eq!(joined(change)["ok"], true);
    site.done("probe.host", "third", "");
    assert!(!site.stage.entered("second"));
    assert!(!site.dir.path().join("files/keel-demo-a").exists());
}

#[test]
fn changes_of_two_objects_overlap_beside_a_change_of_the_host_and_two_of_one_object_do_not() {
    let site = Site::start("objects", 600);
    let calls = [
        site.begin("probe.host", "host", ""),
        site.begin("probe.object", "one", "a"),
        site.begin("probe.object", "two", "b"),
    ];
    site.stage.await_inside(&["host", "one", "two"]);
    let detail = refused(
        &site.call("probe.object.brief", "again", "a"),
        "host.error.busy",
    );
    assert!(
        detail.ends_with("it was waiting for the lock of probe a"),
        "{detail}"
    );
    assert!(!site.stage.entered("again"));
    for call in ["host", "one", "two"] {
        site.stage.release(call);
    }
    for (_, answer) in calls {
        assert_eq!(joined(answer)["ok"], true);
    }
}

#[test]
fn a_change_past_its_limit_answers_and_keeps_its_object_until_it_returns() {
    let site = Site::start("late", 600);
    let (request_id, hung) = site.send(
        "probe.object.brief",
        "demo",
        json!({ "call": "hung", "object": "a", "fails": true }),
    );
    let detail = refused(&joined(hung), "host.error.timeout");
    assert_eq!(
        detail,
        "the operation did not return within 1s; it goes on and keeps the lock of probe a and one of the 64 places of the changes of objects until it returns"
    );
    site.stage.await_inside(&["hung"]);
    let next = site.call("probe.object.brief", "next", "a");
    refused(&next, "host.error.busy");
    site.journal(&request_id, "host.error.timeout");
    site.stage.release("hung");
    let line = site.journal(&request_id, "returned_late");
    for field in [
        "op=probe.object.brief ",
        "actor=alice level=user ",
        "product=demo class=probe ",
        "result=probe.error.broken detail=\"the disk is gone\" elapsed_ms=",
    ] {
        assert!(line.contains(field), "{field}: {line}");
    }
    site.done("probe.object", "after", "a");
    assert!(!site.stage.entered("next"));
}

#[test]
fn an_operation_that_returns_while_the_agent_stops_leaves_its_record() {
    let mut site = Site::start("stopping", 600);
    let (request_id, hung) = site.begin("probe.object.brief", "hung", "a");
    refused(&joined(hung), "host.error.timeout");
    site.stage.await_inside(&["hung"]);
    let runtime = site.runtime.take().expect("a runtime");
    let (alive, ended) = std::sync::mpsc::channel::<()>();
    runtime.spawn(async move {
        let _alive = alive;
        std::future::pending::<()>().await;
    });
    let stop = site.stop.take().expect("the agent runs");
    stop.send(()).expect("the agent is told to stop");
    let stopping = std::thread::spawn(move || drop(runtime));
    assert!(ended.recv().is_err());
    site.stage.release("hung");
    stopping.join().expect("the runtime ends");
    let line = site.journal(&request_id, "returned_late");
    assert!(line.contains(" result=ok elapsed_ms="), "{line}");
}

#[test]
fn a_change_of_a_sixty_fifth_object_waits_until_one_returns_and_nothing_else_does() {
    let site = Site::start("places", 600);
    let names: Vec<String> = (0..CHANGES)
        .map(|number| format!("object-{number}"))
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let calls: Vec<_> = names
        .iter()
        .map(|name| site.begin("probe.object", name, name).1)
        .collect();
    site.stage.await_inside(&names);
    let detail = refused(
        &site.call("probe.object.brief", "refused", "extra"),
        "host.error.busy",
    );
    assert!(
        detail.ends_with("it was waiting for one of the 64 places of the changes of objects"),
        "{detail}"
    );
    assert!(!site.stage.entered("refused"));
    site.done("probe.read.other", "read", "");
    site.done("probe.host", "host", "");
    site.stage.await_inside(&names);
    let (_, next) = site.begin("probe.object", "next", "extra");
    site.stage.release(names[0]);
    site.stage.await_inside(&["next"]);
    site.stage.end();
    for answer in calls.into_iter().chain([next]) {
        assert_eq!(joined(answer)["ok"], true);
    }
}

#[test]
fn a_ninth_call_of_one_read_waits_until_one_returns_and_another_read_does_not() {
    let site = Site::start("ninth", 600);
    let names: Vec<String> = (0..READS).map(|number| format!("read-{number}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let calls: Vec<_> = names
        .iter()
        .map(|name| site.begin("probe.read", name, ""))
        .collect();
    site.stage.await_inside(&names);
    let detail = refused(&site.call("probe.read", "ninth", ""), "host.error.busy");
    assert!(
        detail.ends_with("it was waiting for one of the 8 places of probe.read"),
        "{detail}"
    );
    site.done("probe.read.other", "other", "");
    let mut request_ids = Vec::new();
    for (request_id, answer) in calls {
        refused(&joined(answer), "host.error.timeout");
        request_ids.push(request_id);
    }
    site.stage.await_inside(&names);
    assert!(!site.stage.entered("ninth"));
    site.stage.release(names[0]);
    let line = site.journal(&request_ids[0], "returned_late");
    assert!(line.contains(" result=ok elapsed_ms="), "{line}");
    let (_, tenth) = site.begin("probe.read", "tenth", "");
    site.stage.await_inside(&["tenth"]);
    site.stage.release("tenth");
    joined(tenth);
}

#[test]
fn a_call_the_policy_or_the_catalogue_refuses_is_refused_while_the_lock_is_held() {
    let site = Site::start("refused", 600);
    let (_, change) = site.begin("probe.host", "change", "");
    site.stage.await_inside(&["change"]);
    for (op, product, key) in [
        ("probe.host.denied", "demo", "host.error.policy"),
        ("probe.host", "absent", "host.error.policy"),
        ("probe.invented", "demo", "host.error.unknown_op"),
        ("probe.object", "demo", "host.error.args"),
    ] {
        let (_, answer) = site.send(op, product, json!({ "call": op }));
        refused(&joined(answer), key);
        assert!(!site.stage.entered(op), "{op}");
    }
    site.stage.await_inside(&["change"]);
    site.stage.release("change");
    assert_eq!(joined(change)["ok"], true);
}

#[test]
fn an_operation_that_panics_answers_and_frees_its_object() {
    let site = Site::start("panic", 600);
    let detail = refused(&site.call("probe.panic", "", "a"), "host.error.io");
    assert!(
        detail.starts_with("the operation did not finish: task ")
            && detail.ends_with(" panicked with message \"the handler broke\""),
        "{detail}"
    );
    site.done("probe.object", "after", "a");
    let (_, unnamed) = site.send("probe.panic", "demo", json!({}));
    refused(&joined(unnamed), "host.error.io");
}

type Leave = fn(&Site, UnixStream);

#[test]
fn a_call_whose_caller_leaves_while_it_waits_is_never_started() {
    let site = Site::start("left", 600);
    let (_, change) = site.begin("probe.object", "first", "a");
    site.stage.await_inside(&["first"]);
    let leave: [(&str, Leave); 3] = [
        ("closed", |_, stream| drop(stream)),
        ("closed after another request", |site, stream| {
            site.write(&stream, "probe.read.other", "behind", "");
        }),
        ("done sending", |_, stream| {
            stream
                .shutdown(Shutdown::Write)
                .expect("the half is closed");
            let mut answer = String::new();
            let read = BufReader::new(stream).read_line(&mut answer);
            assert_eq!(read.expect("the end is read"), 0, "{answer}");
        }),
    ];
    for (call, leave) in leave {
        let stream = site.connect();
        let request_id = site.write(&stream, "probe.object", call, "a");
        leave(&site, stream);
        let line = site.journal(&request_id, "abandoned");
        for field in [
            "op=probe.object actor=alice level=user ",
            "product=demo class=probe ",
            "awaited=\"the lock of probe a and one of the 64 places of the changes of objects\" elapsed_ms=",
        ] {
            assert!(line.contains(field), "{field}: {line}");
        }
    }
    site.stage.release("first");
    assert_eq!(joined(change)["ok"], true);
    site.done("probe.object", "after", "a");
    for (call, _) in leave {
        assert!(!site.stage.entered(call), "{call}");
    }
    assert!(!site.stage.entered("behind"));
}

#[test]
fn a_call_whose_caller_leaves_while_the_agent_looks_up_what_it_works_on_is_never_started() {
    let site = Site::start("looked", 600);
    let (_, change) = site.begin("probe.object", "first", "a");
    site.stage.await_inside(&["first"]);
    let stream = site.connect();
    let request_id = site.write(&stream, "probe.object.looked", "gone", "a");
    site.stage.await_inside(&["look gone"]);
    drop(stream);
    site.stage.release("look gone");
    let line = site.journal(&request_id, "abandoned");
    assert!(
        line.contains("awaited=\"the lock of probe a and "),
        "{line}"
    );
    site.stage.release("first");
    assert_eq!(joined(change)["ok"], true);
    site.done("probe.object", "after", "a");
    assert!(!site.stage.entered("gone"));
}

#[test]
fn a_call_that_waits_for_nothing_is_done_whatever_its_caller_has_closed() {
    let site = Site::start("free", 600);
    let [(ended, _), (left, gone)] = ["ended", "left"].map(|call| {
        let stream = site.connect();
        let request_id = site.write(&stream, "probe.object.looked", call, call);
        site.stage.await_inside(&[&format!("look {call}")]);
        (stream, request_id)
    });
    ended.shutdown(Shutdown::Write).expect("the half is closed");
    drop(left);
    for call in ["ended", "look ended", "left", "look left"] {
        site.stage.release(call);
    }
    let mut ended = BufReader::new(ended);
    let mut answer = String::new();
    ended.read_line(&mut answer).expect("the answer is read");
    let answer: Value = serde_json::from_str(&answer).expect("the answer is JSON");
    assert_eq!(answer["ok"], true, "{answer}");
    let rest = ended.read_line(&mut String::new());
    assert_eq!(rest.expect("the connection is closed"), 0);
    site.journal(&gone, "ok");
    assert!(site.stage.entered("left"));
}

#[test]
fn a_waiting_call_is_refused_when_more_than_a_line_of_the_largest_size_is_sent_behind_it() {
    let site = Site::start("flood", 600);
    let (_, change) = site.begin("probe.object", "first", "a");
    site.stage.await_inside(&["first"]);
    let [mut kept, mut flooded] = [("kept", 1), ("flooded", 2)].map(|(call, over)| {
        let mut stream = site.connect();
        site.write(&stream, "probe.object", call, "a");
        stream
            .write_all(&vec![b'\n'; LINE_LIMIT + over])
            .expect("the agent reads on while the call waits");
        BufReader::new(stream)
    });
    let answer = |stream: &mut BufReader<UnixStream>| -> Value {
        let mut answer = String::new();
        stream.read_line(&mut answer).expect("an answer");
        serde_json::from_str(&answer).expect("JSON")
    };
    let detail = refused(&answer(&mut flooded), "host.error.frame");
    assert!(detail.contains("behind a call that waits"), "{detail}");
    let rest = flooded.read_line(&mut String::new());
    assert_eq!(rest.expect("the connection is closed"), 0);
    site.stage.release("first");
    assert_eq!(joined(change)["ok"], true);
    site.stage.release("kept");
    assert_eq!(answer(&mut kept)["ok"], true);
    site.done("probe.object", "after", "a");
    assert!(!site.stage.entered("flooded"));
}

#[test]
fn requests_sent_behind_a_waiting_one_are_answered_in_their_order() {
    let site = Site::start("behind", 600);
    let (_, change) = site.begin("probe.object", "first", "a");
    site.stage.await_inside(&["first"]);
    let stream = site.connect();
    site.write(&stream, "probe.object", "second", "a");
    site.write(&stream, "probe.read.other", "third", "");
    let long = "x".repeat(100_000);
    site.write(&stream, "probe.read.other", &long, "");
    for call in ["first", "second", "third", &long] {
        site.stage.release(call);
    }
    assert_eq!(joined(change)["ok"], true);
    let answers: Vec<Value> = BufReader::new(stream)
        .lines()
        .take(3)
        .map(|line| serde_json::from_str(&line.expect("an answer")).expect("JSON"))
        .collect();
    let ids: Vec<u64> = answers
        .iter()
        .map(|answer| {
            assert_eq!(answer["ok"], true, "{answer}");
            answer["id"].as_u64().expect("an id")
        })
        .collect();
    assert_eq!(ids, [2, 3, 4]);
}

#[test]
fn an_operation_that_has_begun_goes_on_when_its_caller_leaves() {
    let site = Site::start("begun", 600);
    let begun = [("probe.object", "long"), ("probe.object.brief", "late")].map(|(op, call)| {
        let stream = site.connect();
        let request_id = site.write(&stream, op, call, call);
        site.stage.await_inside(&[call]);
        request_id
    });
    site.journal(&begun[1], "host.error.timeout");
    site.stage.release("long");
    site.stage.release("late");
    site.journal(&begun[0], "ok");
    let line = site.journal(&begun[1], "returned_late");
    assert!(line.contains(" result=ok "), "{line}");
}
