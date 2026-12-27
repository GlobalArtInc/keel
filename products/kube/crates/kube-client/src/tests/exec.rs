use std::sync::Arc;
use std::thread;
use std::time::Duration;

use bytes::Bytes;
use reqwest::Url;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;

use super::server::{Cluster, Line, Reply, Seen, TOKEN, client, name, patient, shop, token};
use crate::client::{Client, Limits};
use crate::error::Error;
use crate::exec::{Shell, Size};
use crate::terminal::{Ending, Terminal};

const V5: &str = "v5.channel.k8s.io";
const V4: &str = "v4.channel.k8s.io";
const SHORT: Duration = Duration::from_secs(2);
const LONG: Duration = Duration::from_secs(20);
const MOST: usize = 1 << 20;

type Refusal = (fn(&Seen) -> Reply, bool, Option<u16>);

fn size(columns: u16, rows: u16) -> Size {
    Size::new(columns, rows).unwrap()
}

async fn open(client: &Client, shell: Shell) -> Result<Terminal, Error> {
    let (pod, container) = (name("web-1"), name("web"));
    client
        .exec(&shop(), &pod, &container, shell, size(80, 24))
        .await
}

fn welcome(seen: &Seen, protocol: &str) -> Vec<u8> {
    let accept = derive_accept_key(seen.header("sec-websocket-key").unwrap().as_bytes());
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: {protocol}\r\n\r\n"
    )
    .into_bytes()
}

fn shells(protocol: &'static str, talk: impl Fn(&mut Line) + Send + Sync + 'static) -> Cluster {
    let talk = Arc::new(talk);
    Cluster::start(move |seen| Reply::Talk(welcome(seen, protocol), talk.clone()))
}

fn hear(line: &mut Line) -> Vec<u8> {
    loop {
        if let Message::Binary(bytes) = line.read().unwrap() {
            return bytes.to_vec();
        }
    }
}

fn tell(line: &mut Line, channel: u8, bytes: &[u8]) {
    let frame = [&[channel][..], bytes].concat();
    line.send(Message::Binary(frame.into())).unwrap();
}

fn failure(reason: &str, message: &str, code: Option<&str>) -> Value {
    let causes: Vec<Value> = code
        .map(|code| json!({ "reason": "ExitCode", "message": code }))
        .into_iter()
        .collect();
    json!({ "kind": "Status", "status": "Failure", "reason": reason, "message": message,
            "details": { "causes": causes } })
}

fn refusal(status: u16, message: &str) -> Reply {
    let body = json!({ "kind": "Status", "status": "Failure", "message": message });
    Reply::Json(status, body)
}

fn hasty(cluster: &Cluster) -> Client {
    let limits = Limits {
        open: SHORT,
        ping: Duration::from_millis(200),
        pong: Duration::from_secs(1),
        parting: Duration::from_millis(100),
        ..patient()
    };
    client(&cluster.address, &cluster.ca, token(), limits)
}

async fn whole(terminal: &mut Terminal) -> Vec<u8> {
    let mut output = Vec::new();
    timeout(LONG, terminal.read_to_end(&mut output))
        .await
        .unwrap()
        .unwrap();
    output
}

async fn next<T>(heard: &mut UnboundedReceiver<T>) -> T {
    timeout(LONG, heard.recv()).await.unwrap().unwrap()
}

fn is_a_stream<T: AsyncRead + AsyncWrite + Send + Unpin + 'static>(_: &T) {}

#[test]
fn a_window_has_from_1_to_500_columns_and_rows() {
    for (columns, rows, fits) in [
        (1, 500, true),
        (500, 1, true),
        (0, 24, false),
        (80, 0, false),
        (501, 24, false),
        (80, 501, false),
    ] {
        assert_eq!(Size::new(columns, rows).is_ok(), fits, "{columns}x{rows}");
    }
}

#[tokio::test]
async fn each_shell_is_one_constant_command_at_the_address_of_the_container() {
    let term = "export TERM=xterm-256color;";
    let found = "command -v bash >/dev/null 2>&1 && exec bash;";
    for (shell, program, script) in [
        (
            Shell::Auto,
            "/bin/sh",
            format!("{term} {found} exec /bin/sh"),
        ),
        (Shell::Sh, "/bin/sh", format!("{term} exec /bin/sh")),
        (Shell::Bash, "bash", format!("{term} exec bash")),
        (Shell::Ash, "ash", format!("{term} exec ash")),
    ] {
        let cluster = Cluster::start(|_| refusal(404, "no such pod"));
        open(&cluster.client(), shell).await.unwrap_err();
        let seen = cluster.seen().remove(0);
        let asked = Url::parse(&format!("{}{}", cluster.address, seen.target)).unwrap();
        assert_eq!(asked.path(), "/api/v1/namespaces/shop/pods/web-1/exec");
        let query: Vec<(String, String)> = asked.query_pairs().into_owned().collect();
        let expected = [
            ("container", "web"),
            ("command", program),
            ("command", "-c"),
            ("command", script.as_str()),
            ("stdin", "true"),
            ("stdout", "true"),
            ("tty", "true"),
        ];
        assert_eq!(
            query,
            expected.map(|(key, value)| (key.to_owned(), value.to_owned()))
        );
        assert_eq!(seen.method, "GET");
        assert_eq!(seen.header("accept"), Some("*/*"));
        assert_eq!(seen.header("upgrade"), Some("websocket"));
        assert_eq!(seen.header("connection"), Some("Upgrade"));
        assert_eq!(seen.header("sec-websocket-version"), Some("13"));
        assert_eq!(
            seen.header("sec-websocket-protocol"),
            Some("v5.channel.k8s.io, v4.channel.k8s.io")
        );
        let bearer = format!("Bearer {TOKEN}");
        assert_eq!(seen.header("authorization"), Some(bearer.as_str()));
    }
}

#[tokio::test]
async fn a_shell_carries_bytes_both_ways_and_ends_with_its_code() {
    for (protocol, closing) in [(V5, Some(vec![255, 0])), (V4, None)] {
        let (log, mut heard) = unbounded_channel();
        let frames = if closing.is_some() { 3 } else { 2 };
        let cluster = shells(protocol, move |line| {
            tell(line, 1, b"");
            for _ in 0..frames {
                log.send(Some(hear(line))).unwrap();
            }
            tell(line, 1, b"out ");
            tell(line, 2, b"and err");
            let result = failure("NonZeroExitCode", "exit code 7", Some("7"));
            tell(line, 3, result.to_string().as_bytes());
            line.close(None).unwrap();
            while let Ok(message) = line.read() {
                if let Message::Binary(bytes) = message {
                    log.send(Some(bytes.to_vec())).unwrap();
                }
            }
            log.send(None).unwrap();
        });
        let mut terminal = open(&cluster.client(), Shell::Auto).await.unwrap();
        is_a_stream(&terminal);
        terminal.resize(size(100, 30));
        terminal.resize(size(120, 40));
        terminal.write_all(b"ls\n").await.unwrap();
        terminal.shutdown().await.unwrap();
        let late = terminal.write_all(b"more").await.unwrap_err();
        assert_eq!(late.kind(), std::io::ErrorKind::BrokenPipe);
        assert_eq!(terminal.ending(), None);
        assert_eq!(format!("{terminal:?}"), "Terminal");
        assert_eq!(whole(&mut terminal).await, b"out and err");
        assert_eq!(terminal.ending(), Some(&Ending::Exited(7)));

        let window = next(&mut heard).await.unwrap();
        assert_eq!(window[0], 4);
        assert_eq!(
            serde_json::from_slice::<Value>(&window[1..]).unwrap(),
            json!({ "Width": 120, "Height": 40 })
        );
        assert_eq!(next(&mut heard).await.unwrap(), b"\0ls\n");
        if closing.is_some() {
            assert_eq!(next(&mut heard).await, closing);
        }
        assert_eq!(next(&mut heard).await, None, "{protocol}");
    }
}

#[tokio::test]
async fn a_new_size_reaches_the_shell_without_any_input() {
    let cluster = shells(V5, |line| {
        hear(line);
        tell(line, 1, b"ready");
        let window = hear(line);
        tell(line, 1, &window[1..]);
    });
    let mut terminal = open(&cluster.client(), Shell::Sh).await.unwrap();
    let mut ready = [0; 5];
    terminal.read_exact(&mut ready).await.unwrap();
    terminal.resize(size(500, 1));
    let window: Value = serde_json::from_slice(&whole(&mut terminal).await).unwrap();
    assert_eq!(window, json!({ "Width": 500, "Height": 1 }));
}

#[tokio::test]
async fn the_ending_is_what_the_cluster_says_of_the_command() {
    let start = "error executing command in container: exec failed: unable to start:";
    let upgrade = "unable to upgrade connection: container not found (\"bash\")";
    let refused = |text: &str| Ending::Refused {
        text: text.to_owned(),
    };
    for (result, expected) in [
        (Some(json!({ "status": "Success" })), Ending::Exited(0)),
        (
            Some(failure(
                "InternalError",
                &format!("{start} exec: \"bash\": executable file not found in $PATH: unknown"),
                None,
            )),
            Ending::NoShell,
        ),
        (
            Some(failure(
                "InternalError",
                &format!("{start} exec: \"bash\": stat bash: no such file or directory"),
                None,
            )),
            Ending::NoShell,
        ),
        (
            Some(failure(
                "InternalError",
                &format!("{upgrade}\n{TOKEN}"),
                None,
            )),
            refused(&format!("{upgrade} ***")),
        ),
        (Some(json!("Success")), Ending::Broken),
        (
            Some(failure("InternalError", &"x".repeat(64 << 10), None)),
            Ending::Broken,
        ),
        (None, Ending::Lost),
    ] {
        let cluster = shells(V5, move |line| {
            hear(line);
            if let Some(result) = &result {
                tell(line, 3, result.to_string().as_bytes());
            }
        });
        let mut terminal = open(&cluster.client(), Shell::Bash).await.unwrap();
        assert_eq!(whole(&mut terminal).await, b"");
        assert_eq!(terminal.ending(), Some(&expected));
    }
}

#[tokio::test]
async fn a_result_ends_the_terminal_even_when_the_cluster_does_not_hang_up() {
    let cluster = shells(V5, |line| {
        hear(line);
        tell(line, 3, br#"{"status":"Success"}"#);
        while line.read().is_ok() {}
    });
    let mut terminal = open(&hasty(&cluster), Shell::Sh).await.unwrap();
    whole(&mut terminal).await;
    assert_eq!(terminal.ending(), Some(&Ending::Exited(0)));
}

#[tokio::test]
async fn a_cluster_that_keeps_talking_after_the_result_is_cut_off() {
    let cluster = shells(V5, |line| {
        hear(line);
        tell(line, 3, br#"{"status":"Success"}"#);
        let more = Message::Binary(Bytes::from_static(b"\x01more"));
        while line.send(more.clone()).is_ok() {}
    });
    let mut terminal = open(&hasty(&cluster), Shell::Sh).await.unwrap();
    let mut heard = [0; 64];
    let first = terminal.read(&mut heard).await.unwrap();
    assert!(first <= 4, "{first}");
    sleep(Duration::from_millis(500)).await;
    assert_eq!(terminal.read(&mut heard).await.unwrap(), 0);
    assert_eq!(terminal.ending(), Some(&Ending::Exited(0)));
}

#[tokio::test]
async fn a_missing_right_is_named_by_the_verb_the_cluster_asks_for() {
    let cluster = Cluster::start(|_| refusal(403, "no"));
    let error = open(&cluster.client(), Shell::Sh).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "the key has no right to create pods/exec in the namespace shop"
    );
    assert_eq!(cluster.seen()[0].method, "GET");
}

#[tokio::test]
async fn a_cluster_that_does_not_open_a_websocket_is_told_apart() {
    let refusals: [Refusal; 12] = [
        (|_| refusal(401, "no"), false, Some(401)),
        (|_| refusal(403, TOKEN), false, Some(403)),
        (|_| refusal(404, "no such pod"), false, Some(404)),
        (
            |_| refusal(400, "container web is not valid for pod web-1"),
            false,
            Some(400),
        ),
        (
            |_| refusal(400, "Upgrade request required"),
            true,
            Some(400),
        ),
        (|_| Reply::Json(400, json!("Bad Request")), true, Some(400)),
        (|_| Reply::Json(200, json!({})), true, Some(200)),
        (|_| Reply::Json(502, json!(TOKEN)), true, Some(502)),
        (|_| Reply::Raw(Vec::new()), true, None),
        (
            |seen| Reply::Raw(welcome(seen, "v4.base64.channel.k8s.io")),
            true,
            None,
        ),
        (
            |seen| {
                let answer = String::from_utf8(welcome(seen, V5)).unwrap();
                Reply::Raw(answer.replace("-Protocol", "-Other").into_bytes())
            },
            true,
            None,
        ),
        (
            |seen| {
                let answer = String::from_utf8(welcome(seen, V5)).unwrap();
                Reply::Raw(answer.replace("Accept: ", "Accept: x").into_bytes())
            },
            true,
            None,
        ),
    ];
    for (number, (reply, is_websocket, status)) in refusals.into_iter().enumerate() {
        let cluster = Cluster::start(reply);
        let error = open(&cluster.client(), Shell::Auto).await.unwrap_err();
        assert_eq!(error.status(), status, "{number}: {error:?}");
        assert_eq!(
            matches!(error, Error::NoWebSocket(_)),
            is_websocket,
            "{number}: {error:?}"
        );
        let told = format!("{error} {error:?}");
        assert!(!told.contains(TOKEN), "{told}");
    }
}

#[tokio::test]
async fn a_frame_beyond_the_limit_or_of_another_kind_breaks_the_terminal() {
    for (length, expected) in [(MOST - 1, Ending::Exited(0)), (MOST, Ending::Broken)] {
        let cluster = shells(V5, move |line| {
            hear(line);
            let frame = [vec![1], vec![b'x'; length]].concat();
            let _ = line.send(Message::Binary(frame.into()));
            let result = Bytes::from_static(b"\x03{\"status\":\"Success\"}");
            let _ = line.send(Message::Binary(result));
        });
        let mut terminal = open(&cluster.client(), Shell::Sh).await.unwrap();
        let is_read = whole(&mut terminal).await.len() == length;
        assert_eq!(terminal.ending(), Some(&expected));
        assert_eq!(is_read, expected == Ending::Exited(0));
    }
    let cluster = shells(V5, |line| {
        hear(line);
        let _ = line.send(Message::Text("1out".into()));
    });
    let mut terminal = open(&cluster.client(), Shell::Sh).await.unwrap();
    assert_eq!(whole(&mut terminal).await, b"");
    assert_eq!(terminal.ending(), Some(&Ending::Broken));
}

#[tokio::test]
async fn a_cluster_that_stops_answering_pings_is_given_up() {
    let silent = shells(V5, |_| thread::sleep(LONG));
    let mut terminal = open(&hasty(&silent), Shell::Sh).await.unwrap();
    whole(&mut terminal).await;
    assert_eq!(terminal.ending(), Some(&Ending::Silent));

    let alive = shells(V5, |line| {
        let mut pings = 0;
        while pings < 8 {
            if let Message::Ping(_) = line.read().unwrap() {
                pings += 1;
            }
        }
        tell(line, 3, br#"{"status":"Success"}"#);
    });
    let mut terminal = open(&hasty(&alive), Shell::Sh).await.unwrap();
    whole(&mut terminal).await;
    assert_eq!(terminal.ending(), Some(&Ending::Exited(0)));
}

#[tokio::test]
async fn input_waits_for_a_cluster_that_does_not_read_it() {
    let cluster = shells(V5, |_| thread::sleep(LONG));
    let mut terminal = open(&cluster.client(), Shell::Sh).await.unwrap();
    let paste = vec![b'x'; 64 << 20];
    let pasted = timeout(SHORT, terminal.write_all(&paste)).await;
    assert!(pasted.is_err(), "{pasted:?}");
}

#[tokio::test]
async fn a_long_paste_and_its_echo_pass_at_the_same_time() {
    let paste = vec![b'x'; 4 << 20];
    let cluster = shells(V5, |line| {
        let mut left = 4 << 20;
        while left > 0 {
            let frame = hear(line);
            if frame[0] == 0 {
                left -= frame.len() - 1;
                tell(line, 1, &frame[1..]);
            }
        }
        tell(line, 3, br#"{"status":"Success"}"#);
    });
    let terminal = open(&cluster.client(), Shell::Sh).await.unwrap();
    let (mut reader, mut writer) = tokio::io::split(terminal);
    let pasted = paste.clone();
    let typing = tokio::spawn(async move {
        writer.write_all(&pasted).await.unwrap();
        let _ = writer.flush().await;
        writer
    });
    let mut echo = Vec::new();
    timeout(LONG, reader.read_to_end(&mut echo))
        .await
        .unwrap()
        .unwrap();
    assert!(echo == paste);
    let terminal = reader.unsplit(typing.await.unwrap());
    assert_eq!(terminal.ending(), Some(&Ending::Exited(0)));
}

#[tokio::test]
async fn an_opening_that_is_dropped_or_takes_too_long_leaves_no_connection() {
    let (log, mut gone) = unbounded_channel();
    let cluster = Cluster::start(move |_| {
        let log = log.clone();
        let talk = move |line: &mut Line| log.send(line.read().is_err()).unwrap();
        Reply::Talk(Vec::new(), Arc::new(talk))
    });
    let client = cluster.client();
    let dropped = timeout(SHORT, open(&client, Shell::Sh)).await;
    assert!(dropped.is_err());
    assert!(next(&mut gone).await);

    let late = open(&hasty(&cluster), Shell::Sh).await.unwrap_err();
    let expected = Error::NoWebSocket(Box::new(Error::Timeout { sent: true }));
    assert_eq!(late, expected);
    assert!(next(&mut gone).await);
}

#[tokio::test]
async fn a_dropped_terminal_hangs_up() {
    let (log, mut gone) = unbounded_channel();
    let cluster = shells(V5, move |line| {
        while line.read().is_ok() {}
        log.send(()).unwrap();
    });
    let terminal = open(&cluster.client(), Shell::Sh).await.unwrap();
    drop(terminal);
    next(&mut gone).await;
}
