use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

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
}

#[derive(Clone, Copy)]
enum Limit {
    Until(Option<Instant>),
    Silence(Duration),
}

impl Limit {
    fn deadline(self) -> Option<Instant> {
        match self {
            Self::Until(deadline) => deadline,
            Self::Silence(silence) => Instant::now().checked_add(silence),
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
    pub(crate) fn open(socket: &Path) -> Result<Self, Error> {
        let stream = UnixStream::connect(socket).map_err(|error| match error.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => Error::NotRunning,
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
            limit: Limit::Until(None),
        })
    }

    pub(crate) fn send(&mut self, request: &[u8], within: Duration) -> Result<(), Error> {
        let deadline = Instant::now().checked_add(within);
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
            Patience::WholeAnswer => Limit::Until(Instant::now().checked_add(within)),
            Patience::Silence => Limit::Silence(within),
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
