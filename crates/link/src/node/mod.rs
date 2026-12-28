mod address;
pub(crate) mod agent;
mod enrol;
mod session;
#[cfg(test)]
mod tests;
mod tunnels;

use std::future::Future;
use std::io;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::future::maybe_done;
use serde_json::Value;
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::{Instant, sleep, timeout};

pub use self::address::{Address, Dial, Unreachable, Wire};
pub use self::agent::{Agent, AgentSocket, AgentWire, Answer};
pub use self::enrol::{EnrolError, apply};

use crate::message::{Hidden, Refusal};
use crate::pki::NodeKey;
use crate::tls::{NodeTls, Now};

const LONGEST_PAUSE: Duration = Duration::from_secs(30);
const REFUSED_PAUSE: Duration = Duration::from_secs(60);
const REVOKED_PAUSE: Duration = Duration::from_secs(60 * 60);
const SETTLED: Duration = Duration::from_secs(60);
const SPREAD: f64 = 0.3;
const STOPPED: &str = "the service stopped";

#[async_trait]
pub trait NodeSide: Send + Sync + 'static {
    async fn facts(&self) -> Option<Value>;
    async fn seen(&self, recorded_at: i64, term: i64) -> bool;
    async fn refused(&self, reason: Refusal);
    fn keep(&self, change: Change) -> io::Result<()>;
    fn linked(&self, _state: &Linked) {}
    fn settles(&self) -> Option<Change> {
        None
    }
}

#[derive(Clone, Debug)]
pub enum Change {
    Session { number: i64, proof: Hidden },
    Term(i64),
    Renewing(Hidden),
    Renewed(Hidden),
    Switched,
    Reverted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Linked {
    On,
    Off(String),
}

pub struct Credentials {
    pub current: NodeTls,
    pub next: Option<Next>,
}

pub enum Next {
    Key(Box<NodeKey>),
    Ready(NodeTls),
}

#[derive(Clone)]
pub struct Config {
    pub panel: Address,
    pub agent: Arc<dyn Agent>,
    pub service: String,
    pub boot: String,
    pub run: String,
    pub term: i64,
    pub session: i64,
    pub proof: Option<Hidden>,
    pub now: Now,
    pub timing: Timing,
}

#[derive(Clone, Debug)]
pub struct Timing {
    pub beat: Duration,
    pub agent: Duration,
    pub welcome: Duration,
    pub unrecorded: Duration,
    pub farewell: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            beat: Duration::from_secs(10),
            agent: Duration::from_secs(5),
            welcome: Duration::from_secs(25),
            unrecorded: Duration::from_secs(3 * 60),
            farewell: Duration::from_secs(2),
        }
    }
}

enum Ended {
    Stopped,
    Refused(Refusal),
    Over(String),
}

struct Node {
    config: Config,
    tls: Credentials,
    side: Arc<dyn NodeSide>,
    unknown_next: bool,
    welcomed: Option<Instant>,
    writing: Option<JoinHandle<io::Result<()>>>,
}

pub fn pause(attempt: u32, last: Option<Refusal>) -> Duration {
    match (last, attempt) {
        (Some(Refusal::Revoked), _) => REVOKED_PAUSE,
        (Some(_), _) => REFUSED_PAUSE,
        (None, 0) => Duration::ZERO,
        (None, attempt) => 2_u32
            .checked_pow(attempt - 1)
            .map_or(LONGEST_PAUSE, |seconds| {
                Duration::from_secs(seconds.into()).min(LONGEST_PAUSE)
            }),
    }
}

pub async fn run(
    config: Config,
    tls: Credentials,
    side: Arc<dyn NodeSide>,
    stop: impl Future<Output = ()> + Send,
) {
    let mut node = Node {
        config,
        tls,
        side,
        unknown_next: false,
        welcomed: None,
        writing: None,
    };
    node.run(pin!(maybe_done(stop))).await;
    node.side.linked(&Linked::Off(STOPPED.to_owned()));
    node.written().await;
}

impl Node {
    async fn run(&mut self, mut stop: Pin<&mut (impl Future<Output = ()> + Send)>) {
        let mut attempt = 0_u32;
        let mut last = None;
        loop {
            let mut rest = pause(attempt, last);
            if last.is_none() {
                rest = rest.mul_f64(1.0 + SPREAD * rand::random::<f64>());
            }
            tokio::select! {
                biased;
                () = &mut stop => return,
                () = sleep(rest) => {}
            }
            self.welcomed = None;
            let ended = self.dial(stop.as_mut()).await;
            let settled = self
                .welcomed
                .is_some_and(|welcomed| welcomed.elapsed() >= SETTLED);
            attempt = if settled {
                0
            } else {
                attempt.saturating_add(1)
            };
            let reason = match ended {
                Ended::Stopped => return,
                Ended::Refused(reason) => {
                    last = Some(reason);
                    self.refused(reason).await;
                    format!("the panel refused this node: {reason:?}")
                }
                Ended::Over(reason) => {
                    last = None;
                    reason
                }
            };
            tracing::warn!(reason, "the link to the panel ended");
            self.side.linked(&Linked::Off(reason));
        }
    }

    async fn dial(&mut self, mut stop: Pin<&mut (impl Future<Output = ()> + Send)>) -> Ended {
        let tls = self.presented();
        let reached = tokio::select! {
            () = &mut stop => return Ended::Stopped,
            reached = self.config.panel.reach(tls) => reached,
        };
        match reached {
            Ok(stream) => self.converse(stream, stop).await,
            Err(error) => Ended::Over(error.to_string()),
        }
    }

    fn presented(&self) -> &NodeTls {
        match &self.tls.next {
            Some(Next::Ready(next)) if !self.unknown_next => next,
            _ => &self.tls.current,
        }
    }

    async fn refused(&mut self, reason: Refusal) {
        let next = matches!(self.tls.next, Some(Next::Ready(_))) && !self.unknown_next;
        self.unknown_next = next && reason == Refusal::Unknown;
        let telling = self.side.refused(reason);
        if timeout(self.config.timing.agent, telling).await.is_err() {
            tracing::warn!("the refusal was not noted in time");
        }
    }

    async fn keep(&mut self, change: Change) -> io::Result<()> {
        self.written().await;
        let side = self.side.clone();
        let writing = self
            .writing
            .insert(spawn_blocking(move || side.keep(change)));
        let kept = writing.await;
        self.writing = None;
        kept.map_err(io::Error::other).flatten()
    }

    async fn written(&mut self) {
        if let Some(abandoned) = &mut self.writing {
            if let Err(error) = abandoned.await.map_err(io::Error::other).flatten() {
                tracing::warn!(%error, "a change of the identity was not saved");
            }
            self.writing = None;
        }
    }
}
