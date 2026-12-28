mod enrol;
mod foreign;
mod pace;
mod places;
mod records;
mod session;
#[cfg(test)]
mod tests;
mod tunnels;

use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

pub use self::session::Session;
pub use self::tunnels::{Fault, LinkError, Pipe, Tunnel};

use self::places::{Door, Evicted, Guest, Newcomer, Place, Places, door};
use crate::http2::{CALLS, STREAMS};
use crate::message::{Apply, Approved, Beat, EnrolRefusal, Hello, Hidden, Refusal};
use crate::pki::{Fingerprint, PublicKey};
use crate::tls::{Accepted, PanelTls};

const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

pub trait Listener: Send + 'static {
    type Io: AsyncRead + AsyncWrite + Send + Unpin + 'static;

    fn accept(&mut self) -> impl Future<Output = io::Result<(Self::Io, SocketAddr)>> + Send;
}

impl Listener for TcpListener {
    type Io = TcpStream;

    async fn accept(&mut self) -> io::Result<(TcpStream, SocketAddr)> {
        let (stream, address) = TcpListener::accept(self).await?;
        if let Err(error) = stream.set_nodelay(true) {
            tracing::debug!(%address, %error, "small writes on a connection will be delayed");
        }
        Ok((stream, address))
    }
}

#[async_trait]
pub trait Gate: Send + Sync + 'static {
    fn enrolling(&self) -> bool;
    fn known(&self, address: IpAddr) -> bool;
    async fn greet(&self, shown: Shown, hello: &Hello) -> Greeting;
    async fn beat(&self, node: &str, session: &Session, beat: &Beat) -> Beaten;
    async fn facts(&self, node: &str, session: &Session, facts: Value);
    async fn renewed(
        &self,
        node: &str,
        session: &Session,
        id: &str,
        public_key: &[u8],
    ) -> Option<String>;
    async fn apply(&self, asked: Apply, from: SocketAddr) -> Applied;
    fn opened(&self, node: &str, session: Session);
    fn closed(&self, node: &str, session: &Session, reason: &str);
}

#[derive(Clone, Debug)]
pub struct Shown {
    pub node: String,
    pub public_key: PublicKey,
    pub fingerprint: Fingerprint,
    pub authority: Fingerprint,
    pub address: IpAddr,
}

#[derive(Clone, Debug)]
pub enum Greeting {
    Welcome {
        term: i64,
        session: i64,
        proof: Hidden,
        keel: String,
    },
    Refused(Refusal),
    Ask,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Beaten {
    Recorded,
    NotRecorded,
    Close(String),
}

#[derive(Clone, Debug)]
pub enum Applied {
    Waiting,
    Approved(Approved),
    Refused(EnrolRefusal),
}

#[derive(Clone, Debug)]
pub struct Limits {
    pub handshakes: usize,
    pub handshakes_of_network: usize,
    pub handshakes_of_known: usize,
    pub handshake: Duration,
    pub guests_of_certificate: usize,
    pub hello: Duration,
    pub greeting: Duration,
    pub greeting_again: Duration,
    pub silence: Duration,
    pub between_beats: Duration,
    pub recording: Duration,
    pub renewal: Duration,
    pub calls: usize,
    pub streams: usize,
    pub opening: Duration,
    pub farewell: Duration,
    pub enrolments: usize,
    pub enrolments_of_network: usize,
    pub application: Duration,
    pub waiting: Duration,
    pub decision: Duration,
    pub wrong_key: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            handshakes: 64,
            handshakes_of_network: 8,
            handshakes_of_known: 32,
            handshake: Duration::from_secs(10),
            guests_of_certificate: 4,
            hello: Duration::from_secs(10),
            greeting: Duration::from_secs(15),
            greeting_again: Duration::from_secs(1),
            silence: Duration::from_secs(30),
            between_beats: Duration::from_secs(5),
            recording: Duration::from_secs(10),
            renewal: Duration::from_secs(5 * 60),
            calls: CALLS,
            streams: STREAMS,
            opening: Duration::from_secs(10),
            farewell: Duration::from_secs(5),
            enrolments: 16,
            enrolments_of_network: 4,
            application: Duration::from_secs(30),
            waiting: Duration::from_secs(20),
            decision: Duration::from_secs(2),
            wrong_key: Duration::from_secs(1),
        }
    }
}

struct Panel {
    tls: PanelTls,
    gate: Arc<dyn Gate>,
    limits: Limits,
    doors: Places<Door>,
    newcomers: Places<Newcomer>,
    guests: Places<Guest>,
}

pub async fn listen<L: Listener>(
    mut listener: L,
    tls: PanelTls,
    gate: Arc<dyn Gate>,
    limits: Limits,
) {
    let panel = Arc::new(Panel {
        tls,
        gate,
        limits,
        doors: Places::new(),
        newcomers: Places::new(),
        guests: Places::new(),
    });
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((io, from)) => {
                    let from = SocketAddr::new(from.ip().to_canonical(), from.port());
                    if let Some(place) = panel.door(from.ip()) {
                        connections.spawn(panel.clone().serve(io, from, place));
                    }
                }
                Err(error) if is_of_the_connection(&error) => {
                    tracing::debug!(%error, "a connection ended before it was accepted");
                }
                Err(error) => {
                    tracing::warn!(%error, "accepting a node failed");
                    sleep(ACCEPT_BACKOFF).await;
                }
            },
            Some(ended) = connections.join_next() => {
                if let Err(error) = ended {
                    tracing::error!(%error, "the work on a connection stopped halfway");
                }
            }
        }
    }
}

fn is_of_the_connection(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    )
}

impl Panel {
    fn door(&self, address: IpAddr) -> Option<(Place<Door>, Evicted)> {
        let known = self.gate.known(address);
        self.doors
            .enter(|crowd| Some(door(crowd, address, known, &self.limits)))
    }

    async fn serve<IO>(
        self: Arc<Self>,
        io: IO,
        from: SocketAddr,
        (place, evicted): (Place<Door>, Evicted),
    ) where
        IO: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        let accepting = timeout(
            self.limits.handshake,
            self.tls.accept(io, self.gate.enrolling()),
        );
        let accepted = tokio::select! {
            accepted = accepting => accepted,
            _ = evicted => {
                tracing::debug!(%from, "a connection gave its place to a newer one");
                return;
            }
        };
        drop(place);
        match accepted {
            Ok(Ok(Accepted::Node(node))) => session::serve(&self, node, from.ip()).await,
            Ok(Ok(Accepted::Enrolling(stream))) => enrol::serve(&self, stream, from).await,
            Ok(Err(error)) if self.gate.known(from.ip()) => {
                tracing::warn!(%from, %error, "a connection from the address of a node was refused");
            }
            Ok(Err(error)) => tracing::debug!(%from, %error, "a connection was refused"),
            Err(_) => tracing::debug!(%from, "a connection did not finish the handshake in time"),
        }
    }
}
