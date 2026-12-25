use std::future::pending;
use std::io;
use std::time::Duration;

use futures::future::BoxFuture;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf, split};
use tokio::time::timeout;

use crate::message::{LARGEST, LineError, LineReader, line};
use crate::tls::Now;

const WRITING: Duration = Duration::from_secs(10);

pub(crate) struct Talk<IO> {
    reader: LineReader<ReadHalf<IO>>,
    writer: WriteHalf<IO>,
}

impl<IO: AsyncRead + AsyncWrite> Talk<IO> {
    pub(crate) fn new(io: IO) -> Self {
        let (reader, writer) = split(io);
        Self {
            reader: LineReader::new(reader),
            writer,
        }
    }

    pub(crate) async fn next<T: DeserializeOwned>(&mut self) -> Result<Option<T>, LineError> {
        self.reader.next().await
    }

    pub(crate) async fn say<T: Serialize>(&mut self, message: &T) -> Result<(), LineError> {
        let line = line(message)?;
        timeout(WRITING, async {
            self.writer.write_all(&line).await?;
            self.writer.flush().await
        })
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn raw(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    pub(crate) async fn farewell(&mut self, patience: Duration) {
        let ended = timeout(patience, async {
            self.writer.shutdown().await?;
            self.reader.drain().await
        })
        .await;
        match ended {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::debug!(%error, "the other side broke the connection off"),
            Err(_) => tracing::debug!("the other side does not close the connection"),
        }
    }
}

pub(crate) async fn settled<T>(work: &mut Option<BoxFuture<'_, T>>) -> T {
    match work {
        Some(running) => {
            let done = running.await;
            *work = None;
            done
        }
        None => pending().await,
    }
}

pub(crate) fn millis(now: &Now) -> i64 {
    now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_millis()).ok())
        .unwrap_or_default()
        .min(LARGEST)
}
