use std::fmt;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc::{Sender, channel, sync_channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant};

use rustix::io::Errno;

use crate::error::{CloseReason, Delivery, Error, OpenError, Result};
use crate::packet::MAX_STRING;
use crate::procedure::{
    AUTH_LIST, CONNECT_CLOSE, CONNECT_OPEN, CONNECT_SUPPORTS_FEATURE, Procedure,
};
use crate::session::{CallRequest, Command, Limit, Session};
use crate::socket;
use crate::xdr::{Decoder, Encoder, XdrError};

pub const LIBVIRTD_SOCKET: &str = "/run/libvirt/libvirt-sock";

const URI: &str = "qemu:///system";
const NO_AUTHENTICATION: i32 = 0;
const MAX_AUTHENTICATION_KINDS: usize = 20;
const KEEPALIVE_FEATURE: i32 = 10;

#[derive(Debug, Clone)]
pub struct Options {
    pub open_limit: Duration,
    pub keep_alive_interval: Duration,
    pub keep_alive_count: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            open_limit: Duration::from_secs(10),
            keep_alive_interval: Duration::from_secs(5),
            keep_alive_count: 5,
        }
    }
}

struct Link {
    commands: Sender<Command>,
    waker: UnixStream,
    closed: Arc<OnceLock<CloseReason>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Link {
    fn send(&self, command: Command) {
        if self.commands.send(command).is_ok() {
            while socket::send(&self.waker, &[0]) == Err(Errno::INTR) {}
        }
    }

    fn stop(&self) {
        self.send(Command::Stop);
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread
            && thread.join().is_err()
        {
            self.closed.get_or_init(|| CloseReason::Crashed);
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone)]
pub struct Connection {
    link: Arc<Link>,
    limit: Option<Duration>,
}

impl fmt::Debug for Connection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Connection")
            .field("closed", &self.closed())
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

impl Connection {
    pub fn open(path: &Path, options: &Options) -> std::result::Result<Self, OpenError> {
        let limit = Limit::starting_now(options.open_limit);
        let socket = socket::connect(path, limit.deadline).map_err(|cause| match cause {
            Errno::TIMEDOUT => OpenError::TimedOut(limit.duration),
            cause => OpenError::Connect {
                path: path.to_owned(),
                cause,
            },
        })?;
        Self::over(socket, options, limit)
    }

    pub(crate) fn over(
        socket: OwnedFd,
        options: &Options,
        limit: Limit,
    ) -> std::result::Result<Self, OpenError> {
        let setup = |error: std::io::Error| {
            OpenError::Setup(Errno::from_io_error(&error).unwrap_or(Errno::IO))
        };
        let (waker, wakeups) = UnixStream::pair().map_err(setup)?;
        waker.set_nonblocking(true).map_err(setup)?;
        wakeups.set_nonblocking(true).map_err(setup)?;
        let (commands, queue) = channel();
        let closed = Arc::new(OnceLock::new());
        let session = Session::new(socket, wakeups, queue, Arc::clone(&closed));
        let thread = Builder::new()
            .name("libvirt".into())
            .spawn(move || session.run())
            .map_err(setup)?;
        let connection = Self {
            link: Arc::new(Link {
                commands,
                waker,
                closed,
                thread: Mutex::new(Some(thread)),
            }),
            limit: None,
        };
        connection
            .greet(limit.deadline)
            .map_err(|error| match error {
                OpenError::TimedOut(_) => OpenError::TimedOut(limit.duration),
                error => error,
            })?;
        connection.link.send(Command::KeepAlive {
            interval: options.keep_alive_interval,
            count: options.keep_alive_count,
        });
        Ok(connection)
    }

    fn greet(&self, deadline: Instant) -> std::result::Result<(), OpenError> {
        let left = || self.within(deadline.saturating_duration_since(Instant::now()));
        let kinds = left().query(
            AUTH_LIST,
            |_| Ok(()),
            |decoder| decoder.array(MAX_AUTHENTICATION_KINDS, |d| d.i32()),
        )?;
        if !kinds.contains(&NO_AUTHENTICATION) {
            return Err(OpenError::AuthenticationRequired(kinds));
        }
        left().query(
            CONNECT_OPEN,
            |encoder| {
                encoder.optional_string(Some(URI), MAX_STRING)?.u32(0);
                Ok(())
            },
            |_| Ok(()),
        )?;
        let supported = left().query(
            CONNECT_SUPPORTS_FEATURE,
            |encoder| {
                encoder.i32(KEEPALIVE_FEATURE);
                Ok(())
            },
            |d| d.i32(),
        )?;
        if supported == 1 {
            Ok(())
        } else {
            Err(OpenError::NoKeepAlive)
        }
    }

    #[must_use]
    pub fn within(&self, limit: Duration) -> Self {
        Self {
            link: Arc::clone(&self.link),
            limit: Some(limit),
        }
    }

    pub(crate) fn limit(&self) -> Option<Duration> {
        self.limit
    }

    pub fn close(self) -> Result<()> {
        let outcome = self.query(CONNECT_CLOSE, |_| Ok(()), |_| Ok(()));
        self.link.stop();
        outcome
    }

    pub fn closed(&self) -> Option<CloseReason> {
        self.link.closed.get().cloned()
    }

    pub(crate) fn query<T>(
        &self,
        procedure: Procedure,
        encode: impl FnOnce(&mut Encoder) -> std::result::Result<(), XdrError>,
        decode: impl FnOnce(&mut Decoder<'_>) -> std::result::Result<T, XdrError>,
    ) -> Result<T> {
        let operation = procedure.name;
        let mut encoder = Encoder::new();
        encode(&mut encoder).map_err(|cause| Error::InvalidRequest { operation, cause })?;
        let (answer, outcome) = sync_channel(1);
        self.link.send(Command::Call(CallRequest {
            procedure,
            payload: encoder.finish(),
            limit: Limit::starting_now(self.limit.unwrap_or(procedure.limit)),
            answer,
        }));
        let payload = outcome.recv().unwrap_or_else(|_| {
            Err(Error::ConnectionLost {
                operation,
                reason: self.closed().unwrap_or(CloseReason::Crashed),
                delivery: Delivery::NotSent,
            })
        })?;
        let mut decoder = Decoder::new(&payload);
        decode(&mut decoder)
            .and_then(|value| decoder.finish().map(|()| value))
            .map_err(|cause| Error::InvalidReply { operation, cause })
    }
}
