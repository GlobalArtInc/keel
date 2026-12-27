use std::fmt;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures::stream::{BoxStream, Stream, StreamExt};
use keel_types::LogLine;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub struct Lines(BoxStream<'static, LogLine>);

impl Lines {
    pub fn new(lines: impl Stream<Item = LogLine> + Send + 'static) -> Self {
        Self(lines.boxed())
    }
}

impl Stream for Lines {
    type Item = LogLine;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<LogLine>> {
        self.0.poll_next_unpin(cx)
    }
}

impl fmt::Debug for Lines {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Lines")
    }
}

trait Duplex: AsyncRead + AsyncWrite + Send {}

impl<T: AsyncRead + AsyncWrite + Send> Duplex for T {}

pub struct ByteStream(Pin<Box<dyn Duplex>>);

#[derive(Debug)]
pub struct Piped {
    pub stream: ByteStream,
    pub told: Option<Value>,
}

impl From<ByteStream> for Piped {
    fn from(stream: ByteStream) -> Self {
        Self { stream, told: None }
    }
}

impl ByteStream {
    pub fn new(stream: impl AsyncRead + AsyncWrite + Send + 'static) -> Self {
        Self(Box::pin(stream))
    }
}

impl AsyncRead for ByteStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.0.as_mut().poll_read(cx, buf)
    }
}

impl AsyncWrite for ByteStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.0.as_mut().poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0.as_mut().poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0.as_mut().poll_shutdown(cx)
    }
}

impl fmt::Debug for ByteStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ByteStream")
    }
}

#[cfg(test)]
mod tests {
    use futures::stream;
    use keel_types::LogLevel;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[tokio::test]
    async fn lines_yield_what_they_wrap() {
        let lines = Lines::new(stream::iter([
            LogLine::new(LogLevel::Info, "one"),
            LogLine::new(LogLevel::Error, "two"),
        ]));
        assert_eq!(format!("{lines:?}"), "Lines");
        let collected: Vec<LogLine> = lines.collect().await;
        assert_eq!(collected.len(), 2);
        assert_eq!(collected[1].text, "two");
    }

    #[tokio::test]
    async fn a_byte_stream_carries_bytes_both_ways_and_its_shutdown_ends_the_other_side() {
        let (near, mut far) = tokio::io::duplex(64);
        let mut stream = ByteStream::new(near);
        assert_eq!(format!("{stream:?}"), "ByteStream");
        stream.write_all(b"ping").await.unwrap();
        stream.shutdown().await.unwrap();
        let mut heard = Vec::new();
        far.read_to_end(&mut heard).await.unwrap();
        assert_eq!(heard, b"ping");
        far.write_all(b"pong").await.unwrap();
        let mut answered = [0_u8; 4];
        stream.read_exact(&mut answered).await.unwrap();
        assert_eq!(&answered, b"pong");
    }
}
