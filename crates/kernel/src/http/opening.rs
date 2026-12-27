use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use axum_server::accept::Accept;
use axum_server::tls_rustls::RustlsAcceptor;
use futures::FutureExt;
use futures::future::Map;
use tokio::io::{AsyncRead, Join, ReadBuf, ReadHalf, WriteHalf, join, split};
use tokio::net::TcpStream;
use tokio::time::error::Elapsed;
use tokio::time::{Timeout, timeout};

use super::plain::Greeted;

const HTTP2: &[u8] = b"h2";
// https://www.rfc-editor.org/rfc/rfc9113#section-3.4
const PREFACE: usize = 24;

type Handshake<S> = <RustlsAcceptor<Greeted> as Accept<TcpStream, S>>::Future;
type Secure = <RustlsAcceptor<Greeted> as Accept<TcpStream, ()>>::Stream;
type Opened = Join<Opening<ReadHalf<Secure>>, WriteHalf<Secure>>;
type Shaken<S> = Result<io::Result<(Secure, S)>, Elapsed>;
type Finish<S> = fn(Shaken<S>) -> io::Result<(Opened, S)>;

#[derive(Clone, Debug)]
pub(super) struct Prefaced {
    pub(super) acceptor: RustlsAcceptor<Greeted>,
    pub(super) patience: Duration,
}

#[derive(Debug)]
pub(super) struct Opening<R> {
    reader: R,
    wanted: usize,
    held: Vec<u8>,
}

impl<S: Send + 'static> Accept<TcpStream, S> for Prefaced {
    type Stream = Opened;
    type Service = S;
    type Future = Map<Timeout<Handshake<S>>, Finish<S>>;

    fn accept(&self, stream: TcpStream, service: S) -> Self::Future {
        let handshake = self.acceptor.accept(stream, service);
        let finish: Finish<S> = finished;
        timeout(self.patience, handshake).map(finish)
    }
}

fn finished<S>(shaken: Shaken<S>) -> io::Result<(Opened, S)> {
    let (stream, service) = shaken??;
    Ok((opened(stream), service))
}

fn opened(stream: Secure) -> Opened {
    let http2 = stream.get_ref().1.alpn_protocol() == Some(HTTP2);
    let (reader, writer) = split(stream);
    let opening = Opening {
        reader,
        wanted: if http2 { PREFACE } else { 0 },
        held: Vec::new(),
    };
    join(opening, writer)
}

impl<R: AsyncRead + Unpin> AsyncRead for Opening<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        while this.held.len() < this.wanted {
            let mut room = [0; PREFACE];
            let mut part = ReadBuf::new(&mut room[this.held.len()..]);
            ready!(Pin::new(&mut this.reader).poll_read(cx, &mut part))?;
            if part.filled().is_empty() {
                break;
            }
            this.held.extend_from_slice(part.filled());
        }
        this.wanted = 0;
        if this.held.is_empty() {
            return Pin::new(&mut this.reader).poll_read(cx, buf);
        }
        let given = this.held.len().min(buf.remaining());
        buf.put_slice(&this.held[..given]);
        this.held.drain(..given);
        Poll::Ready(Ok(()))
    }
}
