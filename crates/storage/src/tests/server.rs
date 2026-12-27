use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::crypto::ring::default_provider;
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use tokio::sync::watch;
use tokio::time::timeout;

use crate::address::LookUp;
use crate::client::Client;
use crate::keys::Keys;
use crate::place::{Place, Style};

pub(super) const NAME: &str = "storage.example.com";
pub(super) const BUCKET: &str = "copies";
pub(super) const PREFIX: &str = "keel/site";
pub(super) const SECRET: &str = "hunter2-hunter2";
const HOLD: Duration = Duration::from_secs(60);
const SHORT: &[Duration] = &[Duration::from_millis(1); 5];

#[derive(Clone, Debug)]
pub(super) struct Seen {
    pub method: String,
    pub path: String,
    pub query: String,
    pub body: Vec<u8>,
    head: String,
}

impl Seen {
    pub(super) fn header(&self, name: &str) -> &str {
        self.head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map_or("", |(_, value)| value.trim())
    }

    pub(super) fn asks(&self, method: &str, query: &str) -> bool {
        self.method == method && self.query.contains(query)
    }
}

pub(super) enum Reply {
    Answer(u16, Vec<(&'static str, String)>, String),
    Silence,
}

pub(super) fn xml(status: u16, body: &str) -> Reply {
    Reply::Answer(status, Vec::new(), body.to_owned())
}

pub(super) fn refusal(status: u16, code: &str) -> Reply {
    xml(
        status,
        &format!("<Error><Code>{code}</Code><Message>the words of the storage</Message></Error>"),
    )
}

type Handler = dyn Fn(&Seen) -> Reply + Send + Sync;

pub(super) struct Fake {
    pub port: u16,
    pub ca: String,
    seen: watch::Sender<Vec<Seen>>,
}

impl Fake {
    pub(super) fn start(handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Self {
        Self::listen(None, String::new(), handler)
    }

    pub(super) fn start_secure(handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Self {
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let issuer = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
        let key = KeyPair::generate().unwrap();
        let certificate = CertificateParams::new(vec![NAME.to_owned()])
            .unwrap()
            .signed_by(&key, &issuer)
            .unwrap();
        let config = ServerConfig::builder_with_provider(Arc::new(default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![certificate.der().clone()],
                PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
            )
            .unwrap();
        Self::listen(Some(Arc::new(config)), issuer.pem(), handler)
    }

    fn listen(
        config: Option<Arc<ServerConfig>>,
        ca: String,
        handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = watch::Sender::new(Vec::new());
        let log = seen.clone();
        let handler: Arc<Handler> = Arc::new(handler);
        thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let (config, log, handler) = (config.clone(), log.clone(), handler.clone());
                thread::spawn(move || {
                    socket.set_read_timeout(Some(HOLD)).unwrap();
                    match config {
                        Some(config) => {
                            let session = ServerConnection::new(config).unwrap();
                            let mut stream = StreamOwned::new(session, socket);
                            serve(&mut stream, &log, &*handler);
                            stream.conn.send_close_notify();
                            let _ = stream.flush();
                        }
                        None => {
                            let mut stream: TcpStream = socket;
                            serve(&mut stream, &log, &*handler);
                        }
                    }
                });
            }
        });
        Self { port, ca, seen }
    }

    pub(super) fn seen(&self) -> Vec<Seen> {
        self.seen.borrow().clone()
    }

    pub(super) fn count(&self, method: &str, query: &str) -> usize {
        count(&self.seen.borrow(), method, query)
    }

    pub(super) async fn until(&self, number: usize, method: &str, query: &str) {
        let mut seen = self.seen.subscribe();
        let enough = seen.wait_for(|seen| count(seen, method, query) >= number);
        timeout(HOLD, enough).await.unwrap().unwrap();
    }

    pub(super) fn client(&self) -> Client {
        client_to(&format!("http://{NAME}:{}", self.port), None)
    }

    pub(super) fn secure_client(&self, ca: Option<&str>) -> Client {
        client_to(&format!("https://{NAME}:{}", self.port), ca)
    }
}

fn count(seen: &[Seen], method: &str, query: &str) -> usize {
    seen.iter().filter(|seen| seen.asks(method, query)).count()
}

fn client_to(endpoint: &str, ca: Option<&str>) -> Client {
    client_at(endpoint, ca, vec![Ipv4Addr::LOCALHOST.into()])
}

pub(super) fn client_at(endpoint: &str, ca: Option<&str>, places: Vec<IpAddr>) -> Client {
    let look_up: LookUp = Arc::new(move |_| {
        let places = places.clone();
        Box::pin(async move { Ok(places) })
    });
    client_by(endpoint, ca, look_up)
}

pub(super) fn client_by(endpoint: &str, ca: Option<&str>, look_up: LookUp) -> Client {
    let place = Place::new(endpoint, BUCKET, PREFIX, None, Style::Path).unwrap();
    let keys = Keys::new("ACCESS1", SECRET).unwrap();
    let mut client = Client::assembled(place, keys, ca, look_up).unwrap();
    client.pauses = SHORT;
    client
}

fn serve(stream: &mut (impl Read + Write), log: &watch::Sender<Vec<Seen>>, handler: &Handler) {
    let Some(request) = request(stream) else {
        return;
    };
    log.send_modify(|seen| seen.push(request.clone()));
    let Reply::Answer(status, headers, body) = handler(&request) else {
        let _ = stream.read(&mut [0; 1]);
        return;
    };
    let mut head = format!("HTTP/1.1 {status} Answer\r\nConnection: close\r\n");
    if !headers.iter().any(|(name, _)| *name == "Content-Length") {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    if request.method != "HEAD" {
        head.push_str(&body);
    }
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.flush();
}

fn request(stream: &mut impl Read) -> Option<Seen> {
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
    let method = words.next()?.to_owned();
    let target = words.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut seen = Seen {
        method,
        path: path.to_owned(),
        query: query.to_owned(),
        body: Vec::new(),
        head: head.clone(),
    };
    seen.body = vec![0; seen.header("content-length").parse().unwrap_or(0)];
    stream.read_exact(&mut seen.body).ok()?;
    Some(seen)
}
