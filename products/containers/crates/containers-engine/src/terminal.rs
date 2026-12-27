use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use crate::error::Error;
use crate::wire::{Wire, write_some};

pub struct Terminal {
    wire: Wire,
    silence: Duration,
}

impl Terminal {
    pub(crate) fn new(wire: Wire, silence: Duration) -> Self {
        Self { wire, silence }
    }

    pub fn into_parts(self) -> (Vec<u8>, UnixStream) {
        self.wire.into_parts()
    }
}

impl Read for Terminal {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if into.is_empty() {
            return Ok(0);
        }
        let ready = self.wire.fill().map_err(|error| {
            let kind = match error {
                Error::Timeout { .. } => ErrorKind::TimedOut,
                _ => ErrorKind::ConnectionAborted,
            };
            io::Error::new(kind, error)
        })?;
        let taken = ready.min(into.len());
        into[..taken].copy_from_slice(self.wire.bytes(taken));
        self.wire.consume(taken);
        Ok(taken)
    }
}

impl Write for Terminal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        write_some(
            self.wire.stream(),
            bytes,
            Instant::now().checked_add(self.silence),
        )
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
