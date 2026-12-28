use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};

use keel::prelude::*;
use keel::sdk::bytes::Bytes;
use keel::sdk::system::AuditOutcome;
use keel::sdk::terminal::{Decoder, Frame};
use keel::types::Scope;
use keel_containers::MANIFEST;
use keel_testkit::{Harness, PipeFrame, TestHttp, TestPipe, Who, tokio};

use super::page::{AGENT_GET, description, detail};
use super::stacks::{JOURNALIST, recorded};
use super::support::{Agent, Answer, Caller, eventually, first_polled, hex, id_of, own};
use super::{PANEL_SERVER, data, run};

const OPEN: &str = "containers.container.terminal";
const GET: &str = "containers.container.get";
pub(super) const AGENT_OPEN: &str = "containers.terminal";
const NO_SHELL: &str = "containers.failed.no_shell";
const NOT_RUNNING: &str = "containers.failed.not_running";
const SHARED_IDS: &str = "containers.denied.shared_ids";
const OFF_SERVER: &str = "containers.terminal.off.server";
const OFF_VIOLATOR: &str = "containers.terminal.off.violator";
const TYPED: &str = "words-of-the-person";

fn shell(caller: Caller) {
    let mut panel = caller.opened();
    let mut decoder = Decoder::new();
    let mut piece = [0; 1024];
    while let Ok(read @ 1..) = panel.read(&mut piece) {
        let mut heard = Bytes::copy_from_slice(&piece[..read]);
        while let Some(frame) = decoder.decode(&mut heard).expect("a frame") {
            let typed = match frame {
                Frame::Input(typed) => typed,
                Frame::Resize { columns, rows } => format!("{columns}x{rows}").into(),
            };
            let ended: [u8; 5] = match &typed[..] {
                b"exit" => [1, 0, 0, 0, 0],
                b"fail" => [1, 0, 0, 0, 7],
                b"stop" => [2, 0, 0, 0, 0],
                b"lost" => [3, 0, 0, 0, 0],
                b"vanish" => return,
                said => {
                    tell(&mut panel, &framed(said));
                    continue;
                }
            };
            return tell(&mut panel, &[&[1][..], &ended].concat());
        }
    }
}

fn tell(panel: &mut UnixStream, frame: &[u8]) {
    panel.write_all(frame).expect("the panel reads");
}

pub(super) fn framed(bytes: &[u8]) -> Vec<u8> {
    let length = u16::try_from(bytes.len()).expect("a short line");
    [&[0][..], &length.to_be_bytes(), bytes].concat()
}

pub(super) fn talking() -> Answer {
    Answer::Talks(Arc::new(shell))
}

pub(super) fn window(id: &str, shell: &str) -> Value {
    json!({ "id": id, "shell": shell, "columns": 80, "rows": 24 })
}

async fn send(http: &TestHttp, who: Who, params: &Value) -> Value {
    let path = format!("/api/v1/call/{OPEN}");
    http.post(who, &path, params).await.json()
}

pub(super) async fn entered(http: &TestHttp, params: &Value) -> TestPipe {
    let told = send(http, Who::Admin, params).await;
    assert_eq!(told["error"], Value::Null);
    let pipe = http.pipe(Who::Admin, &told["data"]).await;
    pipe.expect("a terminal")
}

pub(super) async fn until(pipe: &mut TestPipe, wanted: &str) {
    let mut heard = String::new();
    while !heard.contains(wanted) {
        match pipe.next().await {
            PipeFrame::Bytes(bytes) => heard.push_str(&String::from_utf8_lossy(&bytes)),
            end => panic!("{wanted} was expected, got {end:?} after {heard:?}"),
        }
    }
}

pub(super) async fn rest(pipe: &mut TestPipe) -> String {
    let mut heard = Vec::new();
    loop {
        match pipe.next().await {
            PipeFrame::Bytes(bytes) => heard.extend(bytes),
            end => {
                let done = PipeFrame::Closed {
                    code: 1000,
                    reason: "done".to_owned(),
                };
                assert_eq!(end, done);
                return String::from_utf8(heard).expect("words");
            }
        }
    }
}

async fn set(harness: &Harness, id: &str, change: &str) {
    for change in [
        "kind = 'own', number = 1, shared_ids = false, status = 'running', running = true",
        &format!("engine_id = '{}'", hex('a')),
        change,
    ] {
        let sql = format!("UPDATE containers_container SET {change} WHERE id = '{id}'");
        run(harness.db(), &sql).await;
    }
}

#[tokio::test]
async fn a_shell_hears_the_person_and_the_audit_names_the_opening_and_the_end_alone() {
    let agent = Agent::start();
    let builder = Harness::new()
        .product(&MANIFEST)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&JOURNALIST);
    let harness = agent.boot_of(builder).await;
    first_polled(&harness, "0").await;
    let ended = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&ended);
    let talk = move |caller: Caller| {
        shell(caller);
        counted.fetch_add(1, Ordering::SeqCst);
    };
    agent.answers(AGENT_OPEN, Answer::Talks(Arc::new(talk)));
    let id = id_of(&harness, "container", "web").await;
    let http = harness.http().await;
    for (line, end) in [
        ("exit", "The shell has finished"),
        ("fail", "The shell has finished with the code 7"),
        ("stop", "The container has stopped, the terminal is closed"),
        (
            "lost",
            "The connection to the container engine was lost. What was started here may still be running",
        ),
        (
            "vanish",
            "The connection to the server was lost. What was started here may still be running",
        ),
    ] {
        let mut pipe = entered(&http, &window(&id, "sh")).await;
        pipe.send(&framed(TYPED.as_bytes())).await;
        until(&mut pipe, TYPED).await;
        pipe.send(&[1, 0, 100]).await;
        pipe.send(&[0, 40]).await;
        until(&mut pipe, "100x40").await;
        pipe.send(&framed(line.as_bytes())).await;
        assert_eq!(rest(&mut pipe).await, format!("\r\n{end}\r\n"), "{line}");
    }
    let size = json!({ "columns": 80, "rows": 24 });
    assert_eq!(
        agent.asked(AGENT_OPEN)[0],
        json!({ "id": hex('a'), "shell": "sh", "size": size })
    );

    agent.answers_next(AGENT_OPEN, Answer::Refuses(NO_SHELL, json!({})));
    let ticket = send(&http, Who::Admin, &window(&id, "auto")).await["data"].clone();
    let server = harness.database().rows(PANEL_SERVER).await.remove(0);
    assert!(!ticket.to_string().contains(&server), "{ticket}");
    let left = http.pipe(Who::Admin, &ticket).await;
    left.expect("a terminal").close().await;
    eventually("the shell is let go", async || {
        ended.load(Ordering::SeqCst) == 6
    })
    .await;
    http.stop().await.expect("the server stops");
    let named = |function: &str| {
        recorded(|event| event.function == function && event.subject.as_ref() == Some(&id))
    };
    let opened = named(OPEN);
    assert_eq!(opened.len(), 6);
    assert!(matches!(opened[0].outcome, AuditOutcome::Committed));
    for (opened, asked) in [(&opened[0], "sh"), (&opened[5], "auto")] {
        assert_eq!(opened.params, window(&id, asked));
        let told = json!({ "name": "web", "serverId": server, "shell": "sh" });
        assert_eq!(opened.result, Some(told), "{asked}");
    }
    let closed = named("keel.pipe.close");
    assert_eq!(closed[0].params["reason"], json!("done"));
    let all = format!("{:?}", recorded(|_| true));
    assert!(!all.contains(TYPED));
    harness.finish().await;
}

#[tokio::test]
async fn auto_takes_bash_then_sh_and_a_refusal_of_the_agent_has_its_own_words() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    let id = id_of(&harness, "container", "web").await;
    let http = harness.http().await;
    let absent = || Answer::Refuses(NO_SHELL, json!({}));
    agent.answers(AGENT_OPEN, talking());
    agent.answers_next(AGENT_OPEN, absent());
    let mut pipe = entered(&http, &window(&id, "auto")).await;
    pipe.send(&framed(b"exit")).await;
    assert_eq!(rest(&mut pipe).await, "\r\nThe shell has finished\r\n");

    agent.answers(AGENT_OPEN, absent());
    for shell in ["auto", "bash"] {
        let told = send(&http, Who::Admin, &window(&id, shell)).await;
        assert_eq!(told["error"]["key"], json!(NO_SHELL), "{told}");
    }
    let asked = agent.asked(AGENT_OPEN);
    let shells: Vec<&Value> = asked.iter().map(|args| &args["shell"]).collect();
    assert_eq!(shells, ["bash", "sh", "bash", "sh", "bash"]);

    agent.answers(AGENT_OPEN, Answer::Silent);
    let told = send(&http, Who::Admin, &window(&id, "sh")).await;
    let error = &told["error"];
    assert_eq!(
        error["key"],
        json!("containers.terminal.error.unopened"),
        "{told}"
    );
    assert_eq!(
        error["params"]["reason"],
        json!("The host agent does not answer")
    );
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn the_page_offers_a_terminal_where_the_agent_would_open_one_and_the_opening_agrees() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    let id = id_of(&harness, "container", "web").await;
    let page = detail(own("web", 'a', true, 1), description(json!([])));
    agent.answers(AGENT_GET, page);
    let http = harness.http().await;
    let offered = async || data(&harness, GET, json!({ "id": id })).await["terminal"].clone();
    let refused = async || {
        let told = send(&http, Who::Admin, &window(&id, "sh")).await;
        told["error"]["key"].clone()
    };
    let off = |reason: &str| json!({ "allowed": false, "reason": reason });
    for change in ["kind = 'own'", "kind = 'foreign', number = NULL"] {
        set(&harness, &id, change).await;
        let allowed = json!({ "allowed": true, "reason": null });
        assert_eq!(offered().await, allowed, "{change}");
    }
    for (change, reason) in [
        ("shared_ids = true", SHARED_IDS),
        (
            "kind = 'foreign', number = NULL, shared_ids = true",
            SHARED_IDS,
        ),
        ("kind = 'foreign'", "containers.denied.drifted"),
        ("kind = 'violator', status = 'violates'", OFF_VIOLATOR),
        ("running = false, status = 'stopped'", NOT_RUNNING),
        ("status = 'paused'", NOT_RUNNING),
        ("engine_id = NULL", "containers.failed.no_container"),
        ("status = 'unknown'", OFF_SERVER),
    ] {
        set(&harness, &id, change).await;
        assert_eq!(offered().await, off(reason), "{change}");
        assert_eq!(refused().await, json!(reason), "{change}");
    }

    set(&harness, &id, "kind = 'own'").await;
    agent.answers_next(AGENT_GET, Answer::Silent);
    assert_eq!(offered().await, off(OFF_SERVER));
    let server = harness.database().rows(PANEL_SERVER).await.remove(0);
    let sql = format!("UPDATE containers_server SET state = 'silent' WHERE id = '{server}'");
    run(harness.db(), &sql).await;
    assert_eq!(offered().await, off(OFF_SERVER));
    assert_eq!(refused().await, json!(OFF_SERVER));
    assert!(agent.asked(AGENT_OPEN).is_empty());
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn who_may_not_open_a_terminal_is_not_offered_one() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    let id = id_of(&harness, "container", "web").await;
    let known = harness.registry().function(OPEN).expect("a function");
    let access = known.def().access();
    assert_eq!(access.level, Level::Admin);
    assert_eq!(access.permission.as_deref(), Some(OPEN));

    let mut reader = harness.principal(Who::Admin).clone();
    for scope in [Scope::ReadOnly, Scope::Functions(vec![GET.to_owned()])] {
        reader.scope = scope;
        let params = json!({ "id": id });
        let reply = harness.call_as_principal(&reader, GET, params).await;
        let page = reply.data().expect("a page");
        assert_eq!(page.get("terminal"), Some(&Value::Null), "{page}");
    }
    let http = harness.http().await;
    let told = send(&http, Who::Reseller, &window(&id, "sh")).await;
    assert_eq!(told["error"]["code"], json!("forbidden"), "{told}");
    assert!(agent.asked(AGENT_OPEN).is_empty());
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn a_container_that_changed_under_an_open_terminal_closes_it() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    let id = id_of(&harness, "container", "web").await;
    let http = harness.http().await;
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let talk = move |caller: Caller| {
        let went = wait.lock().expect("the only terminal").recv();
        went.expect("the test lets it open");
        shell(caller);
    };
    agent.answers(AGENT_OPEN, Answer::Talks(Arc::new(talk)));
    let another = format!("engine_id = '{}'", hex('9'));
    let changes = [
        another.as_str(),
        "kind = 'violator', status = 'violates'",
        "shared_ids = true",
    ];
    for (before, change) in changes.into_iter().enumerate() {
        set(&harness, &id, "kind = 'own'").await;
        let params = window(&id, "sh");
        let (told, ()) = tokio::join!(send(&http, Who::Admin, &params), async {
            let is_asked = async || agent.asked(AGENT_OPEN).len() > before;
            eventually("the agent is asked", is_asked).await;
            set(&harness, &id, change).await;
            go.send(()).expect("the agent waits");
        });
        let pipe = http.pipe(Who::Admin, &told["data"]).await;
        assert_eq!(
            rest(&mut pipe.expect("a terminal")).await,
            "\r\nThe container was replaced, or a terminal is no longer allowed in it. The terminal is closed\r\n",
            "{change}"
        );
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
