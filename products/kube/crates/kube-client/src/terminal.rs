use std::fmt;
use std::io;
use std::mem;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker, ready};

use bytes::{Buf, Bytes};
use futures::{SinkExt, StreamExt};
use reqwest::Upgraded;
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep, sleep_until};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as SocketError, Message};

use crate::client::Wire;
use crate::exec::{Dialect, Shell, Size};

const INPUT: u8 = 0;
const OUTPUT: u8 = 1;
const ERRORS: u8 = 2;
const RESULT: u8 = 3;
const WINDOW: u8 = 4;
const CLOSE: u8 = 255;

const FRAME_CAP: usize = 1 << 20;
const RESULT_CAP: usize = 64 << 10;
const INPUT_CAP: usize = 32 << 10;
const UNSENT_CAP: usize = 64 << 10;
const READ_AHEAD: usize = 32 << 10;
const FRAMES_AT_ONCE: usize = 64;

const SUCCESS: &str = "Success";
const EXIT_CODE: &str = "ExitCode";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    Exited(i32),
    NoShell,
    Refused { text: String },
    Silent,
    Broken,
    Lost,
}

pub struct Terminal(State);

enum State {
    Live(Box<Live>),
    Over(Ending),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Input {
    Open,
    Closing,
    Closed,
    Torn,
}

struct Live {
    wire: Arc<Wire>,
    socket: WebSocketStream<Upgraded>,
    dialect: Dialect,
    shell: Shell,
    output: Bytes,
    result: Vec<u8>,
    input: Input,
    size: Option<Size>,
    ping: bool,
    beat: Instant,
    answer_by: Option<Instant>,
    part_by: Option<Instant>,
    alarm: Pin<Box<Sleep>>,
    reader: Option<Waker>,
    writer: Option<Waker>,
}

#[derive(Deserialize)]
struct Told {
    status: String,
    message: Option<String>,
    details: Option<Details>,
}

#[derive(Deserialize)]
struct Details {
    causes: Option<Vec<Cause>>,
}

#[derive(Deserialize)]
struct Cause {
    reason: Option<String>,
    message: Option<String>,
}

impl fmt::Debug for Terminal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.ending() {
            Some(ending) => write!(f, "Terminal({ending:?})"),
            None => f.write_str("Terminal"),
        }
    }
}

impl Terminal {
    pub(crate) async fn on(
        wire: Arc<Wire>,
        socket: Upgraded,
        dialect: Dialect,
        shell: Shell,
        size: Size,
    ) -> Self {
        let config = WebSocketConfig::default()
            .read_buffer_size(READ_AHEAD)
            .write_buffer_size(0)
            .max_write_buffer_size(UNSENT_CAP)
            .max_message_size(Some(FRAME_CAP))
            .max_frame_size(Some(FRAME_CAP));
        let socket = WebSocketStream::from_raw_socket(socket, Role::Client, Some(config)).await;
        let beat = Instant::now() + wire.limits.ping;
        Self(State::Live(Box::new(Live {
            wire,
            socket,
            dialect,
            shell,
            output: Bytes::new(),
            result: Vec::new(),
            input: Input::Open,
            size: Some(size),
            ping: false,
            beat,
            answer_by: None,
            part_by: None,
            alarm: Box::pin(sleep_until(beat)),
            reader: None,
            writer: None,
        })))
    }

    pub fn resize(&mut self, size: Size) {
        if let State::Live(live) = &mut self.0 {
            live.size = Some(size);
            if let Some(reader) = live.reader.take() {
                reader.wake();
            }
        }
    }

    pub fn ending(&self) -> Option<&Ending> {
        match &self.0 {
            State::Live(_) => None,
            State::Over(ending) => Some(ending),
        }
    }
}

impl AsyncRead for Terminal {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let state = &mut self.get_mut().0;
        let State::Live(live) = state else {
            return Poll::Ready(Ok(()));
        };
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        match ready!(live.poll_output(cx)) {
            Ok(()) => {
                let taken = live.output.len().min(buf.remaining());
                buf.put_slice(&live.output.split_to(taken));
            }
            Err(ending) => {
                if let Some(writer) = live.writer.take() {
                    writer.wake();
                }
                *state = State::Over(ending);
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Terminal {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let State::Live(live) = &mut self.get_mut().0 else {
            return Poll::Ready(Err(gone()));
        };
        if live.input != Input::Open {
            return Poll::Ready(Err(gone()));
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        ready!(live.poll_sent(cx))?;
        let taken = buf.len().min(INPUT_CAP);
        live.send(framed(INPUT, &buf[..taken]))?;
        match live.poll_queued(cx) {
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(())) | Poll::Pending => Poll::Ready(Ok(taken)),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().0 {
            State::Live(live) => live.poll_sent(cx),
            State::Over(_) => Poll::Ready(Err(gone())),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let State::Live(live) = &mut self.get_mut().0 else {
            return Poll::Ready(Ok(()));
        };
        if live.input == Input::Open {
            live.input = Input::Closing;
        }
        live.poll_sent(cx)
    }
}

impl Live {
    fn poll_output(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Ending>> {
        for _ in 0..FRAMES_AT_ONCE {
            if !self.output.is_empty() {
                return Poll::Ready(Ok(()));
            }
            if self.part_by.is_some_and(|at| at <= Instant::now()) {
                return Poll::Ready(Err(self.finished()));
            }
            self.push(cx);
            match self.socket.poll_next_unpin(cx) {
                Poll::Ready(Some(Ok(message))) => self.hear(message)?,
                Poll::Ready(Some(Err(error))) => return Poll::Ready(Err(self.torn(&error))),
                Poll::Ready(None) => return Poll::Ready(Err(self.finished())),
                Poll::Pending => {
                    self.reader = Some(cx.waker().clone());
                    ready!(self.poll_alarm(cx))?;
                }
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    fn hear(&mut self, message: Message) -> Result<(), Ending> {
        self.answer_by = None;
        let mut bytes = match message {
            Message::Binary(bytes) => bytes,
            Message::Ping(_) | Message::Pong(_) => return Ok(()),
            Message::Close(_) => return Err(self.finished()),
            Message::Text(_) | Message::Frame(_) => return Err(Ending::Broken),
        };
        let Some(channel) = bytes.first().copied() else {
            return Ok(());
        };
        bytes.advance(1);
        match channel {
            OUTPUT | ERRORS => self.output = bytes,
            RESULT if !bytes.is_empty() => {
                if self.result.len() + bytes.len() > RESULT_CAP {
                    return Err(Ending::Broken);
                }
                self.result.extend_from_slice(&bytes);
                let part_by = Instant::now() + self.wire.limits.parting;
                self.part_by = self.part_by.or(Some(part_by));
            }
            _ => {}
        }
        Ok(())
    }

    fn poll_alarm(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Ending>> {
        let now = Instant::now();
        if self.answer_by.is_some_and(|at| at <= now) {
            return Poll::Ready(Err(Ending::Silent));
        }
        if self.beat <= now {
            self.beat = now + self.wire.limits.ping;
            self.ping = true;
            self.answer_by = self.answer_by.or(Some(now + self.wire.limits.pong));
            return Poll::Ready(Ok(()));
        }
        let next = [self.answer_by, self.part_by]
            .into_iter()
            .flatten()
            .fold(self.beat, Ord::min);
        if self.alarm.deadline() != next {
            self.alarm.as_mut().reset(next);
        }
        self.alarm.as_mut().poll(cx).map(Ok)
    }

    fn push(&mut self, cx: &mut Context<'_>) {
        let waker = self.writer.clone().unwrap_or_else(|| cx.waker().clone());
        if self
            .poll_queued(&mut Context::from_waker(&waker))
            .is_ready()
            && let Some(writer) = self.writer.take()
        {
            writer.wake();
        }
    }

    fn poll_sent(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let sent = self.poll_queued(cx);
        self.writer = sent.is_pending().then(|| cx.waker().clone());
        sent
    }

    fn poll_queued(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.input == Input::Torn {
            return Poll::Ready(Err(gone()));
        }
        loop {
            if ready!(self.socket.poll_flush_unpin(cx)).is_err() {
                self.input = Input::Torn;
                return Poll::Ready(Err(gone()));
            }
            match self.queued() {
                Some(message) => self.send(message)?,
                None => return Poll::Ready(Ok(())),
            }
        }
    }

    fn queued(&mut self) -> Option<Message> {
        if mem::take(&mut self.ping) {
            return Some(Message::Ping(Bytes::new()));
        }
        if let Some(size) = self.size.take() {
            let size = json!({ "Width": size.columns(), "Height": size.rows() }).to_string();
            return Some(framed(WINDOW, size.as_bytes()));
        }
        if self.input != Input::Closing {
            return None;
        }
        self.input = Input::Closed;
        (self.dialect == Dialect::V5).then(|| framed(CLOSE, &[INPUT]))
    }

    fn send(&mut self, message: Message) -> io::Result<()> {
        if self.socket.start_send_unpin(message).is_err() {
            self.input = Input::Torn;
            return Err(gone());
        }
        Ok(())
    }

    fn torn(&self, error: &SocketError) -> Ending {
        match error {
            SocketError::Io(_)
            | SocketError::ConnectionClosed
            | SocketError::AlreadyClosed
            | SocketError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => self.finished(),
            _ => Ending::Broken,
        }
    }

    fn finished(&self) -> Ending {
        if self.result.is_empty() {
            Ending::Lost
        } else {
            ending(&self.result, self.shell, |text| self.wire.say(text))
        }
    }
}

fn ending(result: &[u8], shell: Shell, say: impl Fn(&str) -> String) -> Ending {
    let Ok(told) = serde_json::from_slice::<Told>(result) else {
        return Ending::Broken;
    };
    if told.status == SUCCESS {
        return Ending::Exited(0);
    }
    let code: Option<i32> = told
        .details
        .and_then(|details| details.causes)
        .unwrap_or_default()
        .into_iter()
        .find(|cause| cause.reason.as_deref() == Some(EXIT_CODE))
        .and_then(|cause| cause.message?.parse().ok());
    let text = told.message.unwrap_or_default();
    match code {
        Some(code) => Ending::Exited(code),
        None if shell.is_missing(&text) => Ending::NoShell,
        None => Ending::Refused { text: say(&text) },
    }
}

fn framed(channel: u8, bytes: &[u8]) -> Message {
    let mut frame = Vec::with_capacity(1 + bytes.len());
    frame.push(channel);
    frame.extend_from_slice(bytes);
    Message::Binary(frame.into())
}

fn gone() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "the terminal takes no more input",
    )
}
