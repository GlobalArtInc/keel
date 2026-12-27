use std::fs;
use std::io::{IoSliceMut, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use keel_host_agent::{Agent, Failure, Operation, Policy};
use nix::sys::socket::{ControlMessageOwned, MsgFlags, recvmsg};
use serde_json::{Value, json};
use tokio::sync::oneshot;

const PATIENCE: Duration = Duration::from_secs(60);
const LONG: Duration = Duration::from_secs(600);
const BRIEF: Duration = Duration::from_secs(1);

struct Site {
    opened: mpsc::Receiver<UnixStream>,
    release: mpsc::Sender<()>,
    stop: Option<oneshot::Sender<()>>,
    _runtime: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
}

fn console(
    name: &str,
    class: &str,
    opened: &mpsc::Sender<UnixStream>,
    before_the_answer: impl Fn() + Send + Sync + 'static,
) -> Operation {
    let opened = opened.clone();
    Operation::stream(name, class, move |_, _| {
        let failed = |detail: String| Failure::new("host.error.io", detail);
        let (kernel, product) = UnixStream::pair().map_err(|error| failed(error.to_string()))?;
        opened
            .send(patient(product))
            .map_err(|error| failed(error.to_string()))?;
        before_the_answer();
        Ok((json!({ "kind": "serial" }), OwnedFd::from(kernel)))
    })
}

impl Site {
    fn start() -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let policy = dir.path().join("agent.yaml");
        fs::write(
            &policy,
            "policy:\n  products:\n    demo: { classes: { probe: {} } }\n",
        )
        .expect("the policy");
        let (opener, opened) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let released = Arc::new(Mutex::new(released));
        let gate = || {
            let released = Arc::clone(&released);
            move || {
                let _ = released.lock().expect("the gate").recv();
            }
        };
        let operations = vec![
            console("probe.open", "probe", &opener, || {}),
            console("probe.denied", "denied", &opener, || {}),
            console("probe.late", "probe", &opener, gate()).answers_within(BRIEF),
            console("probe.slow", "probe", &opener, gate()).answers_within(LONG),
            console("probe.panic", "probe", &opener, || {
                panic!("the handler broke")
            }),
        ];
        let agent = Agent::new(
            Policy::load(&policy).expect("the policy parses"),
            fs::metadata(dir.path()).expect("metadata").uid(),
            dir.path().join("templates"),
        )
        .extend(operations, Vec::new())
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
            opened,
            release,
            stop: Some(stop),
            _runtime: runtime,
            dir,
        }
    }

    fn ask(&self, op: &str) -> UnixStream {
        let client =
            patient(UnixStream::connect(self.dir.path().join("agent.sock")).expect("a connection"));
        send(&client, op);
        client
    }

    fn product_side(&self) -> UnixStream {
        self.opened
            .recv_timeout(PATIENCE)
            .expect("the handler opens a stream")
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

fn send(mut client: &UnixStream, op: &str) {
    let request = json!({
        "id": 1,
        "op": op,
        "actor": { "login": "alice", "level": "user" },
        "request_id": "req-1",
        "product": "demo",
    });
    client
        .write_all(format!("{request}\n").as_bytes())
        .expect("the request is sent");
}

fn patient(stream: UnixStream) -> UnixStream {
    stream.set_read_timeout(Some(PATIENCE)).expect("a timeout");
    stream
}

fn answer(client: &UnixStream) -> (String, Option<UnixStream>) {
    let mut line = Vec::new();
    let mut handed = None;
    while line.last() != Some(&b'\n') {
        let mut buffer = [0_u8; 4096];
        let mut space = nix::cmsg_space!([RawFd; 2]);
        let mut iov = [IoSliceMut::new(&mut buffer)];
        let message = recvmsg::<()>(
            client.as_raw_fd(),
            &mut iov,
            Some(&mut space),
            MsgFlags::empty(),
        )
        .expect("the answer is received");
        for control in message.cmsgs().expect("the control messages") {
            if let ControlMessageOwned::ScmRights(received) = control {
                for raw in received {
                    assert!(handed.is_none(), "one descriptor is handed");
                    let descriptor = unsafe { OwnedFd::from_raw_fd(raw) };
                    handed = Some(patient(UnixStream::from(descriptor)));
                }
            }
        }
        let read = message.bytes;
        assert!(read > 0, "the agent closed the connection");
        line.extend_from_slice(&buffer[..read]);
    }
    (String::from_utf8(line).expect("text"), handed)
}

fn refused(client: &UnixStream) -> Value {
    let (line, handed) = answer(client);
    assert!(handed.is_none(), "a refusal hands nothing: {line}");
    let mut answer: Value = serde_json::from_str(&line).expect("the answer is JSON");
    answer["error"]["key"].take()
}

fn relayed(mut from: &UnixStream, mut to: &UnixStream) {
    from.write_all(b"ping").expect("the bytes are written");
    let mut read = [0_u8; 4];
    to.read_exact(&mut read).expect("the bytes arrive");
    assert_eq!(&read, b"ping");
}

fn assert_ended(mut product: &UnixStream) {
    let read = product
        .read(&mut [0_u8; 1])
        .expect("the stream ends within the patience");
    assert_eq!(read, 0);
}

#[test]
fn a_stream_operation_hands_one_descriptor_beside_its_ordinary_answer() {
    let site = Site::start();
    let client = site.ask("probe.open");
    let (line, handed) = answer(&client);
    assert_eq!(
        line,
        "{\"id\":1,\"ok\":true,\"data\":{\"kind\":\"serial\"}}\n"
    );
    let handed = handed.expect("the stream is handed");
    let product = site.product_side();
    relayed(&handed, &product);
    relayed(&product, &handed);
}

#[test]
fn a_stream_of_a_class_the_product_is_not_granted_is_never_opened() {
    let site = Site::start();
    assert_eq!(refused(&site.ask("probe.denied")), "host.error.policy");
    assert!(site.opened.try_recv().is_err());
}

#[test]
fn a_stream_opened_after_the_limit_of_its_answer_is_closed() {
    let site = Site::start();
    let client = site.ask("probe.late");
    let product = site.product_side();
    assert_eq!(refused(&client), "host.error.timeout");
    site.release.send(()).expect("the handler waits");
    assert_ended(&product);
}

#[test]
fn a_stream_ends_with_the_descriptor_of_a_client_that_hung_up_or_sent_its_next_line() {
    let site = Site::start();
    let client = site.ask("probe.open");
    let handed = answer(&client).1.expect("the stream is handed");
    let product = site.product_side();
    drop(client);
    relayed(&handed, &product);
    drop(handed);
    assert_ended(&product);

    let client = site.ask("probe.open");
    let handed = answer(&client).1.expect("the stream is handed");
    let product = site.product_side();
    send(&client, "probe.denied");
    assert_eq!(refused(&client), "host.error.policy");
    relayed(&handed, &product);
    drop(handed);
    assert_ended(&product);
    drop(client);
}

#[test]
fn a_stream_is_closed_when_its_handler_panics_or_its_client_left_before_the_answer() {
    let site = Site::start();
    let client = site.ask("probe.panic");
    assert_eq!(refused(&client), "host.error.io");
    assert_ended(&site.product_side());
    let client = site.ask("probe.slow");
    let product = site.product_side();
    drop(client);
    site.release.send(()).expect("the handler waits");
    assert_ended(&product);
}
