use std::fmt;

use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::{Error as SocketError, Message};

use crate::http::{Answer, HOST, READ_TIMEOUT, parse};

pub const PIPE_PROTOCOL: &str = "keel.pipe.1";

const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
const NO_STATUS: u16 = 1005;

trait Transport: AsyncRead + AsyncWrite + Unpin + Send {}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Transport for S {}

pub struct TestPipe {
    socket: WebSocketStream<Box<dyn Transport>>,
    protocol: Option<String>,
    accept: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PipeFrame {
    Bytes(Vec<u8>),
    Closed { code: u16, reason: String },
    Gone,
}

impl fmt::Debug for TestPipe {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TestPipe")
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

impl TestPipe {
    pub async fn connect_over<S>(
        stream: S,
        path: &str,
        headers: &[(&str, &str)],
    ) -> Result<Self, Answer>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        within("the handshake", handshake(Box::new(stream), path, headers)).await
    }

    pub(crate) async fn upgraded<S>(
        stream: S,
        protocol: Option<String>,
        accept: Option<String>,
    ) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        Self::speaking(Box::new(stream), Vec::new(), protocol, accept).await
    }

    async fn speaking(
        stream: Box<dyn Transport>,
        heard: Vec<u8>,
        protocol: Option<String>,
        accept: Option<String>,
    ) -> Self {
        let socket = WebSocketStream::from_partially_read(stream, heard, Role::Client, None).await;
        Self {
            socket,
            protocol,
            accept,
        }
    }

    pub fn protocol(&self) -> Option<&str> {
        self.protocol.as_deref()
    }

    pub fn accept(&self) -> Option<&str> {
        self.accept.as_deref()
    }

    pub async fn send(&mut self, bytes: &[u8]) {
        self.push(Message::binary(bytes.to_vec())).await;
    }

    pub async fn send_text(&mut self, text: &str) {
        self.push(Message::text(text.to_owned())).await;
    }

    pub async fn next(&mut self) -> PipeFrame {
        within("a frame", self.read()).await
    }

    pub async fn close(mut self) {
        within("closing", async {
            tolerate_gone(SinkExt::close(&mut self.socket).await);
            while let Some(message) = self.socket.next().await {
                tolerate_gone(message.map(drop));
            }
        })
        .await;
    }

    async fn push(&mut self, message: Message) {
        if let Err(error) = within("sending a frame", self.socket.send(message)).await {
            panic!("sending a frame failed: {error}");
        }
    }

    async fn read(&mut self) -> PipeFrame {
        loop {
            match self.socket.next().await {
                Some(Ok(Message::Binary(bytes))) => return PipeFrame::Bytes(bytes.into()),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(frame))) => {
                    tolerate_gone(self.socket.flush().await);
                    let (code, reason) = frame.map_or((NO_STATUS, String::new()), |frame| {
                        (frame.code.into(), frame.reason.as_str().to_owned())
                    });
                    return PipeFrame::Closed { code, reason };
                }
                Some(Ok(other)) => panic!("the server sent an unexpected message: {other:?}"),
                Some(Err(error)) => {
                    tolerate_gone(Err(error));
                    return PipeFrame::Gone;
                }
                None => return PipeFrame::Gone,
            }
        }
    }
}

pub(crate) async fn within<T>(what: &str, wait: impl Future<Output = T>) -> T {
    match tokio::time::timeout(READ_TIMEOUT, wait).await {
        Ok(value) => value,
        Err(_) => panic!("{what} did not finish within {READ_TIMEOUT:?}"),
    }
}

fn tolerate_gone(outcome: Result<(), SocketError>) {
    match outcome {
        Ok(())
        | Err(
            SocketError::Io(_)
            | SocketError::ConnectionClosed
            | SocketError::AlreadyClosed
            | SocketError::Protocol(ProtocolError::ResetWithoutClosingHandshake),
        ) => {}
        Err(error) => panic!("the WebSocket connection failed: {error}"),
    }
}

async fn handshake(
    mut stream: Box<dyn Transport>,
    path: &str,
    headers: &[(&str, &str)],
) -> Result<TestPipe, Answer> {
    let host = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("host"))
        .map_or(HOST, |(_, value)| *value);
    let mut request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {KEY}\r\n"
    );
    for (name, value) in headers
        .iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("host"))
    {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    if let Err(error) = stream.write_all(request.as_bytes()).await {
        panic!("the handshake of {path} could not be sent: {error}");
    }

    let mut raw = Vec::new();
    let body_start = loop {
        if let Some(end) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            break end + 4;
        }
        read_more(&mut stream, &mut raw, path).await;
    };
    let mut answer = match parse(&raw[..body_start]) {
        Ok(answer) => answer,
        Err(reason) => panic!("the answer to {path} is not HTTP: {reason}"),
    };

    if answer.status != 101 {
        let Some(length) = answer
            .header("content-length")
            .and_then(|value| value.parse::<usize>().ok())
        else {
            panic!("the refusal of {path} has no Content-Length: {answer:?}");
        };
        while raw.len() < body_start + length {
            read_more(&mut stream, &mut raw, path).await;
        }
        answer.body = String::from_utf8_lossy(&raw[body_start..body_start + length]).into_owned();
        return Err(answer);
    }

    let accepts: Vec<&str> = answer
        .headers
        .iter()
        .filter(|(name, _)| name == "sec-websocket-accept")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(
        accepts,
        [ACCEPT],
        "the server accepted {path} with a wrong key"
    );
    let protocol = answer.header("sec-websocket-protocol").map(str::to_owned);
    let accept = Some(ACCEPT.to_owned());
    let rest = raw.split_off(body_start);
    Ok(TestPipe::speaking(stream, rest, protocol, accept).await)
}

async fn read_more(stream: &mut Box<dyn Transport>, raw: &mut Vec<u8>, path: &str) {
    match stream.read_buf(raw).await {
        Ok(0) => panic!("the connection closed in the middle of the answer to {path}"),
        Ok(_) => {}
        Err(error) => panic!("reading the answer to {path} failed: {error}"),
    }
}
