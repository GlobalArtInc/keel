use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use socket2::{Domain, SockAddr, Socket, Type};

use crate::error::Error;

const BUFFER: usize = 16 * 1024;
const LONGEST_SOCKET_TIMEOUT: Duration = Duration::from_secs(3600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    pub write: Duration,
    pub read: Duration,
}

impl Timeouts {
    pub const fn new(write: Duration, read: Duration) -> Self {
        Self { write, read }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Patience {
    WholeAnswer,
    Silence,
    SilenceUntil(Option<Instant>),
}

#[derive(Clone, Copy)]
struct Limit {
    whole: Option<Instant>,
    silence: Option<Duration>,
}

impl Limit {
    fn deadline(self) -> Option<Instant> {
        let silence = self
            .silence
            .and_then(|silence| Instant::now().checked_add(silence));
        match (self.whole, silence) {
            (Some(whole), Some(silence)) => Some(whole.min(silence)),
            (whole, silence) => whole.or(silence),
        }
    }
}

fn left(deadline: Option<Instant>) -> Option<Duration> {
    let left = match deadline {
        Some(deadline) => deadline.saturating_duration_since(Instant::now()),
        None => LONGEST_SOCKET_TIMEOUT,
    };
    (!left.is_zero()).then(|| left.min(LONGEST_SOCKET_TIMEOUT))
}

pub(crate) struct Wire {
    stream: UnixStream,
    buffer: Box<[u8]>,
    start: usize,
    end: usize,
    limit: Limit,
}

impl Wire {
    pub(crate) fn open(socket: &Path, deadline: Option<Instant>) -> Result<Self, Error> {
        let stream = connect(socket, deadline).map_err(|error| match error.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => Error::NotRunning,
            ErrorKind::TimedOut => Error::Timeout { sent: false },
            ErrorKind::PermissionDenied => Error::Denied {
                message: "the socket is not open to this user".to_owned(),
            },
            _ => Error::Broken {
                sent: false,
                reason: "the socket does not accept a connection",
            },
        })?;
        Ok(Self {
            stream,
            buffer: vec![0; BUFFER].into_boxed_slice(),
            start: 0,
            end: 0,
            limit: Limit {
                whole: None,
                silence: None,
            },
        })
    }

    pub(crate) fn send(&mut self, request: &[u8], deadline: Option<Instant>) -> Result<(), Error> {
        let mut rest = request;
        while !rest.is_empty() {
            match write_some(&self.stream, rest, deadline) {
                Ok(0) => {
                    return Err(Error::Broken {
                        sent: false,
                        reason: "the socket takes no more bytes",
                    });
                }
                Ok(written) => rest = &rest[written..],
                Err(error) if error.kind() == ErrorKind::TimedOut => {
                    return Err(Error::Timeout { sent: false });
                }
                Err(_) => {
                    return Err(Error::Broken {
                        sent: false,
                        reason: "the connection closed before the request was written",
                    });
                }
            }
        }
        Ok(())
    }

    pub(crate) fn expect(&mut self, patience: Patience, within: Duration) {
        self.limit = match patience {
            Patience::WholeAnswer => Limit {
                whole: Instant::now().checked_add(within),
                silence: None,
            },
            Patience::Silence => Limit {
                whole: None,
                silence: Some(within),
            },
            Patience::SilenceUntil(whole) => Limit {
                whole,
                silence: Some(within),
            },
        };
    }

    pub(crate) fn fill(&mut self) -> Result<usize, Error> {
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
            let deadline = self.limit.deadline();
            self.end = loop {
                let Some(left) = left(deadline) else {
                    return Err(Error::Timeout { sent: true });
                };
                let read = keep_when_closed(self.stream.set_read_timeout(Some(left)))
                    .and_then(|()| self.stream.read(&mut self.buffer));
                match read {
                    Ok(read) => break read,
                    Err(error) if is_a_pause(&error) => {}
                    Err(_) => return Err(Error::unread("the connection failed")),
                }
            };
        }
        Ok(self.end - self.start)
    }

    pub(crate) fn bytes(&self, count: usize) -> &[u8] {
        &self.buffer[self.start..self.start + count]
    }

    pub(crate) fn consume(&mut self, count: usize) {
        self.start += count;
    }

    pub(crate) fn stream(&self) -> &UnixStream {
        &self.stream
    }

    pub(crate) fn into_parts(self) -> (Vec<u8>, UnixStream) {
        (self.buffer[self.start..self.end].to_vec(), self.stream)
    }

    pub(crate) fn listener(&self) -> Result<Option<u32>, Error> {
        listener_of(&self.stream)
            .map_err(|_| Error::unread("the system does not tell who listens on the socket"))
    }
}

#[cfg(target_os = "linux")]
fn listener_of(stream: &UnixStream) -> io::Result<Option<u32>> {
    use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};

    let credentials = getsockopt(stream, PeerCredentials)?;
    Ok(u32::try_from(credentials.pid()).ok().filter(|pid| *pid > 0))
}

#[cfg(not(target_os = "linux"))]
fn listener_of(_: &UnixStream) -> io::Result<Option<u32>> {
    Ok(None)
}

fn connect(path: &Path, deadline: Option<Instant>) -> io::Result<UnixStream> {
    let address = SockAddr::unix(path)?;
    let socket = Socket::new(Domain::UNIX, Type::STREAM, None)?;
    loop {
        let left = left(deadline).ok_or(ErrorKind::TimedOut)?;
        socket.set_write_timeout(Some(left))?;
        match socket.connect(&address) {
            Err(error) if is_a_pause(&error) => {}
            Err(error) => return Err(error),
            Ok(()) => return Ok(UnixStream::from(OwnedFd::from(socket))),
        }
    }
}

pub(crate) fn write_some(
    mut stream: &UnixStream,
    bytes: &[u8],
    deadline: Option<Instant>,
) -> io::Result<usize> {
    loop {
        let left = left(deadline).ok_or(ErrorKind::TimedOut)?;
        keep_when_closed(stream.set_write_timeout(Some(left)))?;
        match stream.write(bytes) {
            Err(error) if is_a_pause(&error) => {}
            done => return done,
        }
    }
}

fn is_a_pause(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

fn keep_when_closed(set: io::Result<()>) -> io::Result<()> {
    match set {
        Err(error) if cfg!(target_os = "macos") && error.kind() == ErrorKind::InvalidInput => {
            Ok(())
        }
        set => set,
    }
}
