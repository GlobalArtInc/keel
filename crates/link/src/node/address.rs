use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, lookup_host};
use tokio::time::timeout;

use crate::tls::{ClientStream, EnrolTls, Enrolling, NodeTls, TlsError};

const PATIENCE: Duration = Duration::from_secs(10);

pub trait Wire: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Wire for T {}

#[async_trait]
pub trait Dial: Send + Sync + 'static {
    async fn resolve(&self, name: &str) -> io::Result<Vec<SocketAddr>>;
    async fn connect(&self, address: SocketAddr) -> io::Result<Box<dyn Wire>>;
}

struct Tcp;

#[async_trait]
impl Dial for Tcp {
    async fn resolve(&self, name: &str) -> io::Result<Vec<SocketAddr>> {
        Ok(lookup_host(name).await?.collect())
    }

    async fn connect(&self, address: SocketAddr) -> io::Result<Box<dyn Wire>> {
        let stream = TcpStream::connect(address).await?;
        stream.set_nodelay(true)?;
        Ok(Box::new(stream))
    }
}

#[derive(Clone)]
pub struct Address {
    name: String,
    dial: Arc<dyn Dial>,
}

#[derive(Debug, thiserror::Error)]
pub enum Unreachable {
    #[error("the name {name} was not found: {source}")]
    Name { name: String, source: io::Error },
    #[error("the name {0} has no address")]
    Nowhere(String),
    #[error("{address} does not answer: {source}")]
    Refused {
        address: SocketAddr,
        source: io::Error,
    },
    #[error("{address} is not the panel: {source}")]
    Tls {
        address: SocketAddr,
        source: TlsError,
    },
}

impl Address {
    pub fn new(name: impl Into<String>) -> Self {
        Self::through(name, Arc::new(Tcp))
    }

    pub fn through(name: impl Into<String>, dial: Arc<dyn Dial>) -> Self {
        Self {
            name: name.into(),
            dial,
        }
    }

    pub(super) async fn reach<S: Secure>(&self, secure: &S) -> Result<S::Secured, Unreachable> {
        let addresses = in_time(self.dial.resolve(&self.name))
            .await
            .map_err(|source| Unreachable::Name {
                name: self.name.clone(),
                source,
            })?;
        let mut failed = Unreachable::Nowhere(self.name.clone());
        for address in addresses {
            match self.reach_one(address, secure).await {
                Ok(secured) => return Ok(secured),
                Err(error) => {
                    tracing::debug!(%error, "an address of the panel did not do");
                    failed = error;
                }
            }
        }
        Err(failed)
    }

    async fn reach_one<S: Secure>(
        &self,
        address: SocketAddr,
        secure: &S,
    ) -> Result<S::Secured, Unreachable> {
        let refused = |source| Unreachable::Refused { address, source };
        let wire = in_time(self.dial.connect(address)).await.map_err(refused)?;
        match timeout(PATIENCE, secure.secure(wire)).await {
            Ok(secured) => secured.map_err(|source| Unreachable::Tls { address, source }),
            Err(_) => Err(refused(io::ErrorKind::TimedOut.into())),
        }
    }
}

pub(super) trait Secure: Sync {
    type Secured: Send;

    fn secure(
        &self,
        wire: Box<dyn Wire>,
    ) -> impl Future<Output = Result<Self::Secured, TlsError>> + Send;
}

impl Secure for NodeTls {
    type Secured = ClientStream<Box<dyn Wire>>;

    async fn secure(&self, wire: Box<dyn Wire>) -> Result<Self::Secured, TlsError> {
        self.connect(wire).await
    }
}

impl Secure for EnrolTls {
    type Secured = Enrolling<Box<dyn Wire>>;

    async fn secure(&self, wire: Box<dyn Wire>) -> Result<Self::Secured, TlsError> {
        self.connect(wire).await
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Address({})", self.name)
    }
}

async fn in_time<T>(work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    timeout(PATIENCE, work)
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}
