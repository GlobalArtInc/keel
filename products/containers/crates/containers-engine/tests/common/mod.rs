use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use keel_containers_engine::{Engine, Error, Timeouts};
use serde_json::{Value, json};
use tempfile::TempDir;

pub const QUICK: Timeouts = Timeouts::new(Duration::from_secs(5), Duration::from_secs(5));
pub const ID: &str = "4f1c0a9be1a3d1e6f2a4b5c6d7e8f90112233445566778899aabbccddeeff001";

pub enum Reply {
    Pieces(Vec<Vec<u8>>),
    Silence(Vec<u8>),
    Echo(Vec<u8>),
    Endless(Vec<u8>, Vec<u8>),
}

pub struct Fake {
    _directory: TempDir,
    pub socket: PathBuf,
    requests: Receiver<String>,
}

impl Fake {
    pub fn new(replies: Vec<Reply>) -> Self {
        let directory = tempfile::tempdir().expect("a directory");
        let socket = directory.path().join("engine.sock");
        let listener = UnixListener::bind(&socket).expect("a socket");
        let (seen, requests) = channel();
        thread::spawn(move || {
            for reply in replies {
                let (mut stream, _) = listener.accept().expect("a connection");
                let request = request(&mut stream);
                if seen.send(request).is_err() {
                    return;
                }
                answer(stream, reply);
            }
        });
        Self {
            _directory: directory,
            socket,
            requests,
        }
    }

    pub fn docker(mut replies: Vec<Reply>) -> (Self, Engine) {
        replies.splice(
            0..0,
            [
                raw("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK"),
                version("Engine", "29.0.1", "1.52"),
            ],
        );
        Self::connected(replies)
    }

    pub fn podman(mut replies: Vec<Reply>) -> (Self, Engine) {
        replies.splice(
            0..0,
            [
                raw("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK"),
                version("Podman Engine", "5.4.2", "1.41"),
            ],
        );
        Self::connected(replies)
    }

    fn connected(replies: Vec<Reply>) -> (Self, Engine) {
        let fake = Self::new(replies);
        let engine = Engine::connect(&fake.socket, QUICK).expect("an engine");
        assert!(fake.request().starts_with("GET /_ping HTTP/1.1\r\n"));
        assert!(fake.request().starts_with("GET /version HTTP/1.1\r\n"));
        (fake, engine)
    }

    pub fn request(&self) -> String {
        self.requests
            .recv_timeout(Duration::from_secs(5))
            .expect("a request")
    }
}

fn request(stream: &mut UnixStream) -> String {
    let mut seen = Vec::new();
    let mut byte = [0];
    while !seen.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).expect("the head");
        seen.extend(byte);
    }
    let head = String::from_utf8(seen).expect("a text head");
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))
        .map_or(0, |length| length.parse().expect("a length"));
    let mut body = vec![0; length];
    stream.read_exact(&mut body).expect("the body");
    head + &String::from_utf8(body).expect("a text body")
}

fn answer(mut stream: UnixStream, reply: Reply) {
    match reply {
        Reply::Pieces(pieces) => {
            for piece in pieces {
                if stream.write_all(&piece).is_err() {
                    return;
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
        Reply::Silence(start) => {
            stream.write_all(&start).expect("the start");
            let mut rest = Vec::new();
            stream.read_to_end(&mut rest).ok();
        }
        Reply::Endless(start, piece) => {
            stream.write_all(&start).expect("the start");
            while stream.write_all(&piece).is_ok() {}
        }
        Reply::Echo(start) => {
            stream.write_all(&start).expect("the head");
            let mut bytes = [0; 256];
            while let Ok(read @ 1..) = stream.read(&mut bytes) {
                stream.write_all(&bytes[..read]).expect("the echo");
            }
        }
    }
}

pub fn raw(text: impl AsRef<[u8]>) -> Reply {
    Reply::Pieces(vec![text.as_ref().to_vec()])
}

pub fn sized(status: &str, body: &Value) -> Reply {
    let body = body.to_string();
    raw(format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    ))
}

pub fn version(component: &str, version: &str, api: &str) -> Reply {
    sized(
        "200 OK",
        &json!({
            "Version": version,
            "ApiVersion": api,
            "MinAPIVersion": "1.24",
            "Components": [{ "Name": component, "Version": version }],
        }),
    )
}

pub fn container(tty: bool) -> Reply {
    sized(
        "200 OK",
        &json!({
            "Id": ID,
            "Name": "/web",
            "Image": "sha256:00",
            "Created": "2026-12-25T10:00:00Z",
            "State": {
                "Status": "running", "Running": true, "Pid": 7, "ExitCode": 0,
                "StartedAt": "2026-12-25T10:00:00Z", "FinishedAt": "0001-01-01T00:00:00Z",
            },
            "Config": { "Image": "nginx", "Tty": tty, "Env": ["TOKEN=hunter2"] },
        }),
    )
}

pub fn chunk(bytes: &[u8]) -> Vec<u8> {
    let mut chunk = format!("{:x}\r\n", bytes.len()).into_bytes();
    chunk.extend(bytes);
    chunk.extend(b"\r\n");
    chunk
}

pub fn chunked(pieces: &[&[u8]], finished: bool) -> Reply {
    let mut all = vec![b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec()];
    all.extend(pieces.iter().map(|piece| chunk(piece)));
    if finished {
        all.push(b"0\r\n\r\n".to_vec());
    }
    Reply::Pieces(all)
}

pub fn cut_short() -> Error {
    Error::Broken {
        sent: true,
        reason: "the answer was cut short",
    }
}
