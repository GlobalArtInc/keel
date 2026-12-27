use std::ops::RangeInclusive;
use std::sync::Arc;

use reqwest::header::{
    CONNECTION, HeaderMap, HeaderName, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY,
    SEC_WEBSOCKET_PROTOCOL, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use reqwest::{Method, StatusCode, Upgraded};
use serde::Deserialize;
use tokio::time::{Instant, timeout_at};
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;

use crate::address::{Name, Namespace, Path};
use crate::client::{ANY, Call, Client, Wire};
use crate::error::{Error, refused};
use crate::terminal::Terminal;
use crate::workloads::PODS;

const VERB: &str = "create";
const V5: &str = "v5.channel.k8s.io";
const V4: &str = "v4.channel.k8s.io";
const OFFERED: &str = "v5.channel.k8s.io, v4.channel.k8s.io";
const SIDE: RangeInclusive<u16> = 1..=500;
const STATUS: &str = "Status";
const PLAIN_REQUEST: &str = "Upgrade request required";
const ABSENT: [&str; 2] = ["executable file", "no such file or directory"];

const AUTO: [&str; 3] = [
    "/bin/sh",
    "-c",
    "export TERM=xterm-256color; command -v bash >/dev/null 2>&1 && exec bash; exec /bin/sh",
];
const SH: [&str; 3] = ["/bin/sh", "-c", "export TERM=xterm-256color; exec /bin/sh"];
const BASH: [&str; 3] = ["bash", "-c", "export TERM=xterm-256color; exec bash"];
const ASH: [&str; 3] = ["ash", "-c", "export TERM=xterm-256color; exec ash"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    Auto,
    Sh,
    Bash,
    Ash,
}

impl Shell {
    fn command(self) -> [&'static str; 3] {
        match self {
            Self::Auto => AUTO,
            Self::Sh => SH,
            Self::Bash => BASH,
            Self::Ash => ASH,
        }
    }

    pub(crate) fn is_missing(self, text: &str) -> bool {
        let [program, ..] = self.command();
        text.contains(program) && ABSENT.iter().any(|words| text.contains(words))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    columns: u16,
    rows: u16,
}

impl Size {
    pub fn new(columns: u16, rows: u16) -> Result<Self, Error> {
        if SIDE.contains(&columns) && SIDE.contains(&rows) {
            Ok(Self { columns, rows })
        } else {
            Err(Error::invalid(
                "size",
                "a window has from 1 to 500 columns and rows",
            ))
        }
    }

    pub fn columns(self) -> u16 {
        self.columns
    }

    pub fn rows(self) -> u16 {
        self.rows
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dialect {
    V5,
    V4,
}

#[derive(Deserialize)]
struct Sort {
    kind: String,
}

impl Client {
    pub async fn exec(
        &self,
        namespace: &Namespace,
        pod: &Name,
        container: &Name,
        shell: Shell,
        size: Size,
    ) -> Result<Terminal, Error> {
        let mut path = Path::of(PODS, Some(namespace))
            .name(pod)
            .part("exec")
            .query("container", container.as_str());
        for word in shell.command() {
            path = path.query("command", word);
        }
        for stream in ["stdin", "stdout", "tty"] {
            path = path.query(stream, "true");
        }
        let (socket, dialect) = self.wire.upgraded(path).await?;
        Ok(Terminal::on(Arc::clone(&self.wire), socket, dialect, shell, size).await)
    }
}

impl Wire {
    async fn upgraded(&self, path: Path) -> Result<(Upgraded, Dialect), Error> {
        let until = Instant::now() + self.limits.open;
        let key = generate_key();
        let asked = path.asked(VERB);
        let call = Call::new(Method::GET, VERB, path)
            .accept(ANY)
            .headers(offer(&key)?);
        let response = self.sent(call, until).await.map_err(unpassed)?;
        let status = response.status();
        if status.is_success() {
            return Err(unpassed(Error::Broken {
                status: Some(status.as_u16()),
                text: "the cluster answered as if no WebSocket was asked for".to_owned(),
            }));
        }
        if status != StatusCode::SWITCHING_PROTOCOLS {
            let body = self.refusal(response, until).await;
            let error = refused(status, &body, asked, |text| self.say(text));
            return Err(if is_about_the_container(&error, &body) {
                error
            } else {
                unpassed(error)
            });
        }
        let dialect = agreed(response.headers(), &key).map_err(unpassed)?;
        let socket = timeout_at(until, response.upgrade())
            .await
            .map_err(|_| unpassed(Error::Timeout { sent: true }))?
            .map_err(|error| unpassed(self.torn(&error)))?;
        Ok((socket, dialect))
    }
}

fn offer(key: &str) -> Result<HeaderMap, Error> {
    let key = HeaderValue::from_str(key)
        .map_err(|_| Error::invalid("key", "the key of the WebSocket cannot be sent"))?;
    Ok(HeaderMap::from_iter([
        (CONNECTION, HeaderValue::from_static("Upgrade")),
        (UPGRADE, HeaderValue::from_static("websocket")),
        (SEC_WEBSOCKET_VERSION, HeaderValue::from_static("13")),
        (SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(OFFERED)),
        (SEC_WEBSOCKET_KEY, key),
    ]))
}

fn agreed(headers: &HeaderMap, key: &str) -> Result<Dialect, Error> {
    let told = |name: HeaderName| headers.get(name).and_then(|value| value.to_str().ok());
    let expected = derive_accept_key(key.as_bytes());
    if told(SEC_WEBSOCKET_ACCEPT) != Some(expected.as_str()) {
        return Err(Error::broken(
            "the answer does not belong to the WebSocket that was asked for",
        ));
    }
    match told(SEC_WEBSOCKET_PROTOCOL) {
        Some(V5) => Ok(Dialect::V5),
        Some(V4) => Ok(Dialect::V4),
        _ => Err(Error::broken(
            "the cluster did not choose one of the offered protocols",
        )),
    }
}

fn unpassed(error: Error) -> Error {
    match error {
        Error::Certificate(_)
        | Error::Unauthorized { .. }
        | Error::Forbidden { .. }
        | Error::NotFound { .. }
        | Error::Invalid { status: None, .. } => error,
        error => Error::NoWebSocket(Box::new(error)),
    }
}

fn is_about_the_container(error: &Error, body: &[u8]) -> bool {
    match error {
        Error::Invalid {
            status: Some(400),
            text,
            ..
        } => {
            !text.contains(PLAIN_REQUEST)
                && serde_json::from_slice::<Sort>(body).is_ok_and(|sort| sort.kind == STATUS)
        }
        _ => false,
    }
}
