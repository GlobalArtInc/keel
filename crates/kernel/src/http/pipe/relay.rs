use std::io;
use std::pin::pin;
use std::time::Duration;

use axum::BoxError;
use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures::stream::{SplitSink, SplitStream};
use futures::{SinkExt, StreamExt};
use keel_sdk::ByteStream;
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep, timeout};
use tokio_tungstenite::tungstenite;
use tokio_tungstenite::tungstenite::error::ProtocolError;

use super::tickets::Journey;
use super::warrant::Warrant;
use super::{PipeOptions, Reason};
use crate::http::events::draining;

const CHUNK: usize = 32 * 1024;
const PARTING: Duration = Duration::from_secs(2);

type Outgoing = SplitSink<WebSocket, Message>;
type Incoming = SplitStream<WebSocket>;

pub(super) struct End {
    pub(super) reason: Reason,
    cause: Option<BoxError>,
}

impl End {
    fn of(reason: Reason) -> Self {
        Self {
            reason,
            cause: None,
        }
    }

    pub(super) fn by(reason: Reason, cause: impl Into<BoxError>) -> Self {
        Self {
            reason,
            cause: Some(cause.into()),
        }
    }
}

pub(super) async fn run(
    socket: WebSocket,
    stream: ByteStream,
    journey: Journey,
    warrant: Warrant,
    mut drained: watch::Receiver<bool>,
    options: PipeOptions,
) {
    let (mut outgoing, mut incoming) = socket.split();
    let (mut reader, mut writer) = tokio::io::split(stream);
    let exchanged = exchange(
        &mut reader,
        &mut writer,
        &mut outgoing,
        &mut incoming,
        &journey,
        &options,
    );
    let end = tokio::select! {
        end = exchanged => end,
        end = warrant.runs_out(journey.passage(), options.recheck) => end,
        () = sleep(options.lifetime) => End::of(Reason::Limit),
        () = draining(&mut drained) => End::of(Reason::Draining),
    };
    journey.ends(end.reason);
    note(&journey, &end);
    let parting = part(&mut outgoing, &mut incoming, end.reason);
    let parted = timeout(PARTING, parting).await;
    let shut = timeout(PARTING, writer.shutdown()).await;
    tracing::debug!(
        request_id = journey.passage().request_id(),
        function = journey.passage().function(),
        parted = matches!(parted, Ok(Ok(()))),
        shut = matches!(shut, Ok(Ok(()))),
        "a byte stream is closed"
    );
    drop(writer);
    drop(reader);
    drop(journey);
}

async fn exchange(
    reader: &mut ReadHalf<ByteStream>,
    writer: &mut WriteHalf<ByteStream>,
    outgoing: &mut Outgoing,
    incoming: &mut Incoming,
    journey: &Journey,
    options: &PipeOptions,
) -> End {
    let mut down = pin!(down(reader, outgoing, journey, options.ping));
    let deaf = tokio::select! {
        end = &mut down => return end,
        end = up(incoming, writer, journey, options.silence) => match end {
            Ok(end) => return end,
            Err(error) => error,
        },
    };
    tracing::debug!(
        request_id = journey.passage().request_id(),
        function = journey.passage().function(),
        error = %deaf,
        "a byte stream takes no more input"
    );
    let last = tokio::select! {
        end = &mut down => Some(end),
        end = ignore(incoming, options.silence) => Some(end),
        () = sleep(PARTING) => None,
    };
    last.filter(|end| end.reason != Reason::Failed)
        .unwrap_or_else(|| End::by(Reason::Failed, deaf))
}

async fn down(
    reader: &mut ReadHalf<ByteStream>,
    outgoing: &mut Outgoing,
    journey: &Journey,
    ping: Duration,
) -> End {
    let mut buffer = vec![0; CHUNK];
    let mut beat = interval_at(Instant::now() + ping, ping);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let (message, read) = tokio::select! {
            read = reader.read(&mut buffer) => match read {
                Ok(0) => return End::of(Reason::Done),
                Ok(read) => (Message::Binary(Bytes::copy_from_slice(&buffer[..read])), read),
                Err(error) => return End::by(Reason::Failed, error),
            },
            _ = beat.tick() => (Message::Ping(Bytes::new()), 0),
        };
        if let Err(error) = outgoing.send(message).await {
            return End::by(Reason::Left, error);
        }
        journey.sent(read);
    }
}

async fn up(
    incoming: &mut Incoming,
    writer: &mut WriteHalf<ByteStream>,
    journey: &Journey,
    silence: Duration,
) -> io::Result<End> {
    loop {
        let bytes = match hear(incoming, silence).await {
            Ok(bytes) => bytes,
            Err(end) => return Ok(end),
        };
        writer.write_all(&bytes).await?;
        writer.flush().await?;
        journey.received(bytes.len());
    }
}

async fn ignore(incoming: &mut Incoming, silence: Duration) -> End {
    loop {
        if let Err(end) = hear(incoming, silence).await {
            return end;
        }
    }
}

async fn hear(incoming: &mut Incoming, silence: Duration) -> Result<Bytes, End> {
    loop {
        let Ok(message) = timeout(silence, incoming.next()).await else {
            return Err(End::of(Reason::Silent));
        };
        return match message {
            Some(Ok(Message::Binary(bytes))) => Ok(bytes),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            Some(Ok(Message::Text(_))) => Err(End::of(Reason::Misused)),
            Some(Ok(Message::Close(_))) | None => Err(End::of(Reason::Left)),
            Some(Err(error)) => Err(broken(error.into_inner())),
        };
    }
}

fn broken(cause: BoxError) -> End {
    let reason = match cause.downcast_ref::<tungstenite::Error>() {
        Some(tungstenite::Error::Protocol(ProtocolError::ResetWithoutClosingHandshake)) => {
            Reason::Left
        }
        Some(
            tungstenite::Error::Capacity(_)
            | tungstenite::Error::Protocol(_)
            | tungstenite::Error::Utf8(_),
        ) => Reason::Misused,
        _ => Reason::Left,
    };
    End::by(reason, cause)
}

async fn part(
    outgoing: &mut Outgoing,
    incoming: &mut Incoming,
    reason: Reason,
) -> Result<(), axum::Error> {
    if let Some(code) = reason.code() {
        let frame = CloseFrame {
            code,
            reason: reason.word().into(),
        };
        outgoing.send(Message::Close(Some(frame))).await?;
    }
    while let Some(Ok(_)) = incoming.next().await {}
    Ok(())
}

fn note(journey: &Journey, end: &End) {
    let request_id = journey.passage().request_id();
    let function = journey.passage().function();
    let reason = end.reason.word();
    let cause = end.cause.as_ref().map(tracing::field::display);
    if end.reason == Reason::Failed {
        tracing::warn!(request_id, function, reason, cause, "a byte stream failed");
    } else {
        tracing::debug!(request_id, function, reason, cause, "a byte stream ended");
    }
}
