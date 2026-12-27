use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::future::{Ready, ready};
use std::io::{self, IoSlice};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use axum_server::accept::Accept;
use ipnet::IpNet;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

use super::prompt;
use super::proxy::is_trusted;

const TOTAL: usize = 512;
const PER_ADDRESS: usize = 64;
const SHARE: usize = 8;
const NETWORK: u128 = u128::MAX << 64;

#[derive(Clone, Debug)]
pub(super) struct Gate {
    trusted: Arc<[IpNet]>,
    seats: Arc<Mutex<Seats>>,
}

#[derive(Debug)]
struct Seats {
    total: usize,
    per_address: usize,
    taken: usize,
    held: HashMap<IpAddr, usize>,
}

#[derive(Debug)]
struct Seat {
    seats: Arc<Mutex<Seats>>,
    place: IpAddr,
}

#[derive(Debug)]
pub(super) struct Held {
    pub(super) stream: TcpStream,
    _seat: Option<Seat>,
}

impl Gate {
    pub(super) fn new(trusted: &[IpNet]) -> Self {
        Self::over(trusted, Seats::default())
    }

    fn over(trusted: &[IpNet], seats: Seats) -> Self {
        Self {
            trusted: trusted.into(),
            seats: Arc::new(Mutex::new(seats)),
        }
    }

    fn admit(&self, mut stream: TcpStream) -> io::Result<Held> {
        let peer = stream.peer_addr()?.ip().to_canonical();
        let seat = if is_trusted(Some(peer), &self.trusted) {
            None
        } else {
            let seat = self.seat(peer);
            Some(seat.ok_or_else(|| io::Error::other(format!("no place is left for {peer}")))?)
        };
        prompt(&mut stream);
        Ok(Held {
            stream,
            _seat: seat,
        })
    }

    fn seat(&self, peer: IpAddr) -> Option<Seat> {
        let place = place(peer);
        locked(&self.seats).take(place).then(|| Seat {
            seats: self.seats.clone(),
            place,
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

impl Default for Seats {
    fn default() -> Self {
        Self {
            total: TOTAL,
            per_address: PER_ADDRESS,
            taken: 0,
            held: HashMap::new(),
        }
    }
}

impl Seats {
    fn take(&mut self, place: IpAddr) -> bool {
        let counted = !place.is_loopback();
        let free = self.total.saturating_sub(self.taken);
        let limit = if counted {
            self.per_address.min((free / SHARE).max(1))
        } else {
            self.per_address
        };
        let held = self.held.get(&place).copied().unwrap_or_default();
        if held >= limit || (counted && free == 0) {
            return false;
        }
        self.held.insert(place, held + 1);
        self.taken += usize::from(counted);
        true
    }

    fn leave(&mut self, place: IpAddr) {
        let Entry::Occupied(mut held) = self.held.entry(place) else {
            return;
        };
        if *held.get() > 1 {
            *held.get_mut() -= 1;
        } else {
            held.remove();
        }
        if !place.is_loopback() {
            self.taken = self.taken.saturating_sub(1);
        }
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        locked(&self.seats).leave(self.place);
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

fn locked(seats: &Mutex<Seats>) -> MutexGuard<'_, Seats> {
    seats.lock().unwrap_or_else(PoisonError::into_inner)
}

fn place(peer: IpAddr) -> IpAddr {
    match peer.to_canonical() {
        peer if peer.is_loopback() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(peer) => IpAddr::V6(Ipv6Addr::from_bits(peer.to_bits() & NETWORK)),
        peer => peer,
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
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

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    fn narrow(trusted: &[IpNet]) -> Gate {
        let seats = Seats {
            per_address: 1,
            ..Seats::default()
        };
        Gate::over(trusted, seats)
    }

    fn all(gate: &Gate, peer: IpAddr) -> Vec<Seat> {
        std::iter::from_fn(|| gate.seat(peer)).collect()
    }

    #[test]
    fn the_share_of_an_address_shrinks_and_a_newcomer_enters_until_the_last_place() {
        let gate = Gate::new(&[]);
        let held: Vec<Vec<Seat>> = (0..=u8::MAX)
            .map(|last| all(&gate, IpAddr::from([203, 0, 113, last])))
            .take_while(|seats| !seats.is_empty())
            .collect();
        let shares: Vec<usize> = held.iter().map(Vec::len).collect();
        assert_eq!(shares.iter().sum::<usize>(), TOTAL, "{shares:?}");
        assert_eq!(shares[0], 57, "{shares:?}");
        assert!(shares.is_sorted_by(|one, next| one >= next), "{shares:?}");
        assert_eq!(shares.last(), Some(&1), "{shares:?}");

        let newcomer = ip("198.51.100.7");
        assert!(gate.seat(newcomer).is_none(), "every place is taken");
        let mut near = all(&gate, ip("127.0.0.1"));
        assert_eq!(near.len(), PER_ADDRESS);
        assert!(gate.seat(ip("::1")).is_none(), "loopback is one address");
        near.pop();
        assert!(gate.seat(ip("::1")).is_some(), "its place is free again");
        drop(held);
        assert_eq!(all(&gate, newcomer).len(), 57);
        assert_eq!(locked(&gate.seats).taken, 0);
        assert_eq!(locked(&gate.seats).held.len(), 1, "only loopback is left");
    }

    #[test]
    fn a_network_of_ipv6_and_a_mapped_ipv4_address_are_one_address() {
        let gate = narrow(&[]);
        let _network = gate.seat(ip("2001:db8:0:1::1")).expect("a place");
        assert!(gate.seat(ip("2001:db8:0:1:ffff::2")).is_none());
        assert!(gate.seat(ip("2001:db8:0:2::1")).is_some());
        let _mapped = gate.seat(ip("::ffff:203.0.113.5")).expect("a place");
        assert!(gate.seat(ip("203.0.113.5")).is_none());
        assert!(gate.seat(ip("203.0.113.6")).is_some());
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
        async fn start(gate: Gate) -> Self {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await;
            let listener = listener.expect("a port");
            let addr = listener.local_addr().expect("its address");
            let pair = TlsMaterial::generate(&Names::for_host(None, addr)).expect("a pair");
            let config = RustlsConfig::from_config(pair.server_config().expect("a config"));
            let listener = listener.into_std().expect("a listener");
            let server = secured(listener, config, gate, IDLE).expect("a server");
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
        let site = Site::start(Gate::new(&[])).await;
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
    async fn a_websocket_keeps_its_place_to_the_end_and_a_failed_handshake_gives_it_back() {
        let site = Site::start(narrow(&[])).await;
        let mut plain = TcpStream::connect(site.addr).await.expect("connected");
        plain
            .write_all(b"GET / HTTP/1.1\r\n\r\n")
            .await
            .expect("sent");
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
        let returned = async {
            while site.dial().await.is_err() {
                sleep(Duration::from_millis(5)).await;
            }
        };
        let returned = timeout(SOON, returned).await;
        returned.expect("the place is free again");
    }
}
