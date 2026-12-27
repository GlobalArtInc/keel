use std::future::{Ready, ready};
use std::io::{self, IoSlice};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum_server::accept::Accept;
use ipnet::IpNet;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

use super::prompt;
use super::proxy::is_trusted;
use super::seats::{Seat, Seats};

const TOTAL: usize = 512;
const PER_ADDRESS: usize = 64;

#[derive(Clone, Debug)]
pub(super) struct Gate {
    trusted: Arc<[IpNet]>,
    seats: Seats,
}

#[derive(Debug)]
pub(super) struct Held {
    pub(super) stream: TcpStream,
    _seat: Option<Seat>,
}

impl Gate {
    pub(super) fn new(trusted: &[IpNet]) -> Self {
        Self::over(trusted, Seats::shrinking(TOTAL, PER_ADDRESS))
    }

    fn over(trusted: &[IpNet], seats: Seats) -> Self {
        Self {
            trusted: trusted.into(),
            seats,
        }
    }

    fn admit(&self, mut stream: TcpStream) -> io::Result<Held> {
        let peer = stream.peer_addr()?.ip();
        let seat = if is_trusted(Some(peer), &self.trusted) {
            None
        } else {
            let seat = self.seats.seat(peer);
            Some(seat.ok_or_else(|| io::Error::other(format!("no place is left for {peer}")))?)
        };
        prompt(&mut stream);
        Ok(Held {
            stream,
            _seat: seat,
        })
    }
}

impl<S> Accept<TcpStream, S> for Gate {
    type Stream = Held;
    type Service = S;
    type Future = Ready<io::Result<(Held, S)>>;

    fn accept(&self, stream: TcpStream, service: S) -> Self::Future {
        let entered = self.admit(stream).inspect_err(
            |error| tracing::debug!(%error, "a connection is closed before its handshake"),
        );
        ready(entered.map(|held| (held, service)))
    }
}

impl AsyncRead for Held {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Held {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};
    use std::time::Duration;

    use axum::Router;
    use axum::body::Body;
    use axum::extract::WebSocketUpgrade;
    use axum::response::Response;
    use axum::routing::get;
    use axum_server::tls_rustls::RustlsConfig;
    use futures::{StreamExt, stream};
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, ServerName};
    use rustls::{ClientConfig, RootCertStore};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::time::{sleep, timeout};
    use tokio_rustls::TlsConnector;
    use tokio_rustls::client::TlsStream;

    use super::super::secured;
    use super::*;
    use crate::tls::{Names, TlsMaterial};

    const IDLE: Duration = Duration::from_millis(100);
    const SLOW: Duration = Duration::from_millis(300);
    const SOON: Duration = Duration::from_secs(10);

    fn narrow(trusted: &[IpNet]) -> Gate {
        Gate::over(trusted, Seats::shrinking(TOTAL, 1))
    }

    async fn knock(gate: &Gate, listener: &TcpListener) -> (TcpStream, io::Result<Held>) {
        let addr = listener.local_addr().expect("its address");
        let (client, accepted) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let (stream, _) = accepted.expect("a connection");
        let entered = gate.accept(stream, ()).await;
        (client.expect("connected"), entered.map(|(held, ())| held))
    }

    #[tokio::test]
    async fn a_connection_over_the_limit_is_closed_unless_a_trusted_proxy_opened_it() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await;
        let listener = listener.expect("a port");
        let gate = narrow(&[]);
        let (_first, held) = knock(&gate, &listener).await;
        let held = held.expect("a place");
        let (mut second, refused) = knock(&gate, &listener).await;
        assert!(refused.is_err());
        assert_eq!(second.read(&mut [0]).await.expect("its end"), 0);
        drop(held);
        let (_third, again) = knock(&gate, &listener).await;
        again.expect("the place is free again");

        let trusting = narrow(&["127.0.0.0/8".parse().expect("a net")]);
        let (_one, first) = knock(&trusting, &listener).await;
        let (_other, second) = knock(&trusting, &listener).await;
        first.and(second).expect("a proxy is not counted");
    }

    struct Site {
        addr: SocketAddr,
        trusting: TlsConnector,
    }

    impl Site {
        async fn start(gate: Gate, handshake: Duration, idle: Duration) -> Self {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await;
            let listener = listener.expect("a port");
            let addr = listener.local_addr().expect("its address");
            let pair = TlsMaterial::generate(&Names::for_host(None, addr)).expect("a pair");
            let config = RustlsConfig::from_config(pair.server_config().expect("a config"));
            let listener = listener.into_std().expect("a listener");
            let server = secured(listener, config, gate, handshake, idle).expect("a server");
            let router = Router::new()
                .route("/slow", get(slow))
                .route("/echo", get(echo));
            tokio::spawn(server.serve(router.into_make_service()));

            let mut roots = RootCertStore::empty();
            let pem = pair.certificate_pem().as_bytes();
            let certificate = CertificateDer::from_pem_slice(pem).expect("a certificate");
            roots.add(certificate).expect("a trust anchor");
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let config = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("the protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
            let trusting = TlsConnector::from(Arc::new(config));
            Self { addr, trusting }
        }

        async fn dial(&self) -> io::Result<TlsStream<TcpStream>> {
            let wire = TcpStream::connect(self.addr).await?;
            let name = ServerName::try_from("localhost").expect("a name");
            self.trusting.connect(name, wire).await
        }

        async fn let_in(&self) -> TlsStream<TcpStream> {
            let entered = async {
                loop {
                    if let Ok(wire) = self.dial().await {
                        break wire;
                    }
                    sleep(Duration::from_millis(5)).await;
                }
            };
            let entered = timeout(SOON, entered).await;
            entered.expect("the place is free again")
        }
    }

    async fn slow() -> Body {
        Body::from_stream(stream::iter(["begun", "done"]).then(|word| async move {
            if word == "done" {
                sleep(SLOW).await;
            }
            Ok::<_, io::Error>(word)
        }))
    }

    async fn echo(upgrade: WebSocketUpgrade) -> Response {
        upgrade.on_upgrade(|mut socket| async move {
            while let Some(Ok(message)) = socket.recv().await {
                if socket.send(message).await.is_err() {
                    break;
                }
            }
        })
    }

    #[tokio::test]
    async fn a_silent_connection_is_closed_and_a_slow_answer_is_not() {
        let site = Site::start(Gate::new(&[]), SOON, IDLE).await;
        let mut wire = site.dial().await.expect("a handshake");
        let asked = b"GET /slow HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
        wire.write_all(asked).await.expect("the request");
        let mut heard = String::new();
        let answered = timeout(SOON, wire.read_to_string(&mut heard)).await;
        answered.expect("in time").expect("the whole answer");
        assert!(heard.contains("begun") && heard.contains("done"), "{heard}");

        let mut silent = site.dial().await.expect("a handshake");
        let ended = timeout(SOON, silent.read(&mut [0])).await.expect("closed");
        assert!(!matches!(ended, Ok(1..)), "it was told something");
    }

    #[tokio::test]
    async fn the_preface_of_http2_may_come_in_two_parts() {
        let site = Site::start(Gate::new(&[]), SOON, SOON).await;
        let wire = TcpStream::connect(site.addr).await.expect("connected");
        let name = ServerName::try_from("localhost").expect("a name");
        let http2 = site.trusting.with_alpn(vec![b"h2".to_vec()]);
        let mut wire = http2.connect(name, wire).await.expect("a handshake");
        let begun = wire.write_all(b"PRI * HTTP/2.0\r\n\r\n").await;
        begun.expect("its beginning");
        wire.flush().await.expect("sent");
        sleep(SLOW).await;
        let settings = b"SM\r\n\r\n\0\0\0\x04\0\0\0\0\0";
        wire.write_all(settings).await.expect("the rest");
        let mut heard = [0; 9];
        let answered = timeout(SOON, wire.read_exact(&mut heard)).await;
        answered.expect("in time").expect("a frame");
        assert_eq!(heard[3..], [4, 0, 0, 0, 0, 0], "{heard:?} is no SETTINGS");
    }

    #[tokio::test]
    async fn a_websocket_keeps_its_place_to_the_end_and_a_failed_handshake_gives_it_back() {
        let site = Site::start(narrow(&[]), SOON, IDLE).await;
        let mut plain = TcpStream::connect(site.addr).await.expect("connected");
        let empty_record = [0x16, 3, 3, 0, 0];
        plain.write_all(&empty_record).await.expect("sent");
        let ended = timeout(SOON, plain.read_to_end(&mut Vec::new())).await;
        assert!(ended.is_ok(), "a failed handshake leaves it open");

        let mut wire = site.dial().await.expect("the place is free again");
        let asked = b"GET /echo HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\n\
            Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: a2V5\r\n\r\n";
        wire.write_all(asked).await.expect("the request");
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(wire.read_u8().await.expect("the answer"));
        }
        assert!(head.starts_with(b"HTTP/1.1 101 "), "{head:?}");
        sleep(SLOW).await;
        assert!(site.dial().await.is_err(), "the place is still held");
        let sent = [0x82, 0x81, 0, 0, 0, 0, b'x'];
        wire.write_all(&sent).await.expect("a frame");
        let mut echoed = [0; 3];
        wire.read_exact(&mut echoed).await.expect("its echo");
        assert_eq!(echoed, [0x82, 0x01, b'x']);

        drop(wire);
        site.let_in().await;
    }

    #[tokio::test]
    async fn plain_http_holds_a_place_until_it_is_sent_to_https() {
        let site = Site::start(narrow(&[]), SOON, SOON).await;
        let mut plain = TcpStream::connect(site.addr).await.expect("connected");
        assert!(site.dial().await.is_err(), "the place is not held");
        let asked = b"GET /setup?key=a HTTP/1.1\r\nHost: localhost:1500\r\n\r\n";
        plain.write_all(asked).await.expect("the request");
        let mut heard = String::new();
        let answered = timeout(SOON, plain.read_to_string(&mut heard)).await;
        answered.expect("in time").expect("the whole answer");
        assert!(heard.starts_with("HTTP/1.1 307 "), "{heard}");
        let location = "\r\nLocation: https://localhost:1500/setup?key=a\r\n";
        assert!(heard.contains(location), "{heard}");
        drop(plain);
        site.let_in().await;
    }

    #[tokio::test]
    async fn a_plain_head_over_the_limit_is_refused_and_the_answer_arrives() {
        let site = Site::start(Gate::new(&[]), SOON, SOON).await;
        let mut plain = TcpStream::connect(site.addr).await.expect("connected");
        let long = "a".repeat(64 * 1024);
        let asked = format!("GET / HTTP/1.1\r\nHost: localhost\r\nX-Long: {long}\r\n\r\n");
        plain.write_all(asked.as_bytes()).await.expect("sent");
        let mut heard = String::new();
        let answered = timeout(SOON, plain.read_to_string(&mut heard)).await;
        answered.expect("in time").expect("the whole answer");
        assert!(heard.starts_with("HTTP/1.1 400 "), "{heard}");
        assert!(heard.ends_with("Open it with https://"), "{heard}");
    }

    #[tokio::test]
    async fn a_connection_that_never_finishes_its_greeting_gives_its_place_back() {
        for begun in ["", "GET / HTTP/1.1\r\n"] {
            let site = Site::start(narrow(&[]), SLOW, SOON).await;
            let mut wire = TcpStream::connect(site.addr).await.expect("connected");
            wire.write_all(begun.as_bytes()).await.expect("sent");
            let ended = timeout(SOON, wire.read(&mut [0])).await.expect("closed");
            assert!(!matches!(ended, Ok(1..)), "it was told something");
            site.let_in().await;
        }
    }

    #[tokio::test]
    async fn a_client_that_stays_after_its_answer_gives_its_place_back() {
        let site = Site::start(narrow(&[]), SLOW, SOON).await;
        let mut plain = TcpStream::connect(site.addr).await.expect("connected");
        let asked = b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
        plain.write_all(asked).await.expect("the request");
        let mut heard = String::new();
        let answered = timeout(SOON, plain.read_to_string(&mut heard)).await;
        answered.expect("in time").expect("the whole answer");
        assert!(heard.starts_with("HTTP/1.1 307 "), "{heard}");
        site.let_in().await;
        drop(plain);
    }

    #[tokio::test]
    async fn a_first_byte_of_neither_tls_nor_http_closes_the_connection_in_silence() {
        let site = Site::start(Gate::new(&[]), SOON, SOON).await;
        let mut wire = TcpStream::connect(site.addr).await.expect("connected");
        wire.write_all(&[0]).await.expect("sent");
        let ended = timeout(SOON, wire.read(&mut [0])).await.expect("closed");
        assert!(!matches!(ended, Ok(1..)), "it was told something");
    }
}
