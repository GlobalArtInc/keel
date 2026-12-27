use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use axum_server::accept::Accept;
use axum_server::tls_rustls::RustlsAcceptor;
use futures::TryFutureExt;
use futures::future::MapOk;
use tokio::io::{AsyncRead, Join, ReadBuf, ReadHalf, WriteHalf, join, split};
use tokio::net::TcpStream;

use super::gate::Gate;

const HTTP2: &[u8] = b"h2";
// https://www.rfc-editor.org/rfc/rfc9113#section-3.4
const PREFACE: usize = 24;

type Handshake<S> = <RustlsAcceptor<Gate> as Accept<TcpStream, S>>::Future;
type Secure = <RustlsAcceptor<Gate> as Accept<TcpStream, ()>>::Stream;
type Opened = Join<Opening<ReadHalf<Secure>>, WriteHalf<Secure>>;

#[derive(Clone, Debug)]
pub(super) struct Prefaced(pub(super) RustlsAcceptor<Gate>);

#[derive(Debug)]
pub(super) struct Opening<R> {
    reader: R,
    wanted: usize,
    held: Vec<u8>,
}

impl<S> Accept<TcpStream, S> for Prefaced {
    type Stream = Opened;
    type Service = S;
    type Future = MapOk<Handshake<S>, fn((Secure, S)) -> (Opened, S)>;

    fn accept(&self, stream: TcpStream, service: S) -> Self::Future {
        let handshake = self.0.accept(stream, service);
        handshake.map_ok::<_, fn(_) -> _>(|(stream, service)| (opened(stream), service))
    }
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
