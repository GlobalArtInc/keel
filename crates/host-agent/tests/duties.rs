use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use keel_host_agent::{Access, Agent, Duty, DutyCall, Failure, Operation, Policy};
use serde_json::{Value, json};
use tokio::runtime::Runtime;
use tokio::sync::oneshot;
use tracing_subscriber::fmt::MakeWriter;

const PATIENCE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);
const OFTEN: Duration = Duration::from_millis(10);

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

fn next<T>(events: &Receiver<T>) -> T {
    events.recv_timeout(PATIENCE).expect("an event")
}

fn journal(parts: &[&str]) -> Vec<String> {
    let started = Instant::now();
    loop {
        let text = String::from_utf8_lossy(&locked(&JOURNAL)).into_owned();
        let lines: Vec<String> = text
            .lines()
            .filter(|line| parts.iter().all(|part| line.contains(part)))
            .map(str::to_owned)
            .collect();
        if !lines.is_empty() {
            return lines;
        }
        assert!(started.elapsed() < PATIENCE, "no line with {parts:?}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn duty(name: &str, period: Duration, run: impl Fn(&DutyCall<'_>) + Send + Sync + 'static) -> Duty {
    Duty::new("demo", "probe", name, period, run)
}

fn machine(args: &Value) -> Result<Access, Failure> {
    match args["machine"].as_str() {
        Some(machine) => Ok(Access::Object(machine.to_owned())),
        None => Err(Failure::new("host.error.args", "no machine")),
    }
}

fn on_a_machine(
    name: &str,
    run: impl Fn(&Value) -> Result<Value, Failure> + Send + Sync + 'static,
) -> Operation {
    Operation::new(name, "probe", move |_, args| run(&args)).access(machine)
}

struct Site {
    dir: tempfile::TempDir,
    uid: u32,
    runtime: Runtime,
    stop: Option<oneshot::Sender<()>>,
    served: Option<tokio::task::JoinHandle<()>>,
}

impl Site {
    fn serve(operations: Vec<Operation>, duties: Vec<Duty>) -> Self {
        INIT.call_once(|| {
            tracing_subscriber::fmt()
                .with_writer(Capture)
                .with_ansi(false)
                .without_time()
                .init();
        });
        let dir = tempfile::tempdir().expect("a temporary directory");
        let policy = dir.path().join("agent.yaml");
        fs::write(
            &policy,
            "policy:\n  products:\n    demo: { drop_in_prefix: keel-demo-, classes: { probe: { greeting: hello } } }\n",
        )
        .expect("the policy is written");
        let policy = Policy::load(&policy).expect("the policy parses");
        let uid = fs::metadata(dir.path()).expect("metadata").uid();
        let agent = Agent::new(policy, uid, dir.path().join("templates"))
            .extend(operations, Vec::new())
            .expect("the operations extend the agent")
            .duties(duties)
            .expect("the duties are the agent's");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime");
        let bound = runtime
            .block_on(agent.bind(&dir.path().join("agent.sock")))
            .expect("the agent binds");
        let (stop, stopped) = oneshot::channel();
        let served = runtime.spawn(bound.serve(async {
            let _ = stopped.await;
        }));
        Self {
            dir,
            uid,
            runtime,
            stop: Some(stop),
            served: Some(served),
        }
    }

    fn connection(&self) -> UnixStream {
        let stream = UnixStream::connect(self.dir.path().join("agent.sock")).expect("a connection");
        stream
            .set_read_timeout(Some(PATIENCE))
            .expect("the patience of a reader");
        stream
    }

    fn ask(&self, op: &str, args: Value) -> JoinHandle<Value> {
        let mut stream = self.connection();
        let request = json!({
            "id": 1,
            "op": op,
            "actor": { "login": "alice", "level": "user" },
            "request_id": "r",
            "product": "demo",
            "args": args,
        });
        thread::spawn(move || {
            writeln!(stream, "{request}").expect("the request is sent");
            let mut answer = String::new();
            BufReader::new(stream)
                .read_line(&mut answer)
                .expect("the answer is read");
            serde_json::from_str(&answer).unwrap_or_default()
        })
    }

    fn begin_to_stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }

    fn stop(&mut self) {
        self.begin_to_stop();
        if let Some(served) = self.served.take() {
            self.runtime.block_on(served).expect("the agent stops");
        }
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.stop();
    }
}

#[test]
fn a_duty_waits_for_the_object_an_operation_holds_and_its_call_is_recorded_as_the_agents_own() {
    let (told, events) = mpsc::channel::<&str>();
    let (release, released) = mpsc::channel::<()>();
    let (go, gone) = mpsc::channel::<()>();
    let [released, gone] = [released, gone].map(Mutex::new);
    let [slow, quick, duties] = [(); 3].map(|()| told.clone());
    let mut site = Site::serve(
        vec![
            on_a_machine("probe.slow", move |_| {
                slow.send("slow begins").expect("told");
                let _ = locked(&released).recv_timeout(PATIENCE);
                slow.send("slow ends").expect("told");
                Ok(json!({}))
            }),
            on_a_machine("probe.quick", move |_| {
                quick.send("quick").expect("told");
                Ok(json!({}))
            }),
        ],
        vec![duty("wait.raise", HOUR, move |agent| {
            let _ = locked(&gone).recv_timeout(PATIENCE);
            let answer = agent.call("probe.quick", json!({ "machine": "a" }));
            assert_eq!(answer, Ok(json!({})));
            duties.send("the duty").expect("told");
        })],
    );
    let answer = site.ask("probe.slow", json!({ "machine": "a" }));
    assert_eq!(next(&events), "slow begins");
    go.send(()).expect("the duty goes on");
    thread::sleep(Duration::from_millis(100));
    assert_eq!(events.try_recv(), Err(TryRecvError::Empty));
    release.send(()).expect("the operation is let go");
    for expected in ["slow ends", "quick", "the duty"] {
        assert_eq!(next(&events), expected);
    }
    assert_eq!(answer.join().expect("an answer")["ok"], true);
    let line = &journal(&["op=probe.quick ", "actor=wait.raise "])[0];
    let caller = format!("peer_uid={} caller=agent outcome=ok", site.uid);
    assert!(
        line.contains("level=service") && line.contains(&caller),
        "{line}"
    );
    site.stop();
}

#[test]
fn a_duty_slower_than_its_period_never_overlaps_and_one_that_panics_is_called_again() {
    let (told, events) = mpsc::channel::<(&str, Instant, bool)>();
    let inside: &'static AtomicBool = Box::leak(Box::default());
    let slow = Duration::from_millis(30);
    let work = |name: &'static str, breaks: bool| {
        let told = told.clone();
        duty(name, OFTEN, move |_| {
            let began = Instant::now();
            let alone = !inside.swap(true, Ordering::SeqCst);
            thread::sleep(slow);
            inside.store(false, Ordering::SeqCst);
            let _ = told.send((name, began, alone));
            assert!(!breaks, "the duty broke\nop=x");
        })
    };
    let mut site = Site::serve(
        Vec::new(),
        vec![work("tend.a", true), work("tend.b", false)],
    );
    let mut last = None;
    for expected in ["tend.a", "tend.b", "tend.a", "tend.b"] {
        let (name, began, alone) = next(&events);
        assert!(alone, "{name}");
        assert_eq!(name, expected);
        assert!(last.is_none_or(|last| began >= last + slow), "{name}");
        last = Some(began);
    }
    site.stop();
    let lines = journal(&["duty=tend.a ", "outcome=panicked"]);
    assert!(lines.len() >= 2, "{lines:?}");
    for part in ["product=demo", "caller=agent", r"the duty broke\nop=x"] {
        assert!(lines[0].contains(part), "{part} in {}", lines[0]);
    }
}

#[test]
fn a_duty_calls_its_product_and_reads_and_neither_the_console_nor_a_stream_nor_a_change_of_the_catalogue()
 {
    let given = |name: &str| Operation::new(name, "probe", |_, args| Ok(args));
    let calls = [
        ("probe.tune", None),
        ("probe.look", None),
        ("host.policy.get", None),
        ("host.node.facts", None),
        ("probe.purge", Some("host.error.policy")),
        ("probe.open", Some("host.error.policy")),
        ("probe.other", Some("host.error.policy")),
        ("probe.invented", Some("host.error.unknown_op")),
        ("host.fs.write", Some("host.error.policy")),
        ("host.exec", Some("host.error.policy")),
        ("host.panel.seen", Some("host.error.policy")),
        ("host.plugin.spawn", Some("host.error.policy")),
        ("host.plugin.stop", Some("host.error.policy")),
    ];
    let (told, events) = mpsc::channel();
    let mut site = Site::serve(
        vec![
            given("probe.tune"),
            given("probe.look").access(|_| Ok(Access::Read)),
            given("probe.purge").at_console(),
            Operation::new("probe.other", "another", |_, args| Ok(args)),
            Operation::stream("probe.open", "probe", |_, _| {
                panic!("the stream was opened for a duty")
            }),
        ],
        vec![duty("call.all", HOUR, move |agent| {
            for (op, _) in calls {
                let answer = agent.call(op, json!({}));
                let _ = told.send((op, answer.err().map(|failure| failure.key().to_owned())));
            }
        })],
    );
    for (op, key) in calls {
        assert_eq!(next(&events), (op, key.map(str::to_owned)));
    }
    site.stop();
    assert_eq!(
        journal(&["actor=call.all ", "op=probe.open ", "host.error.policy"]).len(),
        1
    );
}

#[test]
fn an_operation_under_one_number_is_done_once_when_a_duty_and_the_panel_call_it_together() {
    let (new, effects) = mpsc::channel();
    let (told, events) = mpsc::channel();
    let ledger = Mutex::new(BTreeSet::new());
    let once = on_a_machine("probe.once", move |args| {
        let number = args["operation"].as_u64().unwrap_or_default();
        if !locked(&ledger).contains(&number) {
            let _ = new.send(number);
            thread::sleep(Duration::from_millis(100));
            locked(&ledger).insert(number);
        }
        Ok(json!({ "operation": number }))
    });
    let args = || json!({ "machine": "a", "operation": 7 });
    let mut site = Site::serve(
        vec![once],
        vec![duty("number", HOUR, move |agent| {
            let _ = told.send(agent.call("probe.once", args()));
        })],
    );
    assert_eq!(next(&effects), 7);
    let answer = site.ask("probe.once", args());
    assert_eq!(answer.join().expect("an answer")["data"]["operation"], 7);
    assert_eq!(next(&events), Ok(json!({ "operation": 7 })));
    site.stop();
    assert_eq!(effects.try_iter().count(), 0, "it was done again");
}

#[test]
fn a_duty_of_a_product_the_policy_does_not_know_or_does_not_grant_the_class_is_never_called() {
    let (told, events) = mpsc::channel();
    let work = |product: &str, class: &str, name: &'static str| {
        let told = told.clone();
        Duty::new(product, class, name, OFTEN, move |agent| {
            let _ = told.send((name, agent.scope().policy()["greeting"].clone()));
        })
    };
    let mut site = Site::serve(
        Vec::new(),
        vec![
            work("absent", "probe", "of-no-product"),
            work("demo", "denied", "of-no-class"),
            work("demo", "probe", "of-the-product"),
        ],
    );
    for _ in 0..3 {
        assert_eq!(next(&events), ("of-the-product", json!("hello")));
    }
    site.stop();
    assert_eq!(
        journal(&["a duty is not called on this host"]).len(),
        2,
        "{:?}",
        journal(&["a duty is not called on this host"])
    );
}

#[test]
fn an_agent_that_stops_tells_its_duties_and_begins_no_call_of_theirs() {
    let (told, events) = mpsc::channel::<Value>();
    let (release, released) = mpsc::channel::<()>();
    let (go, gone) = mpsc::channel::<()>();
    let [released, gone] = [released, gone].map(Mutex::new);
    let [slow, quick, duties] = [(); 3].map(|()| told.clone());
    let mut site = Site::serve(
        vec![
            on_a_machine("probe.slow", move |_| {
                let _ = slow.send(json!("slow begins"));
                let _ = locked(&released).recv_timeout(PATIENCE);
                Ok(json!({}))
            }),
            on_a_machine("probe.quick", |_| panic!("the operation was begun")).access(
                move |args| {
                    let _ = quick.send(args["machine"].clone());
                    machine(args)
                },
            ),
        ],
        vec![duty("stop.raise", HOUR, move |agent| {
            let _ = locked(&gone).recv_timeout(PATIENCE);
            let _ = duties.send(json!(agent.stopping()));
            for machine in ["a", "b"] {
                let answer = agent.call("probe.quick", json!({ "machine": machine }));
                let key = answer.err().map(|failure| failure.key().to_owned());
                let _ = duties.send(json!([key, agent.stopping()]));
            }
        })],
    );
    let answer = site.ask("probe.slow", json!({ "machine": "a" }));
    assert_eq!(next(&events), "slow begins");
    go.send(()).expect("the duty goes on");
    assert_eq!(next(&events), false);
    assert_eq!(next(&events), "a");
    site.stop();
    let refused = json!(["host.error.unavailable", true]);
    for expected in [refused.clone(), json!("b"), refused] {
        assert_eq!(next(&events), expected);
    }
    let lines = journal(&["op=probe.quick ", "actor=stop.raise ", "outcome=abandoned"]);
    assert!(
        lines[0].contains("the lock of probe a"),
        "the call waited: {}",
        lines[0]
    );
    release.send(()).expect("the operation is let go");
    answer.join().expect("the connection ends");
}

#[test]
fn an_agent_that_stops_begins_nothing_that_waited_or_came_while_a_duty_kept_it() {
    let (told, events) = mpsc::channel::<&str>();
    let (release, released) = mpsc::channel::<()>();
    let (go, gone) = mpsc::channel::<()>();
    let [released, gone] = [released, gone].map(Mutex::new);
    let [slow, asked, late, duties] = [(); 4].map(|()| told.clone());
    let mut site = Site::serve(
        vec![
            on_a_machine("probe.slow", move |_| {
                let _ = slow.send("slow begins");
                let _ = locked(&released).recv_timeout(PATIENCE);
                Ok(json!({}))
            }),
            on_a_machine("probe.late", move |_| {
                let _ = late.send("late begins");
                Ok(json!({}))
            })
            .access(move |args| {
                let _ = asked.send("late is asked");
                machine(args)
            }),
        ],
        vec![duty("stop.keep", HOUR, move |agent| {
            while !agent.stopping() {
                thread::sleep(Duration::from_millis(5));
            }
            let _ = duties.send("stopping");
            let _ = locked(&gone).recv_timeout(PATIENCE);
        })],
    );
    let mut idle = site.connection();
    let slow = site.ask("probe.slow", json!({ "machine": "a" }));
    assert_eq!(next(&events), "slow begins");
    let late = site.ask("probe.late", json!({ "machine": "a" }));
    assert_eq!(next(&events), "late is asked");
    site.begin_to_stop();
    assert_eq!(next(&events), "stopping");
    release.send(()).expect("the operation is let go");
    assert_eq!(slow.join().expect("an answer")["ok"], true);
    assert_eq!(late.join().expect("the connection ends"), Value::Null);
    assert_eq!(idle.read(&mut [0]).expect("the connection ends"), 0);
    go.send(()).expect("the duty goes on");
    site.stop();
    assert_eq!(events.try_recv(), Err(TryRecvError::Empty));
    let lines = journal(&["op=probe.late ", "outcome=abandoned"]);
    assert!(lines[0].contains("caller=kernel"), "{}", lines[0]);
}

#[test]
fn an_agent_ends_after_the_duty_it_was_told_to_stop_in() {
    let (told, events) = mpsc::channel::<&str>();
    let mut site = Site::serve(
        Vec::new(),
        vec![duty("stop.last", HOUR, move |agent| {
            let _ = told.send("the duty begins");
            while !agent.stopping() {
                thread::sleep(Duration::from_millis(5));
            }
            thread::sleep(Duration::from_millis(100));
            let _ = told.send("the duty ends");
        })],
    );
    assert_eq!(next(&events), "the duty begins");
    site.stop();
    assert_eq!(events.try_recv(), Ok("the duty ends"));
}
