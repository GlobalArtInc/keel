use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use crate::error::Error;
use crate::wire::{Wire, write_some};

pub struct Terminal {
    reader: TerminalReader,
    writer: TerminalWriter,
}

pub struct TerminalReader {
    wire: Wire,
}

pub struct TerminalWriter {
    stream: UnixStream,
    silence: Duration,
}

impl Terminal {
    pub(crate) fn new(wire: Wire, silence: Duration) -> Result<Self, Error> {
        let stream = wire
            .stream()
            .try_clone()
            .map_err(|_| Error::unread("the terminal cannot be written to"))?;
        Ok(Self {
            reader: TerminalReader { wire },
            writer: TerminalWriter { stream, silence },
        })
    }

    pub fn split(self) -> (TerminalReader, TerminalWriter) {
        (self.reader, self.writer)
    }

    pub fn shutdown(&self) -> io::Result<()> {
        self.writer.shutdown()
    }
}

impl TerminalWriter {
    pub fn shutdown(&self) -> io::Result<()> {
        match self.stream.shutdown(Shutdown::Both) {
            Err(error) if error.kind() == ErrorKind::NotConnected => Ok(()),
            done => done,
        }
    }
}

impl Drop for TerminalWriter {
    fn drop(&mut self) {
        self.stream.shutdown(Shutdown::Both).ok();
    }
}

impl Read for TerminalReader {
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

impl Write for TerminalWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        write_some(
            &self.stream,
            bytes,
            Instant::now().checked_add(self.silence),
        )
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for Terminal {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.reader.read(into)
    }
}

impl Write for Terminal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.writer.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}
