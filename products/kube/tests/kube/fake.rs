use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Datelike, Utc};
use keel::sdk::serde_json;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::crypto::ring::default_provider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig, ServerConnection, StreamOwned};
use tokio_tungstenite::tungstenite::WebSocket;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

pub(crate) const TOKEN: &str = "eyJhbGciOiJSUzI1NiJ9.c2VjcmV0LWtleQ.signature_of-the.key";
pub(crate) const CHANGED: [(&str, &str); 4] = [
    ("apps", "deployments"),
    ("", "configmaps"),
    ("", "services"),
    ("networking.k8s.io", "ingresses"),
];
pub(crate) const REVIEWS: &str = "/apis/authorization.k8s.io/v1/selfsubjectaccessreviews";
const HOLD: Duration = Duration::from_secs(60);
const NOT_ACCEPTABLE: &str = "406: Not Acceptable\n\nAvailable representations: ";

pub(crate) struct Authority(CertifiedIssuer<'static, KeyPair>);

pub(crate) struct Pair {
    pub cert: String,
    pub key: String,
}

impl Authority {
    pub(crate) fn new() -> Self {
        Self::of(CertificateParams::new(Vec::new()).expect("parameters"))
    }

    pub(crate) fn ending(at: DateTime<Utc>) -> Self {
        let part = |number: u32| u8::try_from(number).expect("a month or a day");
        let mut params = CertificateParams::new(Vec::new()).expect("parameters");
        params.not_after = rcgen::date_time_ymd(at.year(), part(at.month()), part(at.day()));
        Self::of(params)
    }

    fn of(mut params: CertificateParams) -> Self {
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let key = KeyPair::generate().expect("a key");
        Self(CertifiedIssuer::self_signed(params, key).expect("an authority"))
    }

    pub(crate) fn issue(&self, names: &[&str]) -> Pair {
        let key = KeyPair::generate().expect("a key");
        let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        let certificate = CertificateParams::new(names)
            .expect("parameters")
            .signed_by(&key, &self.0)
            .expect("a certificate");
        Pair {
            cert: certificate.pem(),
            key: key.serialize_pem(),
        }
    }

    pub(crate) fn pem(&self) -> String {
        self.0.pem()
    }

    pub(crate) fn pasted(&self) -> String {
        json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "type": "kubernetes.io/service-account-token",
            "metadata": {
                "name": "keel",
                "namespace": "keel-access",
                "labels": { "app.kubernetes.io/managed-by": "keelkube" },
            },
            "data": { "ca.crt": packed(&self.0.pem()), "token": packed(TOKEN) },
        })
        .to_string()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Seen {
    pub method: String,
    pub path: String,
    pub query: String,
    pub bearer: bool,
    pub certified: bool,
    pub upgrade: Option<String>,
    pub body: Value,
}

pub(crate) type Line = WebSocket<StreamOwned<ServerConnection, TcpStream>>;

pub(crate) enum Answer {
    Json(u16, Value),
    Warned(u16, Value, Vec<String>),
    Log(String, bool),
    Talk(fn(&mut Line)),
    Torn,
    Hold,
}

type Handler = dyn Fn(&Seen) -> Answer + Send + Sync;

pub(crate) struct Fake {
    pub address: String,
    pub authority: Arc<Authority>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    pub(crate) fn start(handler: impl Fn(&Seen) -> Answer + Send + Sync + 'static) -> Self {
        Self::under(&Arc::new(Authority::new()), &["127.0.0.1"], handler)
    }

    pub(crate) fn under(
        authority: &Arc<Authority>,
        names: &[&str],
        handler: impl Fn(&Seen) -> Answer + Send + Sync + 'static,
    ) -> Self {
        let pair = authority.issue(names);
        let provider = Arc::new(default_provider());
        let mut roots = RootCertStore::empty();
        roots.add(authority.0.der().clone()).expect("a root");
        let clients =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
                .allow_unauthenticated()
                .build()
                .expect("a verifier");
        let config = Arc::new(
            ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("the versions")
                .with_client_cert_verifier(clients)
                .with_single_cert(
                    vec![
                        CertificateDer::from_pem_slice(pair.cert.as_bytes())
                            .expect("the certificate"),
                    ],
                    PrivateKeyDer::from_pem_slice(pair.key.as_bytes()).expect("the key"),
                )
                .expect("a server"),
        );
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = format!("https://{}", listener.local_addr().expect("an address"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let handler: Arc<Handler> = Arc::new(handler);
        thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let (config, log, handler) = (config.clone(), log.clone(), handler.clone());
                thread::spawn(move || serve(socket, config, &log, &*handler));
            }
        });
        Self {
            address,
            authority: Arc::clone(authority),
            seen,
        }
    }

    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn kubeconfig(&self, users: &[(&str, Value)]) -> String {
        let contexts: Vec<Value> = users
            .iter()
            .map(|(name, _)| json!({ "name": name, "context": { "cluster": "office", "user": name } }))
            .collect();
        let users: Vec<Value> = users
            .iter()
            .map(|(name, user)| json!({ "name": name, "user": user }))
            .collect();
        json!({
            "apiVersion": "v1",
            "kind": "Config",
            "clusters": [{ "name": "office", "cluster": {
                "server": self.address,
                "certificate-authority-data": packed(&self.authority.0.pem()),
            } }],
            "contexts": contexts,
            "users": users,
        })
        .to_string()
    }
}

pub(crate) fn packed(text: &str) -> String {
    STANDARD.encode(text)
}

pub(crate) fn reviewed(allowed: bool) -> Answer {
    Answer::Json(201, json!({ "status": { "allowed": allowed } }))
}

pub(crate) fn well(seen: &Seen) -> Answer {
    let asked = &seen.body["spec"]["resourceAttributes"];
    let list = |items: Value| Answer::Json(200, json!({ "items": items }));
    match seen.path.as_str() {
        "/version" => Answer::Json(200, json!({ "gitVersion": "v1.33.6" })),
        REVIEWS => {
            let allowed = CHANGED.iter().any(|(group, resource)| {
                asked["group"] == *group && asked["resource"] == *resource
            }) && asked["namespace"] == "shop";
            reviewed(allowed)
        }
        "/api/v1/nodes" => list(json!([{ "metadata": { "name": "one" }, "status": {} }])),
        "/apis/apps/v1/deployments" => list(json!([
            deployment(
                "checkout",
                json!({ "kustomize.toolkit.fluxcd.io/name": "shop" })
            ),
            deployment("collector", json!({})),
        ])),
        "/apis/apps/v1/statefulsets"
        | "/apis/apps/v1/daemonsets"
        | "/apis/batch/v1/jobs"
        | "/apis/batch/v1/cronjobs" => list(json!([])),
        _ => Answer::Json(404, json!({ "message": "not found" })),
    }
}

pub(crate) fn added(seen: &Seen, kept: &mut BTreeSet<String>) -> Answer {
    let name = seen.body["metadata"]["name"].as_str().unwrap_or_default();
    let resource = seen.path.rsplit('/').next().unwrap_or_default();
    let path = format!("{}/{name}", seen.path);
    if kept.contains(&path) {
        let message = format!("{resource} \"{name}\" already exists");
        return Answer::Json(
            409,
            json!({ "reason": "AlreadyExists", "message": message }),
        );
    }
    let mut made = seen.body.clone();
    made["metadata"]["uid"] = json!(format!("u-{name}"));
    if !seen.query.contains("dryRun=All") {
        kept.insert(path);
    }
    Answer::Json(201, made)
}

fn deployment(name: &str, labels: Value) -> Value {
    json!({
        "metadata": { "name": name, "namespace": "shop", "uid": name, "generation": 1, "labels": labels },
        "spec": { "replicas": 1, "template": { "spec": { "containers": [{ "image": "shop/app:1" }] } } },
        "status": { "observedGeneration": 1, "replicas": 1, "readyReplicas": 1, "updatedReplicas": 1 },
    })
}

fn serve(socket: TcpStream, config: Arc<ServerConfig>, log: &Mutex<Vec<Seen>>, handler: &Handler) {
    socket.set_read_timeout(Some(HOLD)).expect("a timeout");
    let connection = ServerConnection::new(config).expect("a connection");
    let mut stream = StreamOwned::new(connection, socket);
    let Some((seen, takes_any)) = request(&mut stream) else {
        return;
    };
    log.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(seen.clone());
    if seen.upgrade.is_some() && !takes_any {
        let head = format!(
            "HTTP/1.1 406 Not Acceptable\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            NOT_ACCEPTABLE.len()
        );
        if stream
            .write_all(format!("{head}{NOT_ACCEPTABLE}").as_bytes())
            .is_ok()
        {
            stream.conn.send_close_notify();
            let _ = stream.flush();
        }
        return;
    }
    match handler(&seen) {
        Answer::Json(status, body) => told(&mut stream, status, &body, &[]),
        Answer::Warned(status, body, warnings) => told(&mut stream, status, &body, &warnings),
        Answer::Log(text, open) => {
            let head =
                "HTTP/1.1 200 Answer\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n";
            if stream.write_all(format!("{head}{text}").as_bytes()).is_ok()
                && stream.flush().is_ok()
            {
                if open {
                    let _ = stream.read(&mut [0; 1]);
                }
                stream.conn.send_close_notify();
                let _ = stream.flush();
            }
        }
        Answer::Talk(talk) => {
            let key = seen.upgrade.expect("a WebSocket is asked for");
            let head = format!(
                "HTTP/1.1 101 Answer\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\nSec-WebSocket-Protocol: v5.channel.k8s.io\r\n\r\n",
                derive_accept_key(key.as_bytes())
            );
            if stream.write_all(head.as_bytes()).is_ok() && stream.flush().is_ok() {
                let mut line = WebSocket::from_raw_socket(stream, Role::Server, None);
                talk(&mut line);
                let mut stream = line.into_inner();
                stream.conn.send_close_notify();
                let _ = stream.flush();
            }
        }
        Answer::Torn => {}
        Answer::Hold => {
            let _ = stream.read(&mut [0; 1]);
        }
    }
}

fn told(
    stream: &mut StreamOwned<ServerConnection, TcpStream>,
    status: u16,
    body: &Value,
    warnings: &[String],
) {
    let body = body.to_string();
    let warnings: String = warnings
        .iter()
        .map(|text| format!("Warning: 299 - \"{text}\"\r\n"))
        .collect();
    let head = format!(
        "HTTP/1.1 {status} Answer\r\nContent-Type: application/json\r\n{warnings}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    if stream.write_all(format!("{head}{body}").as_bytes()).is_ok() {
        stream.conn.send_close_notify();
        let _ = stream.flush();
    }
}

fn request(stream: &mut StreamOwned<ServerConnection, TcpStream>) -> Option<(Seen, bool)> {
    let mut raw = Vec::new();
    let mut byte = [0; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).ok()? == 0 {
            return None;
        }
        raw.push(byte[0]);
    }
    let head = String::from_utf8(raw).ok()?;
    let header = |name: &str| {
        head.lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
    };
    let length = header("content-length").map_or(Some(0), |length| length.parse().ok())?;
    let mut body = vec![0; length];
    stream.read_exact(&mut body).ok()?;
    let mut asked = head.split(' ');
    let method = asked.next()?.to_owned();
    let target = asked.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let takes_any = header("accept") == Some("*/*");
    let seen = Seen {
        method,
        path: path.to_owned(),
        query: query.to_owned(),
        bearer: header("authorization").is_some_and(|value| value == format!("Bearer {TOKEN}")),
        certified: stream.conn.peer_certificates().is_some(),
        upgrade: header("sec-websocket-key").map(str::to_owned),
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    };
    Some((seen, takes_any))
}
