use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use http::StatusCode;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::Limits;
use crate::channel::Channel;
use crate::http2::{AGENT, AGENT_STREAM, TunnelError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tunnel {
    Agent,
    Stream,
}

impl Tunnel {
    pub(super) fn kind(self) -> &'static str {
        match self {
            Self::Agent => AGENT,
            Self::Stream => AGENT_STREAM,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Busy,
    Unreachable,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{detail}")]
pub struct LinkError {
    pub key: Fault,
    pub detail: String,
}

impl LinkError {
    pub(super) fn over(reason: &str) -> Self {
        Self {
            key: Fault::Unreachable,
            detail: format!("the session of the node is over: {reason}"),
        }
    }

    pub(super) fn silent() -> Self {
        Self {
            key: Fault::Unreachable,
            detail: "the node did not answer in time".to_owned(),
        }
    }
}

impl From<TunnelError> for LinkError {
    fn from(error: TunnelError) -> Self {
        let key = match error {
            TunnelError::Refused(StatusCode::TOO_MANY_REQUESTS) => Fault::Busy,
            TunnelError::Refused(StatusCode::NOT_FOUND) => Fault::Unknown,
            TunnelError::Refused(_) | TunnelError::Http(_) => Fault::Unreachable,
        };
        Self {
            key,
            detail: error.to_string(),
        }
    }
}

pub(super) struct Room {
    calls: Arc<Semaphore>,
    streams: Arc<Semaphore>,
}

impl Room {
    pub(super) fn new(limits: &Limits) -> Self {
        Self {
            calls: Arc::new(Semaphore::new(limits.calls)),
            streams: Arc::new(Semaphore::new(limits.streams)),
        }
    }

    pub(super) fn enter(&self, tunnel: Tunnel) -> Result<OwnedSemaphorePermit, LinkError> {
        let places = match tunnel {
            Tunnel::Agent => &self.calls,
            Tunnel::Stream => &self.streams,
        };
        places.clone().try_acquire_owned().map_err(|_| LinkError {
            key: Fault::Busy,
            detail: "as many tunnels to the node are open as may be".to_owned(),
        })
    }
}

pub struct Pipe(Channel);

impl Pipe {
    pub(super) fn new(channel: Channel) -> Self {
        Self(channel)
    }
}

impl AsyncRead for Pipe {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buffer)
    }
}

impl AsyncWrite for Pipe {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

impl fmt::Debug for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pipe")
    }
}
