use std::fs::File;
use std::os::unix::fs::FileExt;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use http_body::{Frame, SizeHint};
use sha2::{Digest, Sha256};
use tokio::task::{JoinHandle, spawn_blocking};

use crate::pulse::Pulse;
use crate::{CHUNK, Error, PUT_MAX};

pub(crate) type Sum = [u8; 32];

#[derive(Clone)]
pub struct Body(Source);

#[derive(Clone)]
enum Source {
    Memory(Bytes),
    File(Arc<File>),
}

impl From<Vec<u8>> for Body {
    fn from(bytes: Vec<u8>) -> Self {
        Self(Source::Memory(bytes.into()))
    }
}

impl From<File> for Body {
    fn from(file: File) -> Self {
        Self(Source::File(Arc::new(file)))
    }
}

impl Body {
    pub(crate) fn check(&self, len: u64) -> Result<(), Error> {
        let holds = match &self.0 {
            Source::Memory(bytes) => bytes.len() as u64,
            Source::File(file) => {
                let about = file.metadata().map_err(unread)?;
                if !about.is_file() {
                    return Err(Error::Invalid("body"));
                }
                about.len()
            }
        };
        if holds == len && len <= PUT_MAX {
            Ok(())
        } else {
            Err(Error::Invalid("length"))
        }
    }

    fn read(&self, at: u64, len: u64) -> Result<Bytes, Error> {
        let size = (len - at).min(CHUNK as u64) as usize;
        match &self.0 {
            Source::Memory(bytes) => Ok(bytes.slice(at as usize..at as usize + size)),
            Source::File(file) => {
                let mut chunk = vec![0; size];
                file.read_exact_at(&mut chunk, at).map_err(unread)?;
                Ok(chunk.into())
            }
        }
    }

    pub(crate) fn each(
        &self,
        len: u64,
        pulse: &Pulse,
        mut take: impl FnMut(&[u8]) -> Result<(), Error>,
    ) -> Result<Sum, Error> {
        let mut sum = Sha256::new();
        let mut at = 0;
        while at < len {
            pulse.beat()?;
            let chunk = self.read(at, len)?;
            sum.update(&chunk);
            take(&chunk)?;
            at += chunk.len() as u64;
        }
        Ok(sum.finalize().into())
    }
}

fn unread(error: std::io::Error) -> Error {
    tracing::warn!(%error, "the body of a copy cannot be read");
    Error::Invalid("body")
}

pub(crate) struct Flow {
    body: Body,
    at: u64,
    len: u64,
    reading: Option<JoinHandle<Result<Bytes, Error>>>,
    pulse: Arc<Pulse>,
}

impl Flow {
    pub(crate) fn new(body: Body, len: u64, pulse: Arc<Pulse>) -> Self {
        Self {
            body,
            at: 0,
            len,
            reading: None,
            pulse,
        }
    }
}

impl http_body::Body for Flow {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Error>>> {
        let this = self.get_mut();
        if this.at == this.len {
            return Poll::Ready(None);
        }
        let (body, at, len) = (&this.body, this.at, this.len);
        let reading = this.reading.get_or_insert_with(|| {
            let body = body.clone();
            spawn_blocking(move || body.read(at, len))
        });
        let read = ready!(Pin::new(reading).poll(cx));
        this.reading = None;
        this.pulse.moved();
        let chunk = read.unwrap_or(Err(Error::Invalid("body")))?;
        this.at += chunk.len() as u64;
        if this.at == this.len {
            this.pulse.given();
        }
        Poll::Ready(Some(Ok(Frame::data(chunk))))
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.len - self.at)
    }
}
