use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::ring::default_provider;
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{RootCertStore, ServerConfig, ServerConnection, StreamOwned};

use crate::address;
use crate::client::{Client, LIMIT, LookUp};
use crate::reference::Host;
use crate::tls;

pub(super) const NAME: &str = "registry.example.com";
pub(super) const AUTH: &str = "auth.example.com";
pub(super) const INSIDE: &str = "inside.example.com";
pub(super) const SPLIT: &str = "split.example.com";
pub(super) const TRAP: &str = "trap.example.com";
const HOLD: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub(super) struct Seen {
    pub method: String,
    pub target: String,
    head: String,
}

impl Seen {
    pub(super) fn header(&self, name: &str) -> Option<&str> {
        self.head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
    }

    pub(super) fn pass(&self) -> Option<&str> {
        self.header("authorization")
    }
}

pub(super) enum Reply {
    Answer(u16, Vec<(&'static str, String)>, Vec<u8>),
    Silence,
}

pub(super) fn json(status: u16, body: &str) -> Reply {
    let kind = ("Content-Type", "application/json".to_owned());
    Reply::Answer(status, vec![kind], body.as_bytes().to_vec())
}

pub(super) fn challenge(offered: impl Into<String>) -> Reply {
    Reply::Answer(
        401,
        vec![("WWW-Authenticate", offered.into())],
        b"{}".to_vec(),
    )
}

type Handler = dyn Fn(&Seen) -> Reply + Send + Sync;

pub(super) struct Fake {
    pub port: u16,
    issuer: CertifiedIssuer<'static, KeyPair>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    pub(super) fn start(handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Self {
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let issuer = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
        let key = KeyPair::generate().unwrap();
        let certificate = CertificateParams::new(vec![NAME.to_owned(), AUTH.to_owned()])
            .unwrap()
            .signed_by(&key, &issuer)
            .unwrap();
        let config = Arc::new(
            ServerConfig::builder_with_provider(Arc::new(default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![certificate.der().clone()],
                    PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
                )
                .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let handler: Arc<Handler> = Arc::new(handler);
        thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let (config, log, handler) = (config.clone(), log.clone(), handler.clone());
                thread::spawn(move || serve(socket, config, &log, &*handler));
            }
        });
        Self { port, issuer, seen }
    }

    pub(super) fn host(&self) -> Host {
        self.host_named(NAME)
    }

    pub(super) fn host_named(&self, name: &str) -> Host {
        Host::parse(&format!("{name}:{}", self.port)).unwrap()
    }

    pub(super) fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    pub(super) fn client(&self) -> Client {
        self.client_within(LIMIT)
    }

    pub(super) fn client_within(&self, limit: Duration) -> Client {
        Self::client_at(&[self], vec![Ipv4Addr::LOCALHOST.into()], limit, |_| false)
    }

    pub(super) fn client_trusting(&self, other: &Self) -> Client {
        let places = vec![Ipv4Addr::LOCALHOST.into()];
        Self::client_at(&[self, other], places, LIMIT, |_| false)
    }

    pub(super) fn strict_client(&self, places: Vec<IpAddr>) -> Client {
        Self::client_at(&[self], places, LIMIT, address::is_closed)
    }

    fn client_at(
        trusted: &[&Self],
        places: Vec<IpAddr>,
        limit: Duration,
        closed: fn(IpAddr) -> bool,
    ) -> Client {
        let look_up: LookUp = Arc::new(move |_, _| {
            let places = places.clone();
            Box::pin(async move { Ok(places) })
        });
        Self::client_with(trusted, look_up, limit, closed)
    }

    pub(super) fn guarded_client(trusted: &[&Self]) -> Client {
        let look_up: LookUp = Arc::new(|name: String, _| {
            let places: &[&str] = match name.as_str() {
                NAME | AUTH => &["127.0.0.1"],
                INSIDE => &["10.0.0.7"],
                SPLIT => &["198.51.100.7", "10.0.0.7"],
                TRAP => &["198.51.100.7", "127.0.0.2"],
                _ => &[],
            };
            let places: Vec<IpAddr> = places.iter().map(|place| place.parse().unwrap()).collect();
            Box::pin(async move { Ok(places) })
        });
        Self::client_with(trusted, look_up, LIMIT, |place| {
            place != IpAddr::V4(Ipv4Addr::LOCALHOST) && address::is_closed(place)
        })
    }

    fn client_with(
        trusted: &[&Self],
        look_up: LookUp,
        limit: Duration,
        closed: fn(IpAddr) -> bool,
    ) -> Client {
        let mut roots = RootCertStore::empty();
        for fake in trusted {
            roots.add(fake.issuer.der().clone()).unwrap();
        }
        let verifier = WebPkiServerVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::new(default_provider()),
        )
        .build()
        .unwrap();
        Client::assembled(tls::config(verifier).unwrap(), limit, look_up, closed)
    }
}

fn serve(socket: TcpStream, config: Arc<ServerConfig>, log: &Mutex<Vec<Seen>>, handler: &Handler) {
    socket.set_read_timeout(Some(HOLD)).unwrap();
    let mut stream = StreamOwned::new(ServerConnection::new(config).unwrap(), socket);
    let Some(request) = request(&mut stream) else {
        return;
    };
    log.lock().unwrap().push(request.clone());
    let Reply::Answer(status, headers, body) = handler(&request) else {
        let _ = stream.read(&mut [0; 1]);
        return;
    };
    let mut head = format!("HTTP/1.1 {status} Answer\r\nConnection: close\r\n");
    if !headers.iter().any(|(name, _)| *name == "Transfer-Encoding") {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    if request.method != "HEAD" {
        bytes.extend(body);
    }
    if stream.write_all(&bytes).is_ok() {
        stream.conn.send_close_notify();
        let _ = stream.flush();
    }
}

fn request(stream: &mut StreamOwned<ServerConnection, TcpStream>) -> Option<Seen> {
    let mut raw = Vec::new();
    let mut byte = [0; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).ok()? == 0 {
            return None;
        }
        raw.push(byte[0]);
    }
    let head = String::from_utf8(raw).unwrap();
    let mut words = head.split(' ');
    Some(Seen {
        method: words.next()?.to_owned(),
        target: words.next()?.to_owned(),
        head: head.clone(),
    })
}
