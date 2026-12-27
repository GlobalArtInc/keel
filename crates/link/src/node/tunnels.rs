use std::future::{Future, pending};
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures::future::try_join;
use http::StatusCode;
use serde::Deserialize;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
    split,
};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, oneshot, watch};
use tokio::time::{sleep, timeout};

use super::agent::{Agent, AgentWire, Answer};
use crate::channel::{Channel, OtherSide};
use crate::http2::{AGENT, AGENT_STREAM, CALLS, Offer, SESSION, STREAMS, Tasks};

const CHUNK: usize = 8 * 1024;
const PLACE: Duration = Duration::from_secs(1);
const LAST_BYTES: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Door {
    Shut,
    Open,
    Closed,
}

pub(super) struct Tunnels {
    agent: Arc<dyn Agent>,
    patience: Duration,
    tasks: Tasks,
    door: watch::Receiver<Door>,
    session: Mutex<Option<oneshot::Sender<Channel>>>,
    calls: Arc<Semaphore>,
    streams: Arc<Semaphore>,
}

#[derive(Clone, Copy)]
enum Kind {
    Call,
    Stream,
}

#[derive(Deserialize)]
struct Verdict {
    ok: bool,
}

impl Tunnels {
    pub(super) fn new(
        agent: Arc<dyn Agent>,
        patience: Duration,
        tasks: Tasks,
        door: watch::Receiver<Door>,
        session: oneshot::Sender<Channel>,
    ) -> Self {
        Self {
            agent,
            patience,
            tasks,
            door,
            session: Mutex::new(Some(session)),
            calls: Arc::new(Semaphore::new(CALLS)),
            streams: Arc::new(Semaphore::new(STREAMS)),
        }
    }

    pub(super) fn take(self: &Arc<Self>, offer: Offer) {
        let kind = match offer.kind() {
            Some(SESSION) => return self.begin(offer),
            Some(AGENT) => Kind::Call,
            Some(AGENT_STREAM) => Kind::Stream,
            _ => return offer.refuse(StatusCode::NOT_FOUND),
        };
        let tunnels = self.clone();
        self.tasks
            .spawn(async move { tunnels.open(kind, offer).await });
    }

    fn begin(&self, offer: Offer) {
        let session = self
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(session) = session else {
            return offer.refuse(StatusCode::TOO_MANY_REQUESTS);
        };
        match offer.accept() {
            Ok(channel) => drop(session.send(channel)),
            Err(error) => tracing::debug!(%error, "the session was given up before it began"),
        }
    }

    async fn is_let_in(&self) -> bool {
        let mut door = self.door.clone();
        let decided = door.wait_for(|door| *door != Door::Shut).await;
        decided.is_ok_and(|door| *door == Door::Open)
    }

    async fn enter(
        &self,
        kind: Kind,
    ) -> Result<(OwnedSemaphorePermit, Box<dyn AgentWire>), StatusCode> {
        if !self.is_let_in().await {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        let places = match kind {
            Kind::Call => &self.calls,
            Kind::Stream => &self.streams,
        };
        let Ok(Ok(place)) = timeout(PLACE, places.clone().acquire_owned()).await else {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        };
        let agent = timeout(self.patience, self.agent.connect())
            .await
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
            .map_err(|error| {
                tracing::debug!(%error, "the agent takes no connection");
                StatusCode::SERVICE_UNAVAILABLE
            })?;
        Ok((place, agent))
    }

    async fn open(&self, kind: Kind, mut offer: Offer) {
        let entered = tokio::select! {
            biased;
            () = offer.given_up() => return,
            entered = self.enter(kind) => entered,
        };
        let (_place, agent) = match entered {
            Ok(entered) => entered,
            Err(refused) => return offer.refuse(refused),
        };
        let carried = match offer.accept() {
            Ok(channel) => carry(kind, channel, agent).await,
            Err(error) => Err(io::Error::other(error)),
        };
        if let Err(error) = carried {
            tracing::debug!(%error, "a tunnel to the agent broke");
        }
    }
}

async fn carry(kind: Kind, channel: Channel, agent: Box<dyn AgentWire>) -> io::Result<()> {
    let panel = channel.other_side();
    let (from_panel, mut to_panel) = split(channel);
    let mut from_panel = BufReader::with_capacity(CHUNK, from_panel);
    let carried = match kind {
        Kind::Call => call(&panel, &mut from_panel, &mut to_panel, agent).await,
        Kind::Stream => stream(&panel, &mut from_panel, &mut to_panel, agent).await,
    };
    if carried.is_err() {
        from_panel.into_inner().unsplit(to_panel).break_off();
    }
    carried
}

async fn call(
    panel: &OtherSide,
    from_panel: impl AsyncRead + Unpin,
    to_panel: impl AsyncWrite + Unpin,
    agent: Box<dyn AgentWire>,
) -> io::Result<()> {
    let (from_agent, to_agent) = split(agent);
    let refused = async {
        there(from_panel, to_agent, pending::<()>).await?;
        sleep(LAST_BYTES).await;
        Err::<(), io::Error>(io::ErrorKind::TimedOut.into())
    };
    tokio::select! {
        biased;
        error = panel.over() => Err(error),
        answered = back(from_agent, to_panel) => answered,
        refused = refused => refused,
    }
}

async fn stream(
    panel: &OtherSide,
    mut from_panel: impl AsyncBufRead + Unpin,
    mut to_panel: impl AsyncWrite + Unpin,
    mut agent: Box<dyn AgentWire>,
) -> io::Result<()> {
    let takes_nothing = Notify::new();
    let (ended, product_ended) = watch::channel(false);
    let carried = async {
        let taken = request(&mut from_panel, &mut agent).await?;
        if !taken {
            takes_nothing.notify_one();
        }
        let Answer { line, stream } = agent.answer().await?;
        let verdict: Verdict = serde_json::from_slice(&line)
            .map_err(|_| wrong("the answer of the agent cannot be read"))?;
        let stream = match (verdict.ok, stream) {
            (true, Some(stream)) if taken => stream,
            (true, Some(_)) => return Err(wrong("the agent did not take the whole request")),
            (true, None) => return Err(wrong("the agent opened a stream without a descriptor")),
            (false, _) => {
                to_panel.write_all(&line).await?;
                return to_panel.shutdown().await;
            }
        };
        to_panel.write_all(&line).await?;
        let (from_product, to_product) = split(stream);
        let there = async {
            there(from_panel, to_product, || silence(product_ended.clone())).await?;
            takes_nothing.notify_one();
            Ok::<_, io::Error>(())
        };
        let back = async {
            back(from_product, to_panel).await?;
            ended.send_replace(true);
            Ok::<_, io::Error>(())
        };
        try_join(there, back).await.map(|_| ())
    };
    let late = async {
        tokio::select! {
            _ = panel.over() => {}
            () = takes_nothing.notified() => {}
        }
        sleep(LAST_BYTES).await;
    };
    tokio::select! {
        biased;
        error = panel.broken() => Err(error),
        carried = carried => carried,
        () = late => Err(io::ErrorKind::TimedOut.into()),
    }
}

async fn request(
    from_panel: &mut (impl AsyncBufRead + Unpin),
    agent: &mut (impl AsyncWrite + Unpin),
) -> io::Result<bool> {
    loop {
        let chunk = from_panel.fill_buf().await?;
        if chunk.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let end = chunk.iter().position(|byte| *byte == b'\n');
        let line = end.map_or(chunk.len(), |end| end + 1);
        let taken = takes(agent, &chunk[..line]).await;
        from_panel.consume(line);
        if !taken || end.is_some() {
            return Ok(taken);
        }
    }
}

async fn silence(mut ended: watch::Receiver<bool>) {
    let _ = ended.wait_for(|ended| *ended).await;
    sleep(LAST_BYTES).await;
}

async fn there<F: Future<Output = ()>>(
    mut from_panel: impl AsyncRead + Unpin,
    mut to_agent: impl AsyncWrite + Unpin,
    silence: impl Fn() -> F,
) -> io::Result<()> {
    let mut chunk = [0; CHUNK];
    loop {
        let read = tokio::select! {
            biased;
            read = from_panel.read(&mut chunk) => read?,
            () = silence() => return Err(io::ErrorKind::TimedOut.into()),
        };
        if !takes(&mut to_agent, &chunk[..read]).await || read == 0 {
            return Ok(());
        }
    }
}

async fn back(
    mut from_agent: impl AsyncRead + Unpin,
    mut to_panel: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let mut chunk = [0; CHUNK];
    loop {
        let read = match from_agent.read(&mut chunk).await {
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => 0,
            read => read?,
        };
        if !takes(&mut to_panel, &chunk[..read]).await || read == 0 {
            return Ok(());
        }
    }
}

async fn takes(side: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> bool {
    let taken = if bytes.is_empty() {
        side.shutdown().await
    } else {
        side.write_all(bytes).await
    };
    if let Err(error) = &taken {
        tracing::debug!(%error, "one side of a tunnel takes nothing more");
    }
    taken.is_ok()
}

fn wrong(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}
