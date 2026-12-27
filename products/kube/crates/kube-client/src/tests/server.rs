use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::crypto::ring::default_provider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig, ServerConnection, StreamOwned};
use serde_json::Value;
use tokio_tungstenite::tungstenite::WebSocket;
use tokio_tungstenite::tungstenite::protocol::Role;

use crate::address::{Name, Namespace, Pinned, Server};
use crate::client::{Client, Limits};
use crate::credential::{Credential, SecretText};
use crate::tls::{Authority, Names};

pub(super) const TOKEN: &str = "eyJhbGciOiJSUzI1NiJ9.c2VjcmV0LWtleQ.signature_of-the.key";

const PATIENT: Duration = Duration::from_secs(20);
const HASTY: Duration = Duration::from_secs(2);
const HOLD: Duration = Duration::from_secs(60);

pub(super) struct Ca(CertifiedIssuer<'static, KeyPair>);

pub(super) struct Pair {
    pub cert: String,
    pub key: String,
}

impl Ca {
    pub(super) fn new() -> Self {
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params
            .distinguished_name
            .push(DnType::CommonName, "kubernetes");
        Self(CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap())
    }

    pub(super) fn pem(&self) -> String {
        self.0.pem()
    }

    pub(super) fn issue(&self, name: &str, change: impl Fn(&mut CertificateParams)) -> Pair {
        let mut params = CertificateParams::new(vec![name.to_owned()]).unwrap();
        change(&mut params);
        let key = KeyPair::generate().unwrap();
        Pair {
            cert: params.signed_by(&key, &self.0).unwrap().pem(),
            key: key.serialize_pem(),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Seen {
    pub method: String,
    pub target: String,
    pub head: String,
    pub body: String,
    pub certified: bool,
}

impl Seen {
    pub(super) fn header(&self, name: &str) -> Option<&str> {
        self.head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
    }

    pub(super) fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

pub(super) type Line = WebSocket<StreamOwned<ServerConnection, TcpStream>>;

type Talk = dyn Fn(&mut Line) + Send + Sync;

pub(super) enum Reply {
    Json(u16, Value),
    Raw(Vec<u8>),
    Hold(Vec<u8>),
    Talk(Vec<u8>, Arc<Talk>),
}

type Handler = dyn Fn(&Seen) -> Reply + Send + Sync;

pub(super) struct Cluster {
    pub address: String,
    pub ca: Ca,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Cluster {
    pub(super) fn start(handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Self {
        let ca = Ca::new();
        let pair = ca.issue("127.0.0.1", |_| {});
        Self::with(ca, &pair, handler)
    }

    pub(super) fn with(
        ca: Ca,
        pair: &Pair,
        handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static,
    ) -> Self {
        let provider = Arc::new(default_provider());
        let mut roots = RootCertStore::empty();
        roots.add(ca.0.der().clone()).unwrap();
        let clients =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
                .allow_unauthenticated()
                .build()
                .unwrap();
        let config = Arc::new(
            ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_client_cert_verifier(clients)
                .with_single_cert(
                    vec![CertificateDer::from_pem_slice(pair.cert.as_bytes()).unwrap()],
                    PrivateKeyDer::from_pem_slice(pair.key.as_bytes()).unwrap(),
                )
                .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("https://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let handler: Arc<Handler> = Arc::new(handler);
        thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let (config, log, handler) = (config.clone(), log.clone(), handler.clone());
                thread::spawn(move || serve(socket, config, &log, &*handler));
            }
        });
        Self { address, ca, seen }
    }

    pub(super) fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    pub(super) fn client(&self) -> Client {
        self.client_with(token())
    }

    pub(super) fn client_with(&self, credential: Credential) -> Client {
        client(&self.address, &self.ca, credential, patient())
    }

    pub(super) fn hasty_client(&self) -> Client {
        let limits = Limits {
            answer: HASTY,
            follow_silence: HASTY,
            ..patient()
        };
        client(&self.address, &self.ca, token(), limits)
    }
}

pub(super) fn patient() -> Limits {
    Limits {
        connect: PATIENT,
        answer: PATIENT,
        silence: PATIENT,
        follow_silence: PATIENT,
        body: 64 << 10,
        values: 10_000,
        list_bytes: 256 << 10,
        list_items: 20,
        list_pages: 8,
        ..Limits::default()
    }
}

pub(super) fn hasty_to_connect() -> Limits {
    Limits {
        connect: HASTY,
        ..patient()
    }
}

pub(super) fn here(address: &str) -> Pinned {
    Server::parse(address)
        .unwrap()
        .pinned(vec![Ipv4Addr::LOCALHOST.into()])
        .unwrap()
}

pub(super) fn client(address: &str, ca: &Ca, credential: Credential, limits: Limits) -> Client {
    let authority = Authority::from_pem(&ca.pem()).unwrap();
    Client::limited(
        here(address),
        &authority,
        credential,
        Names::Address,
        limits,
    )
    .unwrap()
}

pub(super) fn token() -> Credential {
    Credential::Token(SecretText::new(format!("{TOKEN}\n")))
}

pub(super) fn shop() -> Namespace {
    Namespace::parse("shop").unwrap()
}

pub(super) fn name(text: &str) -> Name {
    Name::parse(text).unwrap()
}

fn serve(socket: TcpStream, config: Arc<ServerConfig>, log: &Mutex<Vec<Seen>>, handler: &Handler) {
    socket.set_read_timeout(Some(HOLD)).unwrap();
    let mut stream = StreamOwned::new(ServerConnection::new(config).unwrap(), socket);
    let Some(request) = request(&mut stream) else {
        return;
    };
    log.lock().unwrap().push(request.clone());
    let mut talk = None;
    let (bytes, hold) = match handler(&request) {
        Reply::Json(status, body) => {
            let body = body.to_string();
            let head = format!(
                "HTTP/1.1 {status} Answer\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            (format!("{head}{body}").into_bytes(), false)
        }
        Reply::Raw(bytes) => (bytes, false),
        Reply::Hold(bytes) => (bytes, true),
        Reply::Talk(bytes, held) => {
            talk = Some(held);
            (bytes, false)
        }
    };
    if stream
        .write_all(&bytes)
        .and_then(|()| stream.flush())
        .is_err()
    {
        return;
    }
    if let Some(talk) = talk {
        let mut line = WebSocket::from_raw_socket(stream, Role::Server, None);
        talk(&mut line);
        stream = line.into_inner();
    }
    if hold {
        let _ = stream.read(&mut [0; 1]);
    } else {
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
    let mut seen = Seen {
        method: words.next()?.to_owned(),
        target: words.next()?.to_owned(),
        head: head.clone(),
        body: String::new(),
        certified: stream.conn.peer_certificates().is_some(),
    };
    let length = seen
        .header("content-length")
        .map_or(0, |length| length.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).ok()?;
    seen.body = String::from_utf8(body).unwrap();
    Some(seen)
}
