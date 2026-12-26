use keel::prelude::*;
use keel::sdk::system::{AuditEvent, AuditOutcome};
use keel_testkit::{Harness, PipeFrame, TestHttp, TestPipe, Who, tokio};
use tokio_tungstenite::tungstenite::Message;

use crate::fake::{Answer, Fake, Line, Seen};
use crate::support::{PRODUCTION, attach, execute, journal, seeded};

pub(crate) const OPEN: &str = "kube.pod.terminal";
pub(crate) const TYPED: &str = "words-of-the-person";

fn address(rest: &str) -> String {
    format!("{PRODUCTION}/{rest}")
}

fn pod(name: &str) -> Answer {
    let ended = json!({ "terminated": { "reason": "Completed", "exitCode": 0 } });
    Answer::Json(
        200,
        json!({
            "apiVersion": "v1", "kind": "Pod",
            "metadata": { "name": name, "namespace": "shop", "uid": name },
            "spec": {
                "initContainers": [{ "name": "migrate", "image": "shop/migrate:1" }],
                "containers": [{ "name": "app", "image": "shop/app:1" }],
            },
            "status": {
                "phase": "Running",
                "initContainerStatuses": [{ "name": "migrate", "state": ended }],
                "containerStatuses": [{ "name": "app", "ready": true, "state": { "running": {} } }],
            },
        }),
    )
}

fn cluster(seen: &Seen) -> Answer {
    let refusal = |status: u16, text: &str| {
        let body = json!({ "kind": "Status", "status": "Failure", "message": text });
        Answer::Json(status, body)
    };
    let missing = r#"pods "locked" is forbidden: User "keel" cannot get resource "pods/exec""#;
    match seen.path.strip_prefix("/api/v1/namespaces/shop/pods/") {
        Some("web/exec" | "heard/exec") => Answer::Talk(shell),
        Some("locked/exec") => refusal(403, missing),
        Some("proxied/exec") => Answer::Json(200, json!({})),
        Some("slow/exec") => refusal(503, "not now"),
        Some(name @ ("web" | "heard" | "locked" | "proxied" | "slow")) => pod(name),
        _ => refusal(404, "not found"),
    }
}

fn shell(line: &mut Line) {
    let failure = |text: &str, causes: Value| json!({ "status": "Failure", "message": text, "details": { "causes": causes } });
    let code = json!([{ "reason": "ExitCode", "message": "7" }]);
    while let Ok(message) = line.read() {
        let Message::Binary(frame) = message else {
            continue;
        };
        let result = match &frame[..] {
            [4, size @ ..] => {
                tell(line, 1, size);
                continue;
            }
            b"\0exit" => json!({ "status": "Success" }),
            b"\0fail" => failure("exit code 7", code.clone()),
            b"\0absent" => failure(
                "exec: \"/bin/sh\": stat /bin/sh: no such file or directory",
                json!([]),
            ),
            b"\0stopped" => failure("container not found (\"app\")\u{1b}[2J", json!([])),
            [0, typed @ ..] => {
                tell(line, 1, typed);
                continue;
            }
            _ => continue,
        };
        return tell(line, 3, result.to_string().as_bytes());
    }
}

fn tell(line: &mut Line, channel: u8, bytes: &[u8]) {
    let frame = [&[channel][..], bytes].concat();
    line.send(Message::Binary(frame.into())).expect("a frame");
}

pub(crate) fn typed(text: &str) -> Vec<u8> {
    let length = u16::try_from(text.len()).expect("a short line");
    [&[0][..], &length.to_be_bytes(), text.as_bytes()].concat()
}

async fn allowed(fake: &Fake) -> (Harness, TestHttp) {
    let harness = seeded().await;
    attach(&harness, fake, "view", "[\"shop\"]").await;
    switch(&harness, "terminal = true, own_account = true").await;
    let http = harness.http().await;
    (harness, http)
}

async fn switch(harness: &Harness, set: &str) {
    let sql = format!("UPDATE kube_cluster SET {set} WHERE id = '{PRODUCTION}'");
    execute(harness, &sql).await;
}

pub(crate) fn window(id: &str, container: &str, shell: &str) -> Value {
    json!({ "id": id, "container": container, "shell": shell, "columns": 80, "rows": 24 })
}

async fn ask(http: &TestHttp, rest: &str, container: &str) -> Value {
    send(http, &window(&address(rest), container, "sh")).await
}

pub(crate) async fn send(http: &TestHttp, params: &Value) -> Value {
    let path = format!("/api/v1/call/{OPEN}");
    http.post(Who::Admin, &path, params).await.json()
}

async fn open(http: &TestHttp, pod: &str) -> TestPipe {
    let id = address(&format!("pod/shop/{pod}"));
    let mut pipe = entered(http, &window(&id, "app", "sh")).await;
    until(&mut pipe, "\"Height\":24}").await;
    pipe
}

pub(crate) async fn entered(http: &TestHttp, params: &Value) -> TestPipe {
    let told = send(http, params).await;
    assert_eq!(told["error"], Value::Null);
    http.pipe(Who::Admin, &told["data"])
        .await
        .expect("a terminal")
}

pub(crate) async fn until(pipe: &mut TestPipe, wanted: &str) {
    let mut heard = String::new();
    while !heard.contains(wanted) {
        match pipe.next().await {
            PipeFrame::Bytes(bytes) => heard.push_str(&String::from_utf8_lossy(&bytes)),
            end => panic!("{wanted} was expected, got {end:?} after {heard:?}"),
        }
    }
}

pub(crate) async fn rest(pipe: &mut TestPipe) -> String {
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

fn told(function: &str) -> Vec<AuditEvent> {
    let subject = address("pod/shop/heard");
    journal()
        .into_iter()
        .filter(|event| event.function == function && event.subject.as_ref() == Some(&subject))
        .collect()
}

#[tokio::test]
async fn a_shell_hears_the_person_and_the_audit_names_the_opening_and_the_end_alone() {
    let fake = Fake::start(cluster);
    let (harness, http) = allowed(&fake).await;
    let gone = "container not found (\"app\") [2J";
    for (line, end) in [
        ("exit", "The shell has finished".to_owned()),
        (
            "fail",
            "The shell has finished with the code 7".to_owned(),
        ),
        (
            "absent",
            "The image of this container has no such shell. Choose another one; some images have none at all".to_owned(),
        ),
        (
            "stopped",
            format!("The cluster refused to run the shell: {gone}"),
        ),
    ] {
        let mut pipe = open(&http, "heard").await;
        pipe.send(&typed(TYPED)).await;
        until(&mut pipe, TYPED).await;
        pipe.send(&[1, 0, 100]).await;
        pipe.send(&[0, 40]).await;
        until(&mut pipe, "\"Height\":40}").await;
        pipe.send(&typed(line)).await;
        assert_eq!(rest(&mut pipe).await, format!("\r\n{end}\r\n"), "{line}");
    }
    let asked = fake.seen().pop().expect("the last request");
    assert!(asked.query.contains("container=app"), "{}", asked.query);

    let mut left = open(&http, "heard").await;
    left.send(&typed(TYPED)).await;
    left.close().await;
    http.stop().await.expect("the server stops");
    let opened = told(OPEN);
    assert_eq!(opened.len(), 5);
    assert!(matches!(opened[0].outcome, AuditOutcome::Committed));
    assert_eq!(
        opened[0].params,
        json!({ "id": address("pod/shop/heard"), "container": "app", "shell": "sh",
                "columns": 80, "rows": 24 })
    );
    let closed = told("keel.pipe.close");
    assert_eq!(closed[0].params["reason"], json!("done"));
    let all = format!("{:?}", journal());
    assert!(!all.contains(TYPED));
    harness.finish().await;
}

#[tokio::test]
async fn a_terminal_that_cannot_open_says_why() {
    let fake = Fake::start(cluster);
    let (harness, http) = allowed(&fake).await;
    let own = |name: &str| format!("kube.pod.terminal.error.{name}");
    for (rest, container, key) in [
        (
            "pod/blog/web",
            "app",
            "kube.object.refusal.outside.text".to_owned(),
        ),
        ("pod/shop/gone", "app", "kube.object.error.gone".to_owned()),
        ("pod/shop/web", "migrate", own("not_running")),
        ("pod/shop/locked", "app", own("right")),
        ("pod/shop/proxied", "app", own("no_websocket")),
        ("pod/shop/slow", "app", own("unopened")),
    ] {
        let told = ask(&http, rest, container).await;
        assert_eq!(told["error"]["key"], json!(key), "{rest}: {told}");
    }
    for (rest, container, path, key) in [
        (
            "deployment/shop/web",
            "app",
            "id",
            "kube.object.action.kind",
        ),
        (
            "pod/shop/web",
            "other",
            "container",
            "kube.workload.error.container",
        ),
    ] {
        let told = ask(&http, rest, container).await;
        let field = &told["error"]["fields"][0];
        assert_eq!(field["path"], json!(path), "{rest}: {told}");
        assert_eq!(field["key"], json!(key), "{rest}: {told}");
    }
    let id = address("pod/shop/web");
    for (params, path) in [
        (
            json!({ "id": id, "container": "app", "shell": "sh", "columns": 80, "rows": 501 }),
            "rows",
        ),
        (
            json!({ "id": id, "container": "app", "columns": 80, "rows": 24 }),
            "shell",
        ),
    ] {
        let told = send(&http, &params).await;
        assert_eq!(told["error"]["fields"][0]["path"], json!(path), "{told}");
    }

    let before = fake.seen().len();
    switch(&harness, "terminal = false").await;
    let told = ask(&http, "pod/shop/web", "app").await;
    let off = "kube.object.refusal.terminal_off.text";
    assert_eq!(told["error"]["key"], json!(off), "{told}");
    assert_eq!(fake.seen().len(), before);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn turning_the_switch_off_closes_an_open_terminal() {
    let fake = Fake::start(cluster);
    let (harness, http) = allowed(&fake).await;
    let mut pipe = open(&http, "web").await;
    switch(&harness, "terminal = false").await;
    assert_eq!(
        rest(&mut pipe).await,
        "\r\nThe access to the cluster changed, the terminal is closed\r\n"
    );
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
