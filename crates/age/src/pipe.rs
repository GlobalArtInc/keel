use std::io::{self, ErrorKind, Read, Write};

use zeroize::Zeroizing;

use crate::{CHUNK_SIZE, Error, Identity, Opener, Recipient, Sealer};

pub struct SealWriter<W> {
    sealer: Sealer,
    outlet: Outlet<W>,
}

struct Outlet<W> {
    inner: W,
    sealed: Vec<u8>,
    sent: usize,
}

pub struct OpenReader<R> {
    inner: R,
    opener: Opener,
    ended: Option<Result<(), Error>>,
    sealed: Vec<u8>,
    text: Zeroizing<Vec<u8>>,
    given: usize,
}

impl From<Error> for io::Error {
    fn from(error: Error) -> Self {
        Self::new(ErrorKind::InvalidData, error)
    }
}

impl<W: Write> SealWriter<W> {
    pub fn to(recipient: &Recipient, inner: W) -> Result<Self, Error> {
        let (sealed, sealer) = Sealer::to(recipient)?;
        Ok(Self {
            sealer,
            outlet: Outlet {
                inner,
                sealed,
                sent: 0,
            },
        })
    }

    pub fn finish(self) -> io::Result<W> {
        let Self { sealer, mut outlet } = self;
        sealer.finish(&mut outlet.sealed)?;
        outlet.send()?;
        outlet.inner.flush()?;
        Ok(outlet.inner)
    }
}

impl<W: Write> Write for SealWriter<W> {
    fn write(&mut self, text: &[u8]) -> io::Result<usize> {
        self.outlet.send()?;
        let taken = text.len().min(CHUNK_SIZE);
        self.sealer
            .update(&text[..taken], &mut self.outlet.sealed)?;
        Ok(taken)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.outlet.send()?;
        self.outlet.inner.flush()
    }
}

impl<W: Write> Outlet<W> {
    fn send(&mut self) -> io::Result<()> {
        while self.sent < self.sealed.len() {
            match self.inner.write(&self.sealed[self.sent..]) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(sent) => self.sent += sent,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        self.sealed.clear();
        self.sent = 0;
        Ok(())
    }
}

impl<R: Read> OpenReader<R> {
    pub fn with(identity: &Identity, inner: R) -> Self {
        Self {
            inner,
            opener: Opener::with(identity),
            ended: None,
            sealed: vec![0; CHUNK_SIZE],
            text: Zeroizing::new(Vec::with_capacity(CHUNK_SIZE)),
            given: 0,
        }
    }

    fn fill(&mut self) -> io::Result<()> {
        self.text.clear();
        self.given = 0;
        let len = self.inner.read(&mut self.sealed)?;
        let result = if len == 0 {
            self.opener.end(&mut self.text)
        } else {
            self.opener.update(&self.sealed[..len], &mut self.text)
        };
        if len == 0 || result.is_err() {
            self.ended = Some(result);
        }
        Ok(())
    }
}

impl<R: Read> Read for OpenReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        while self.given == self.text.len() {
            if let Some(result) = self.ended {
                result?;
                return Ok(0);
            }
            self.fill()?;
        }
        let taken = buffer.len().min(self.text.len() - self.given);
        buffer[..taken].copy_from_slice(&self.text[self.given..self.given + taken]);
        self.given += taken;
        Ok(taken)
    }
}
