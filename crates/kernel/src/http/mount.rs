use std::fs::Metadata;
use std::io;
use std::net::IpAddr;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, BodyDataStream, Bytes};
use axum::extract::{Request, State};
use axum::http::header::{
    ACCEPT, ACCEPT_LANGUAGE, ALLOW, CACHE_CONTROL, CONNECTION, CONTENT_LENGTH,
    CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, HOST, LOCATION, RETRY_AFTER, SET_COOKIE,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, request, response};
use axum::response::Response;
use axum::routing::any;
use futures::{StreamExt, stream};
use hyper::body::Incoming;
use hyper::client::conn::http1::{self, SendRequest};
use hyper_util::rt::TokioIo;
use ipnet::IpNet;
use nix::unistd::geteuid;
use tokio::fs;
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::auth::SESSION_COOKIE;
use super::proxy;
use super::seats::{Seat, Seats};
use super::{Readiness, Shared};

const PLACES: usize = 480;
const PLACES_PER_ADDRESS: usize = 128;
const SMALL: usize = 64 * 1024;
const LARGE_PLACES: usize = 32;
const LARGE_PLACES_PER_ADDRESS: usize = 8;
const METHODS: [Method; 3] = [Method::GET, Method::HEAD, Method::POST];
const ALLOWED: &str = "GET, HEAD, POST";
const AGAIN_AFTER: &str = "5";
const NO_STORE: &str = "no-store";
const HTML: &[u8] = b"text/html";
const PAGE: &str = "text/html; charset=utf-8";
const NOTHING: &str = "default-src 'none'; form-action 'none'; base-uri 'none'; \
    frame-ancestors 'none'; sandbox";
const OPENER_POLICY: HeaderName = HeaderName::from_static("cross-origin-opener-policy");
const PERMISSIONS_POLICY: HeaderName = HeaderName::from_static("permissions-policy");
const ITS_OWN_WINDOWS: &str = "same-origin";
const NO_KEYS: &str = "publickey-credentials-get=(), publickey-credentials-create=()";
const SERVICE_WORKER: HeaderName = HeaderName::from_static("service-worker");
const REPORTING: [&[u8]; 2] = [b"report-uri", b"report-to"];
const OF_PARTS: &[u8] = b"multipart";
const X_REAL_IP: HeaderName = HeaderName::from_static("x-real-ip");
const X_FORWARDED: &str = "x-forwarded-";
const ROOT: u32 = 0;

// https://www.rfc-editor.org/rfc/rfc9110#section-7.6.1
const BETWEEN_TWO: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];
const NOT_ASKED: [&str; 7] = [
    "authorization",
    "content-length",
    "cookie",
    "expect",
    "forwarded",
    "host",
    "x-real-ip",
];
const OF_ONE_ANSWER: [&str; 13] = [
    "cache-control",
    "content-disposition",
    "content-encoding",
    "content-length",
    "content-type",
    "cross-origin-resource-policy",
    "referrer-policy",
    "retry-after",
    "vary",
    "x-accel-buffering",
    "x-content-type-options",
    "x-dns-prefetch-control",
    "x-frame-options",
];

#[derive(Debug)]
pub struct Mount {
    pub path: &'static str,
    pub socket: &'static str,
    pub cookies: &'static [&'static str],
    pub body_limit: usize,
    pub off_pages: &'static [OffPage],
}

#[derive(Debug)]
pub struct OffPage {
    pub language: &'static str,
    pub html: &'static str,
}

#[derive(Clone, Copy, Debug)]
struct Patience {
    body: Duration,
    large_body: Duration,
    connect: Duration,
    answer: Duration,
    silence: Duration,
}

const PATIENCE: Patience = Patience {
    body: Duration::from_secs(10),
    large_body: Duration::from_secs(30),
    connect: Duration::from_secs(2),
    answer: Duration::from_secs(35),
    silence: Duration::from_secs(60),
};

#[derive(Clone, Copy)]
struct Identity {
    panel: u32,
    service: fn(&Metadata) -> u32,
}

#[derive(Clone)]
pub(super) struct Mounted {
    mount: &'static Mount,
    identity: Identity,
    trusted: Arc<[IpNet]>,
    readiness: Arc<Readiness>,
    seats: Seats,
    large: Seats,
    patience: Patience,
}

struct Held {
    bytes: Bytes,
    _place: Arc<Seat>,
}

#[derive(Debug, thiserror::Error)]
enum Refusal {
    #[error("the method is not one of GET, HEAD and POST")]
    Method,
    #[error("the address or the name the request came to is not known")]
    Unknown,
    #[error("the name the request came to is an address no policy can hold")]
    Unnameable,
    #[error("the request is for the script of a service worker")]
    Worker,
    #[error("the body of the request is over the limit or broke off")]
    TooLarge,
    #[error("the body of the request did not come in time")]
    TooSlow,
    #[error("no place is left")]
    Full,
    #[error("the server stops")]
    Stopping,
    #[error("the socket does not take the connection: {0}")]
    Closed(#[source] io::Error),
    #[error("the socket did not take the connection in time")]
    Busy,
    #[error("the directory of the socket, of uid {0}, is not one of a service")]
    Unowned(u32),
    #[error("uid {listener} listens on the socket in place of uid {service}")]
    Foreign { listener: u32, service: u32 },
    #[error("the answer did not begin in time")]
    Silent,
    #[error("the answer is broken: {0}")]
    Broken(#[source] hyper::Error),
    #[error("the answer wants another protocol")]
    Switching,
    #[error("the answer leads out of the mount")]
    Elsewhere,
    #[error("the answer comes in parts with headers of their own")]
    Parts,
}

struct Visitor {
    address: IpAddr,
    host: String,
}

struct Line {
    sender: SendRequest<Body>,
    task: JoinHandle<()>,
}

struct Relay {
    chunks: BodyDataStream,
    drained: watch::Receiver<bool>,
    silence: Duration,
    _line: Line,
    _seat: Seat,
}

impl Mounted {
    pub(super) fn new(mount: &'static Mount, state: &Shared) -> Self {
        Self {
            mount,
            identity: Identity {
                panel: geteuid().as_raw(),
                service: Metadata::uid,
            },
            trusted: state.options.trusted_proxies.as_slice().into(),
            readiness: state.readiness.clone(),
            seats: Seats::shrinking(PLACES, PLACES_PER_ADDRESS),
            large: Seats::new(LARGE_PLACES, LARGE_PLACES_PER_ADDRESS),
            patience: PATIENCE,
        }
    }

    pub(super) fn routes<S: Clone + Send + Sync + 'static>(self) -> Router<S> {
        let path = self.mount.path;
        Router::new()
            .route(path, any(serve))
            .route(&format!("{path}/"), any(serve))
            .route(&format!("{path}/{{*rest}}"), any(serve))
            .with_state(self)
    }

    async fn answer(&self, request: Request) -> Result<Response, Refusal> {
        let (head, body) = request.into_parts();
        if !METHODS.contains(&head.method) {
            return Err(Refusal::Method);
        }
        if head.headers.contains_key(SERVICE_WORKER) {
            return Err(Refusal::Worker);
        }
        let visitor = self.visitor(&head)?;
        let policy = self.mount.policy(&visitor.host)?;
        let seat = self.seats.seat(visitor.address).ok_or(Refusal::Full)?;
        let mut drained = self.readiness.drained();
        let (answer, line) = tokio::select! {
            biased;
            () = stopping(&mut drained) => return Err(Refusal::Stopping),
            answered = self.asked(head, visitor, body) => answered?,
        };
        let (head, body) = answer.into_parts();
        if head.status.is_informational() {
            return Err(Refusal::Switching);
        }
        if !self.mount.keeps(&head) {
            return Err(Refusal::Elsewhere);
        }
        let mut types = head.headers.get_all(CONTENT_TYPE).iter();
        if types.any(|kind| names(kind, OF_PARTS)) {
            return Err(Refusal::Parts);
        }
        let relay = Relay {
            chunks: Body::new(body).into_data_stream(),
            drained,
            silence: self.patience.silence,
            _line: line,
            _seat: seat,
        };
        Ok(self.mount.dressed(&head, policy, relay.into_body()))
    }

    fn visitor(&self, head: &request::Parts) -> Result<Visitor, Refusal> {
        let is_trusted = proxy::is_trusted(proxy::peer(&head.extensions), &self.trusted);
        let is_named_once = head.headers.get_all(HOST).iter().count() < 2;
        let host = proxy::authority(&head.headers, &head.uri, is_trusted)
            .filter(|host| is_named_once && proxy::is_authority(host))
            .ok_or(Refusal::Unknown)?;
        if host.starts_with('[') {
            return Err(Refusal::Unnameable);
        }
        let address = proxy::address_behind(&head.headers, &head.extensions, &self.trusted);
        match address {
            Some(address) if is_plain(host) => Ok(Visitor {
                address: address.to_canonical(),
                host: host.to_owned(),
            }),
            _ => Err(Refusal::Unknown),
        }
    }

    async fn asked(
        &self,
        head: request::Parts,
        visitor: Visitor,
        body: Body,
    ) -> Result<(Response<Incoming>, Line), Refusal> {
        let (body, _place) = self.taken(&head, &visitor, body).await?;
        let request = self.mount.passed_on(&head, visitor, body)?;
        let stream = timeout(self.patience.connect, self.connected())
            .await
            .map_err(|_| Refusal::Busy)??;
        let mut line = Line::over(stream).await.map_err(Refusal::Broken)?;
        let answer = timeout(self.patience.answer, line.sender.send_request(request))
            .await
            .map_err(|_| Refusal::Silent)?
            .map_err(Refusal::Broken)?;
        Ok((answer, line))
    }

    async fn taken(
        &self,
        head: &request::Parts,
        visitor: &Visitor,
        body: Body,
    ) -> Result<(Bytes, Option<Arc<Seat>>), Refusal> {
        let length = length_of(&head.headers);
        if length.is_some_and(|length| length > self.mount.body_limit) {
            return Err(Refusal::TooLarge);
        }
        let Some(length) = length.filter(|length| *length > SMALL) else {
            let limit = length.unwrap_or(SMALL).min(self.mount.body_limit);
            return Ok((read(body, limit, self.patience.body).await?, None));
        };
        let place = self.large.seat(visitor.address).ok_or(Refusal::Full)?;
        let place = Arc::new(place);
        let bytes = Bytes::from_owner(Held {
            bytes: read(body, length, self.patience.large_body).await?,
            _place: place.clone(),
        });
        Ok((bytes, Some(place)))
    }

    async fn connected(&self) -> Result<UnixStream, Refusal> {
        let service = self.service().await?;
        let stream = UnixStream::connect(self.mount.socket)
            .await
            .map_err(Refusal::Closed)?;
        let listener = stream.peer_cred().map_err(Refusal::Closed)?.uid();
        match listener == service {
            true => Ok(stream),
            false => Err(Refusal::Foreign { listener, service }),
        }
    }

    async fn service(&self) -> Result<u32, Refusal> {
        let socket = Path::new(self.mount.socket);
        let directory = socket.parent().unwrap_or(socket);
        let found = fs::symlink_metadata(directory)
            .await
            .map_err(Refusal::Closed)?;
        let owner = (self.identity.service)(&found);
        match found.is_dir() && owner != ROOT && owner != self.identity.panel {
            true => Ok(owner),
            false => Err(Refusal::Unowned(owner)),
        }
    }
}

impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl Mount {
    fn passed_on(
        &self,
        head: &request::Parts,
        visitor: Visitor,
        body: Bytes,
    ) -> Result<request::Request<Body>, Refusal> {
        let target = head.uri.path_and_query().ok_or(Refusal::Unknown)?;
        let mut request = request::Request::new(Body::from(body));
        *request.method_mut() = head.method.clone();
        *request.uri_mut() = Uri::from(target.clone());
        let mut headers = end_to_end(&head.headers, |name, _| {
            !NOT_ASKED.contains(&name.as_str()) && !name.as_str().starts_with(X_FORWARDED)
        });
        let host = HeaderValue::try_from(visitor.host);
        headers.insert(HOST, host.map_err(|_| Refusal::Unknown)?);
        let address = HeaderValue::from_str(&visitor.address.to_string());
        headers.insert(X_REAL_IP, address.map_err(|_| Refusal::Unknown)?);
        if let Some(cookies) = self.cookies_in(&head.headers) {
            headers.insert(COOKIE, cookies);
        }
        *request.headers_mut() = headers;
        Ok(request)
    }

    fn off_page(&self, request: &Request) -> Option<&'static str> {
        let headers = request.headers();
        let is_opened = [Method::GET, Method::HEAD].contains(request.method())
            && headers
                .get_all(ACCEPT)
                .iter()
                .any(|kinds| names(kinds, HTML));
        if !is_opened {
            return None;
        }
        let language = headers
            .get(ACCEPT_LANGUAGE)
            .and_then(|languages| languages.to_str().ok())
            .and_then(|languages| languages.split([',', ';', '-']).next())
            .unwrap_or_default()
            .trim();
        self.off_pages
            .iter()
            .find(|page| page.language.eq_ignore_ascii_case(language))
            .or(self.off_pages.first())
            .map(|page| page.html)
    }

    fn policy(&self, host: &str) -> Result<HeaderValue, Refusal> {
        let own = format!("https://{host}{}/", self.path);
        let policy = format!(
            "default-src {own}; script-src {own}; style-src {own} 'unsafe-inline'; \
             img-src {own} data: blob:; connect-src {own}; frame-src {own}; worker-src 'none'; \
             object-src 'none'; form-action {own}; base-uri 'none'; frame-ancestors 'self'"
        );
        HeaderValue::try_from(policy).map_err(|_| Refusal::Unknown)
    }

    fn keeps(&self, head: &response::Parts) -> bool {
        if !head.status.is_redirection() || head.status == StatusCode::NOT_MODIFIED {
            return true;
        }
        let mut targets = head.headers.get_all(LOCATION).iter();
        targets.next().is_some_and(|target| self.is_page(target)) && targets.next().is_none()
    }

    fn is_page(&self, target: &HeaderValue) -> bool {
        target.as_bytes().strip_prefix(self.path.as_bytes()) == Some(b"/")
    }

    fn dressed(&self, head: &response::Parts, policy: HeaderValue, body: Body) -> Response {
        let mut response = Response::new(body);
        *response.status_mut() = head.status;
        let mut headers = end_to_end(&head.headers, |name, value| match *name {
            SET_COOKIE => self.lets(name_of(value.as_bytes())),
            LOCATION => self.is_page(value),
            CONTENT_SECURITY_POLICY => !REPORTING.iter().any(|directive| names(value, directive)),
            _ => OF_ONE_ANSWER.contains(&name.as_str()),
        });
        headers.append(CONTENT_SECURITY_POLICY, policy);
        headers.insert(OPENER_POLICY, HeaderValue::from_static(ITS_OWN_WINDOWS));
        headers.insert(PERMISSIONS_POLICY, HeaderValue::from_static(NO_KEYS));
        *response.headers_mut() = headers;
        response
    }

    fn cookies_in(&self, headers: &HeaderMap) -> Option<HeaderValue> {
        let pairs: Vec<&[u8]> = headers
            .get_all(COOKIE)
            .iter()
            .flat_map(|value| value.as_bytes().split(|byte| *byte == b';'))
            .map(<[u8]>::trim_ascii)
            .filter(|pair| self.lets(name_of(pair)))
            .collect();
        match pairs.is_empty() {
            true => None,
            false => HeaderValue::from_bytes(&pairs.join(b"; ".as_slice())).ok(),
        }
    }

    fn lets(&self, cookie: &[u8]) -> bool {
        cookie != SESSION_COOKIE.as_bytes()
            && self.cookies.iter().any(|known| known.as_bytes() == cookie)
    }
}

impl Refusal {
    fn status(&self) -> StatusCode {
        match self {
            Self::Method => StatusCode::METHOD_NOT_ALLOWED,
            Self::Unknown => StatusCode::BAD_REQUEST,
            Self::Unnameable => StatusCode::MISDIRECTED_REQUEST,
            Self::Worker => StatusCode::FORBIDDEN,
            Self::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::TooSlow => StatusCode::REQUEST_TIMEOUT,
            Self::Full
            | Self::Stopping
            | Self::Closed(_)
            | Self::Busy
            | Self::Unowned(_)
            | Self::Foreign { .. }
            | Self::Silent
            | Self::Broken(_)
            | Self::Switching
            | Self::Elsewhere
            | Self::Parts => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    fn is_of_the_service(&self) -> bool {
        match self {
            Self::Closed(_) => !self.is_off(),
            Self::Busy
            | Self::Unowned(_)
            | Self::Foreign { .. }
            | Self::Silent
            | Self::Broken(_)
            | Self::Switching
            | Self::Elsewhere
            | Self::Parts => true,
            _ => false,
        }
    }

    fn is_off(&self) -> bool {
        matches!(
            self,
            Self::Closed(error) if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            )
        )
    }

    fn response(&self, off_page: Option<&'static str>) -> Response {
        let page = off_page.filter(|_| self.is_off());
        let mut response = Response::new(page.map_or_else(Body::empty, Body::from));
        let status = self.status();
        *response.status_mut() = status;
        let headers = response.headers_mut();
        headers.insert(CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
        headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(NOTHING));
        if page.is_some() {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(PAGE));
        }
        match status {
            StatusCode::SERVICE_UNAVAILABLE => {
                headers.insert(RETRY_AFTER, HeaderValue::from_static(AGAIN_AFTER));
            }
            StatusCode::METHOD_NOT_ALLOWED => {
                headers.insert(ALLOW, HeaderValue::from_static(ALLOWED));
            }
            _ => {}
        }
        response
    }
}

impl Line {
    async fn over(stream: UnixStream) -> Result<Self, hyper::Error> {
        let (sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
        let task = tokio::spawn(async move {
            if let Err(error) = connection.await {
                tracing::debug!(%error, "a connection to the socket of a mount broke");
            }
        });
        Ok(Self { sender, task })
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Relay {
    fn into_body(self) -> Body {
        Body::from_stream(stream::unfold(Some(self), |relay| async move {
            let mut relay = relay?;
            match relay.next().await {
                Ok(chunk) => Some((Ok(chunk?), Some(relay))),
                Err(error) => Some((Err(error), None)),
            }
        }))
    }

    async fn next(&mut self) -> Result<Option<Bytes>, axum::Error> {
        let chunk = timeout(self.silence, self.chunks.next());
        tokio::select! {
            biased;
            () = stopping(&mut self.drained) => Err(axum::Error::new(Refusal::Stopping)),
            chunk = chunk => match chunk {
                Ok(chunk) => chunk.transpose(),
                Err(late) => Err(axum::Error::new(late)),
            },
        }
    }
}

async fn serve(State(mounted): State<Mounted>, request: Request) -> Response {
    let off_page = mounted.mount.off_page(&request);
    mounted.answer(request).await.unwrap_or_else(|refusal| {
        let mount = mounted.mount.path;
        match refusal.is_of_the_service() {
            true => tracing::warn!(mount, %refusal, "a request to a mount is refused"),
            false => tracing::debug!(mount, %refusal, "a request to a mount is refused"),
        }
        refusal.response(off_page)
    })
}

async fn read(body: Body, limit: usize, patience: Duration) -> Result<Bytes, Refusal> {
    let reading = async {
        let mut chunks = body.into_data_stream();
        let mut bytes = Vec::<u8>::new();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|_| Refusal::TooLarge)?;
            if chunk.len() > limit - bytes.len() {
                return Err(Refusal::TooLarge);
            }
            if bytes.is_empty() {
                bytes.reserve_exact(limit);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes.into())
    };
    timeout(patience, reading)
        .await
        .map_err(|_| Refusal::TooSlow)?
}

async fn stopping(drained: &mut watch::Receiver<bool>) {
    if drained.wait_for(|is_draining| *is_draining).await.is_err() {
        tracing::debug!("the kernel is gone, so its mounts stop");
    }
}

fn length_of(headers: &HeaderMap) -> Option<usize> {
    let mut lengths = headers.get_all(CONTENT_LENGTH).iter();
    let length = lengths.next().filter(|_| lengths.next().is_none());
    length?.to_str().ok()?.parse().ok()
}

fn end_to_end(
    headers: &HeaderMap,
    passes: impl Fn(&HeaderName, &HeaderValue) -> bool,
) -> HeaderMap {
    let named: Vec<String> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|name| name.trim().to_ascii_lowercase())
        .collect();
    let mut passed = HeaderMap::new();
    for (name, value) in headers {
        let is_between_two = BETWEEN_TWO.contains(&name.as_str())
            || named.iter().any(|named| named == name.as_str());
        if !is_between_two && passes(name, value) {
            passed.append(name.clone(), value.clone());
        }
    }
    passed
}

fn is_plain(host: &str) -> bool {
    let (name, port) = host.split_once(':').unwrap_or((host, "0"));
    !name.is_empty()
        && !port.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        && port.bytes().all(|byte| byte.is_ascii_digit())
}

fn names(value: &HeaderValue, word: &[u8]) -> bool {
    let mut parts = value.as_bytes().windows(word.len());
    parts.any(|part| part.eq_ignore_ascii_case(word))
}

fn name_of(cookie: &[u8]) -> &[u8] {
    let pair = cookie.split(|byte| *byte == b';').next().unwrap_or(cookie);
    match pair.iter().position(|byte| *byte == b'=') {
        Some(at) => pair[..at].trim_ascii(),
        None => &[],
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};

    use axum::body::{HttpBody, to_bytes};
    use axum::extract::ConnectInfo;
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;
    use tower::ServiceExt;

    use super::*;

    const LIMIT: usize = 512 * 1024;
    const SOON: Duration = Duration::from_millis(200);
    const LONG: Duration = Duration::from_secs(20);
    const PEER: [u8; 4] = [203, 0, 113, 7];
    const OPENED: [(&str, &str); 1] = [("accept", "text/html,application/xml;q=0.9,*/*;q=0.8")];
    const OFF: &str = "<p>The service is off.</p>";
    const AUS: &str = "<p>Der Dienst ist aus.</p>";
    const WHOLE: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
    const OPEN: &str = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\ndata:1\r\n";
    const QUICK: Patience = Patience {
        body: LONG,
        large_body: LONG,
        connect: LONG,
        answer: LONG,
        silence: LONG,
    };
    const ITS_OWN: Identity = Identity {
        panel: u32::MAX,
        service: |_| geteuid().as_raw(),
    };

    struct Stub {
        listener: Option<UnixListener>,
        mounted: Mounted,
        _folder: TempDir,
    }

    impl Stub {
        fn new(patience: Patience) -> Self {
            let folder = tempfile::tempdir().expect("a folder");
            let socket = folder.path().join("http.sock");
            let listener = UnixListener::bind(&socket).expect("a socket");
            let mount = Box::leak(Box::new(Mount {
                path: "/beside",
                socket: Box::leak(socket.display().to_string().into_boxed_str()),
                cookies: &["__Host-beside", SESSION_COOKIE],
                body_limit: LIMIT,
                off_pages: &[
                    OffPage {
                        language: "en",
                        html: OFF,
                    },
                    OffPage {
                        language: "de",
                        html: AUS,
                    },
                ],
            }));
            Self {
                listener: Some(listener),
                mounted: Mounted {
                    mount,
                    identity: ITS_OWN,
                    trusted: [IpNet::from(IpAddr::from([10, 0, 0, 1]))].into(),
                    readiness: Readiness::new(),
                    seats: Seats::new(4, 2),
                    large: Seats::new(LARGE_PLACES, LARGE_PLACES_PER_ADDRESS),
                    patience,
                },
                _folder: folder,
            }
        }

        async fn ask(&self, request: Request) -> Response {
            let router: Router = self.mounted.clone().routes();
            router.oneshot(request).await.expect("an answer")
        }

        async fn accept(&self) -> UnixStream {
            let listener = self.listener.as_ref().expect("a listener");
            listener.accept().await.expect("a connection").0
        }

        async fn told(&self, request: Request, answer: &str) -> (Response, String, UnixStream) {
            let stub = async {
                let mut stream = self.accept().await;
                let asked = heard(&mut stream).await;
                stream.write_all(answer.as_bytes()).await.expect("written");
                (asked, stream)
            };
            let (answer, (asked, stream)) = tokio::join!(self.ask(request), stub);
            (answer, asked, stream)
        }
    }

    async fn heard(stream: &mut UnixStream) -> String {
        let mut asked = Vec::new();
        loop {
            stream.read_buf(&mut asked).await.expect("a request");
            let text = String::from_utf8_lossy(&asked);
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let length = head.lines().find_map(|line| {
                let (name, value) = line.split_once(": ")?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.parse::<usize>().expect("a length"))
            });
            if body.len() >= length.unwrap_or_default() {
                return text.into_owned();
            }
        }
    }

    fn from(peer: [u8; 4], uri: &str, headers: &[(&str, &str)], body: Body) -> Request {
        let mut request = Request::builder().uri(uri);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let mut request = request.body(body).expect("a request");
        let peer = SocketAddr::from((Ipv4Addr::from(peer), 40000));
        request.extensions_mut().insert(ConnectInfo(peer));
        request
    }

    fn get(uri: &str, headers: &[(&str, &str)]) -> Request {
        let headers = [&[("host", "panel.example:1500")][..], headers].concat();
        from(PEER, uri, &headers, Body::empty())
    }

    fn post(peer: [u8; 4], length: Option<usize>, body: Body) -> Request {
        let length = length.map(|length| length.to_string());
        let mut headers = vec![("host", "a.example")];
        headers.extend(
            length
                .iter()
                .map(|length| ("content-length", length.as_str())),
        );
        let mut request = from(peer, "/beside/act", &headers, body);
        *request.method_mut() = Method::POST;
        request
    }

    async fn is_freed(seats: &Seats) {
        let is_free = async {
            while seats.seat(PEER.into()).is_none() {
                tokio::task::yield_now().await;
            }
        };
        timeout(LONG, is_free).await.expect("a free place");
    }

    fn lines(asked: &str) -> Vec<&str> {
        let (head, _) = asked.split_once("\r\n\r\n").expect("a head");
        let mut lines: Vec<&str> = head.lines().collect();
        lines[1..].sort_unstable();
        lines
    }

    async fn whole(answer: Response) -> String {
        let bytes = to_bytes(answer.into_body(), usize::MAX).await;
        String::from_utf8_lossy(&bytes.expect("a body")).into_owned()
    }

    fn headers_of<'a>(answer: &'a Response, name: &str) -> Vec<&'a str> {
        let values = answer.headers().get_all(name).iter();
        values.map(|value| value.to_str().expect("text")).collect()
    }

    fn is_kept_apart(answer: &Response, host: &str) {
        let own = format!("https://{host}/beside/");
        let ours = format!(
            "default-src {own}; script-src {own}; style-src {own} 'unsafe-inline'; \
             img-src {own} data: blob:; connect-src {own}; frame-src {own}; worker-src 'none'; \
             object-src 'none'; form-action {own}; base-uri 'none'; frame-ancestors 'self'"
        );
        let policies = headers_of(answer, "content-security-policy");
        assert_eq!(policies.last(), Some(&ours.as_str()), "{policies:?}");
        let opener = headers_of(answer, "cross-origin-opener-policy");
        assert_eq!(opener, ["same-origin"]);
        assert_eq!(
            headers_of(answer, "permissions-policy"),
            ["publickey-credentials-get=(), publickey-credentials-create=()"]
        );
    }

    fn is_refused(answer: &Response, status: StatusCode) {
        is_bare(answer, status);
        assert_eq!(answer.headers().get(CONTENT_TYPE), None);
        assert_eq!(answer.body().size_hint().exact(), Some(0));
    }

    fn is_bare(answer: &Response, status: StatusCode) {
        assert_eq!(answer.status(), status);
        let header = |name: &str| answer.headers().get(name).map(|value| value.as_bytes());
        assert_eq!(header("cache-control"), Some(&b"no-store"[..]));
        let policies = headers_of(answer, "content-security-policy");
        assert_eq!(
            policies,
            ["default-src 'none'; form-action 'none'; base-uri 'none'; \
                 frame-ancestors 'none'; sandbox"]
        );
        let again = (status == StatusCode::SERVICE_UNAVAILABLE).then_some(&b"5"[..]);
        assert_eq!(header("retry-after"), again);
    }

    #[tokio::test]
    async fn a_request_keeps_its_path_and_query_and_loses_what_is_meant_for_the_panel() {
        let stub = Stub::new(QUICK);
        let request = get(
            "https://panel.example:1500/beside/a%2Fb/../c?folder=%D0%AF&x",
            &[
                ("accept", "text/html"),
                ("authorization", "Bearer secret"),
                ("connection", "keep-alive, X-Once"),
                (
                    "cookie",
                    "__Host-Http-keel_session=secret; __Host-beside=one",
                ),
                ("cookie", "__Host-beside-not=two;__Host-beside=three=3"),
                ("forwarded", "for=192.0.2.1"),
                ("upgrade", "websocket"),
                ("x-forwarded-for", "192.0.2.1"),
                ("x-forwarded-host", "evil.example"),
                ("x-once", "1"),
                ("x-real-ip", "192.0.2.1"),
            ],
        );
        let (answer, asked, _stream) = stub.told(request, WHOLE).await;
        assert_eq!(whole(answer).await, "ok");
        assert_eq!(
            lines(&asked),
            [
                "GET /beside/a%2Fb/../c?folder=%D0%AF&x HTTP/1.1",
                "accept: text/html",
                "cookie: __Host-beside=one; __Host-beside=three=3",
                "host: panel.example:1500",
                "x-real-ip: 203.0.113.7",
            ]
        );
    }

    #[tokio::test]
    async fn a_trusted_proxy_names_the_visitor_and_the_host_and_nobody_else_does() {
        let forwarded = [
            ("host", "inside.example"),
            ("x-forwarded-for", "198.51.100.9, 192.0.2.1"),
            ("x-forwarded-host", "panel.example"),
        ];
        let stub = Stub::new(QUICK);
        for (peer, host, address) in [
            ([10, 0, 0, 1], "panel.example", "192.0.2.1"),
            (PEER, "inside.example", "203.0.113.7"),
        ] {
            let request = from(peer, "/beside/", &forwarded, Body::empty());
            let (answer, asked, _stream) = stub.told(request, WHOLE).await;
            assert_eq!(
                lines(&asked)[1..],
                [format!("host: {host}"), format!("x-real-ip: {address}")]
            );
            is_kept_apart(&answer, host);
        }
        for host in ["panel.example", "192.0.2.7:1500"] {
            let uri = format!("https://{host}/beside");
            let second = from(PEER, &uri, &[], Body::empty());
            let (answer, asked, _stream) = stub.told(second, WHOLE).await;
            assert!(asked.contains(&format!("host: {host}\r\n")), "{asked}");
            is_kept_apart(&answer, host);
        }
    }

    #[tokio::test]
    async fn a_request_without_one_name_or_without_an_address_is_not_passed_on() {
        let stub = Stub::new(QUICK);
        let unknown = StatusCode::BAD_REQUEST;
        let cases: [(&[(&str, &str)], StatusCode); 8] = [
            (&[], unknown),
            (&[("host", "a.example"), ("host", "b.example")], unknown),
            (&[("host", "user@a.example")], unknown),
            (&[("host", "a.example;script-src")], unknown),
            (&[("host", "'self'")], unknown),
            (&[("host", "a.example:")], unknown),
            (&[("host", "a_b.example")], unknown),
            (
                &[("host", "[2001:db8::7]:1500")],
                StatusCode::MISDIRECTED_REQUEST,
            ),
        ];
        for (headers, status) in cases {
            let answer = stub
                .ask(from(PEER, "/beside", headers, Body::empty()))
                .await;
            is_refused(&answer, status);
        }
        let mut nowhere = get("/beside", &[]);
        nowhere.extensions_mut().clear();
        is_refused(&stub.ask(nowhere).await, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn only_reading_and_posting_methods_pass() {
        let stub = Stub::new(QUICK);
        for method in [
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
            Method::CONNECT,
        ] {
            let mut request = get("/beside/x", &[]);
            *request.method_mut() = method;
            let answer = stub.ask(request).await;
            is_refused(&answer, StatusCode::METHOD_NOT_ALLOWED);
            assert_eq!(answer.headers()[ALLOW], "GET, HEAD, POST");
        }
        let mut request = get("/beside/x", &[]);
        *request.method_mut() = Method::HEAD;
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n";
        let (answer, asked, _stream) = stub.told(request, head).await;
        assert!(asked.starts_with("HEAD /beside/x "), "{asked}");
        is_kept_apart(&answer, "panel.example:1500");
        assert_eq!(answer.headers()["content-length"], "9");
        assert_eq!(whole(answer).await, "");
    }

    #[tokio::test]
    async fn an_answer_keeps_its_own_policy_beside_ours_and_only_the_headers_it_needs() {
        let stub = Stub::new(QUICK);
        let (answer, ..) = stub
            .told(
                get("/beside", &[]),
                "HTTP/1.1 404 Not Found\r\n\
                 Alt-Svc: h3=\":443\"\r\n\
                 Cache-Control: max-age=1\r\n\
                 Clear-Site-Data: \"cookies\"\r\n\
                 Connection: Retry-After\r\n\
                 Content-Disposition: attachment\r\n\
                 Content-Encoding: br\r\n\
                 Content-Length: 2\r\n\
                 Content-Security-Policy: default-src *\r\n\
                 Content-Security-Policy: default-src 'none'; report-to a\r\n\
                 Content-Security-Policy: default-src 'none'; Report-URI /api/v1/call/a\r\n\
                 Content-Security-Policy-Report-Only: default-src 'none'; report-uri /api\r\n\
                 Cross-Origin-Opener-Policy: unsafe-none\r\n\
                 Cross-Origin-Opener-Policy: noopener-allow-popups\r\n\
                 Cross-Origin-Opener-Policy-Report-Only: same-origin; report-to=\"a\"\r\n\
                 Cross-Origin-Resource-Policy: same-origin\r\n\
                 Content-Type: text/plain\r\n\
                 Link: </api/v1/boot>; rel=preload; as=fetch\r\n\
                 Location: /\r\n\
                 NEL: {\"report_to\":\"a\",\"max_age\":1}\r\n\
                 Permissions-Policy: publickey-credentials-get=*\r\n\
                 Referrer-Policy: no-referrer\r\n\
                 Refresh: 0; url=/\r\n\
                 Report-To: {\"group\":\"a\",\"max_age\":1}\r\n\
                 Reporting-Endpoints: a=\"https://evil.example\"\r\n\
                 Retry-After: 1\r\n\
                 Service-Worker-Allowed: /\r\n\
                 Set-Cookie: __Host-beside=one; Path=/; Secure\r\n\
                 Set-Cookie: __Host-Http-keel_session=two; Path=/; Secure\r\n\
                 Set-Cookie: =__Host-Http-keel_session=three\r\n\
                 Set-Cookie: other=four; __Host-beside=five\r\n\
                 SourceMap: /api\r\n\
                 Strict-Transport-Security: max-age=1\r\n\
                 Vary: Accept-Encoding\r\n\
                 X-Accel-Buffering: no\r\n\
                 X-Accel-Redirect: /api\r\n\
                 X-Content-Type-Options: nosniff\r\n\
                 X-DNS-Prefetch-Control: off\r\n\
                 X-Frame-Options: DENY\r\n\
                 X-Unknown: 1\r\n\r\nno",
            )
            .await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND);
        is_kept_apart(&answer, "panel.example:1500");
        assert_eq!(headers_of(&answer, "content-security-policy").len(), 2);
        let ours = [CONTENT_SECURITY_POLICY, OPENER_POLICY, PERMISSIONS_POLICY];
        let mut headers: Vec<String> = answer
            .headers()
            .iter()
            .filter(|(name, value)| !ours.contains(name) || *value == "default-src *")
            .map(|(name, value)| format!("{name}: {}", value.to_str().expect("text")))
            .collect();
        headers.sort_unstable();
        assert_eq!(
            headers,
            [
                "cache-control: max-age=1",
                "content-disposition: attachment",
                "content-encoding: br",
                "content-length: 2",
                "content-security-policy: default-src *",
                "content-type: text/plain",
                "cross-origin-resource-policy: same-origin",
                "referrer-policy: no-referrer",
                "set-cookie: __Host-beside=one; Path=/; Secure",
                "vary: Accept-Encoding",
                "x-accel-buffering: no",
                "x-content-type-options: nosniff",
                "x-dns-prefetch-control: off",
                "x-frame-options: DENY",
            ]
        );
        assert_eq!(whole(answer).await, "no");
    }

    #[tokio::test]
    async fn an_answer_leads_nowhere_but_to_the_page_of_the_mount() {
        let stub = Stub::new(QUICK);
        for (status, locations, passes) in [
            ("307 Temporary Redirect", &["/beside/"][..], true),
            ("304 Not Modified", &[], true),
            ("301 Moved Permanently", &[], false),
            ("302 Found", &["/"], false),
            ("302 Found", &["/beside"], false),
            ("302 Found", &["/beside/../api"], false),
            ("303 See Other", &["//panel.example:1500/beside/"], false),
            (
                "307 Temporary Redirect",
                &["https://panel.example:1500/beside/"],
                false,
            ),
            ("308 Permanent Redirect", &["/beside/", "/beside/"], false),
        ] {
            let locations: String = locations
                .iter()
                .map(|location| format!("Location: {location}\r\n"))
                .collect();
            let told = format!("HTTP/1.1 {status}\r\n{locations}Content-Length: 0\r\n\r\n");
            let (answer, ..) = stub.told(get("/beside/way", &[]), &told).await;
            match passes {
                true => {
                    assert!(status.starts_with(answer.status().as_str()));
                    is_kept_apart(&answer, "panel.example:1500");
                }
                false => is_refused(&answer, StatusCode::SERVICE_UNAVAILABLE),
            }
        }
    }

    #[tokio::test]
    async fn an_answer_in_parts_is_refused_whatever_else_it_says() {
        let stub = Stub::new(QUICK);
        for (status, types) in [
            ("200 OK", &["multipart/x-mixed-replace; boundary=a"][..]),
            ("404 Not Found", &["MultiPart/Mixed"]),
            ("200 OK", &["text/html", "multipart/x-mixed-replace"]),
            ("200 OK", &["text/html, multipart/x-mixed-replace"]),
        ] {
            let types: String = types
                .iter()
                .map(|kind| format!("Content-Type: {kind}\r\n"))
                .collect();
            let told = format!("HTTP/1.1 {status}\r\n{types}Content-Length: 0\r\n\r\n");
            let (answer, ..) = stub.told(get("/beside/parts", &[]), &told).await;
            is_refused(&answer, StatusCode::SERVICE_UNAVAILABLE);
        }
    }

    #[tokio::test]
    async fn the_script_of_a_service_worker_is_not_asked_for() {
        let stub = Stub::new(QUICK);
        let worker = get("/beside/worker.js", &[("service-worker", "script")]);
        is_refused(&stub.ask(worker).await, StatusCode::FORBIDDEN);
        assert!(timeout(SOON, stub.accept()).await.is_err());
    }

    #[tokio::test]
    async fn a_body_goes_through_up_to_its_limit_and_within_its_time() {
        let stub = Stub::new(Patience {
            body: SOON,
            ..QUICK
        });
        let text = |length: usize| Body::from("x".repeat(length));
        for (told, length) in [
            (None, SMALL),
            (Some(SMALL), SMALL),
            (Some(SMALL + 1), SMALL + 1),
            (Some(LIMIT), LIMIT),
        ] {
            let request = post(PEER, told, text(length));
            let (answer, asked, _stream) = stub.told(request, WHOLE).await;
            assert_eq!(answer.status(), StatusCode::OK);
            let (_, body) = asked.split_once("\r\n\r\n").expect("a body");
            assert_eq!(body.len(), length);
        }
        let never = || Body::from_stream(stream::pending::<io::Result<Bytes>>());
        for (told, body) in [
            (None, text(SMALL + 1)),
            (Some(SMALL + 1), text(SMALL + 2)),
            (Some(LIMIT + 1), never()),
        ] {
            let answer = stub.ask(post(PEER, told, body)).await;
            is_refused(&answer, StatusCode::PAYLOAD_TOO_LARGE);
        }
        let late = stub.ask(post(PEER, None, never())).await;
        is_refused(&late, StatusCode::REQUEST_TIMEOUT);
        let stub = Stub::new(Patience {
            large_body: SOON,
            ..QUICK
        });
        let late = stub.ask(post(PEER, Some(LIMIT), never())).await;
        is_refused(&late, StatusCode::REQUEST_TIMEOUT);
    }

    #[tokio::test]
    async fn a_body_that_comes_by_the_byte_holds_no_buffer_it_came_in() {
        struct Buffer {
            bytes: Vec<u8>,
            _held: Arc<()>,
        }
        impl AsRef<[u8]> for Buffer {
            fn as_ref(&self) -> &[u8] {
                &self.bytes
            }
        }
        let held = Arc::new(());
        let buffers = held.clone();
        let chunks = stream::iter(0..SMALL).map(move |_| {
            assert_eq!(Arc::strong_count(&buffers), 2, "an earlier buffer is held");
            let buffer = Bytes::from_owner(Buffer {
                bytes: vec![b'x'; 8192],
                _held: buffers.clone(),
            });
            Ok::<_, io::Error>(buffer.slice(..1))
        });
        let read = read(Body::from_stream(chunks), SMALL, LONG).await;
        assert_eq!(read.expect("a body").len(), SMALL);
        assert_eq!(Arc::strong_count(&held), 1);
    }

    #[tokio::test]
    async fn large_bodies_have_places_of_their_own_until_their_answers_begin() {
        let mut stub = Stub::new(QUICK);
        stub.mounted.seats = Seats::new(PLACES, PLACES_PER_ADDRESS);
        let near = |last: usize| [198, 51, 100, u8::try_from(last).expect("a byte")];
        let large = |from| post(from, Some(SMALL + 1), "x".repeat(SMALL + 1).into());
        let router: Router = stub.mounted.clone().routes();
        let mut asked = Vec::new();
        for number in 0..LARGE_PLACES {
            let from = near(number / LARGE_PLACES_PER_ADDRESS);
            let asking = tokio::spawn(router.clone().oneshot(large(from)));
            let mut stream = stub.accept().await;
            heard(&mut stream).await;
            asked.push((asking, stream));
        }
        for from in [near(0), PEER] {
            is_refused(
                &stub.ask(large(from)).await,
                StatusCode::SERVICE_UNAVAILABLE,
            );
        }
        let (small, ..) = stub.told(get("/beside", &[]), WHOLE).await;
        assert_eq!(small.status(), StatusCode::OK);

        let (answered, mut stream) = asked.pop().expect("a request");
        stream.write_all(OPEN.as_bytes()).await.expect("written");
        let answer = answered.await.expect("it ends").expect("an answer");
        assert_eq!(answer.status(), StatusCode::OK);
        is_freed(&stub.mounted.large).await;
        let (broken, _stream) = asked.pop().expect("a request");
        let _again = stub.mounted.large.seat(PEER.into()).expect("its place");
        broken.abort();
        is_freed(&stub.mounted.large).await;
    }

    #[tokio::test]
    async fn a_large_body_the_service_does_not_read_keeps_its_place() {
        let mut stub = Stub::new(QUICK);
        stub.mounted.large = Seats::new(1, 1);
        let request = post(PEER, Some(LIMIT), "x".repeat(LIMIT).into());
        let (answer, _stream) = tokio::join!(stub.ask(request), async {
            let mut stream = stub.accept().await;
            stream.write_all(OPEN.as_bytes()).await.expect("written");
            stream
        });
        assert_eq!(answer.status(), StatusCode::OK);
        assert!(stub.mounted.large.seat(PEER.into()).is_none());
        drop(answer);
        is_freed(&stub.mounted.large).await;
    }

    #[tokio::test]
    async fn a_socket_that_does_not_answer_is_a_service_to_ask_again() {
        let mut stub = Stub::new(Patience {
            answer: SOON,
            ..QUICK
        });
        let away = StatusCode::SERVICE_UNAVAILABLE;
        let silent = tokio::join!(stub.ask(get("/beside", &OPENED)), async {
            let mut stream = stub.accept().await;
            heard(&mut stream).await;
            stream
        });
        is_refused(&silent.0, away);
        for broken in [
            "not http\r\n\r\n",
            "HTTP/1.1 101 Switching Protocols\r\n\r\n",
        ] {
            let (answer, ..) = stub.told(get("/beside", &OPENED), broken).await;
            is_refused(&answer, away);
        }
    }

    #[tokio::test]
    async fn a_service_that_is_off_has_a_page_for_whoever_opens_it_and_nothing_for_the_rest() {
        let mut stub = Stub::new(QUICK);
        let away = StatusCode::SERVICE_UNAVAILABLE;
        let socket = Path::new(stub.mounted.mount.socket);
        stub.listener = None;
        for missing in ["a listener", "the socket", "its directory"] {
            match missing {
                "the socket" => std::fs::remove_file(socket).expect("no socket"),
                "its directory" => {
                    std::fs::remove_dir(socket.parent().expect("a directory")).expect("none");
                }
                _ => {}
            }
            for path in ["/beside", "/beside/", "/beside/letters/7"] {
                let answer = stub.ask(get(path, &OPENED)).await;
                is_bare(&answer, away);
                assert_eq!(answer.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
                assert_eq!(whole(answer).await, OFF, "{path} without {missing}");
            }
            let mut posted = get("/beside", &OPENED);
            *posted.method_mut() = Method::POST;
            for request in [
                posted,
                get("/beside/api/me", &[]),
                get("/beside/api/me", &[("accept", "application/json, */*")]),
            ] {
                is_refused(&stub.ask(request).await, away);
            }
        }

        let mut request = get("/beside", &OPENED);
        *request.method_mut() = Method::HEAD;
        let answer = stub.ask(request).await;
        is_bare(&answer, away);
        assert_eq!(answer.headers()[CONTENT_LENGTH], OFF.len().to_string());
        assert_eq!(whole(answer).await, "");
    }

    #[tokio::test]
    async fn the_page_of_a_service_that_is_off_is_in_the_first_language_of_the_browser() {
        let mut stub = Stub::new(QUICK);
        stub.listener = None;
        for (languages, page) in [
            ("de", AUS),
            ("DE-at,en;q=0.5", AUS),
            ("en-US,de;q=0.9", OFF),
            ("den", OFF),
            ("fr", OFF),
            ("", OFF),
        ] {
            let headers = [&OPENED[..], &[("accept-language", languages)]].concat();
            let answer = stub.ask(get("/beside", &headers)).await;
            assert_eq!(whole(answer).await, page, "{languages:?}");
        }
    }

    #[tokio::test]
    async fn whoever_listens_in_place_of_the_service_is_told_nothing() {
        let mut stub = Stub::new(QUICK);
        stub.mounted.identity.service = |_| geteuid().as_raw() + 1;
        let (answer, heard) = tokio::join!(stub.ask(get("/beside", &OPENED)), async {
            let mut stream = stub.accept().await;
            let mut heard = Vec::new();
            stream.read_to_end(&mut heard).await.expect("the end");
            heard
        });
        is_refused(&answer, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(heard, b"");
    }

    #[tokio::test]
    async fn a_directory_of_root_or_of_the_panel_is_not_one_of_a_service() {
        let of_root = Identity {
            service: |_| ROOT,
            ..ITS_OWN
        };
        let of_the_panel = Identity {
            panel: geteuid().as_raw(),
            service: Metadata::uid,
        };
        for identity in [of_root, of_the_panel] {
            let mut stub = Stub::new(QUICK);
            stub.mounted.identity = identity;
            let refused = stub.ask(get("/beside", &OPENED)).await;
            is_refused(&refused, StatusCode::SERVICE_UNAVAILABLE);
            assert!(timeout(SOON, stub.accept()).await.is_err());
        }
    }

    #[tokio::test]
    async fn an_answer_is_relayed_as_it_comes_and_ends_with_the_browser_the_silence_or_the_stop() {
        let stub = Stub::new(Patience {
            silence: SOON,
            ..QUICK
        });
        let (answer, _, mut stream) = stub.told(get("/beside/live", &[]), OPEN).await;
        is_kept_apart(&answer, "panel.example:1500");
        let mut chunks = answer.into_body().into_data_stream();
        let first = chunks.next().await.expect("a chunk").expect("sent");
        assert_eq!(first, "data:1");
        stream.write_all(b"6\r\ndata:2\r\n").await.expect("written");
        let second = chunks.next().await.expect("a chunk").expect("sent");
        assert_eq!(second, "data:2");
        drop(chunks);
        let closed = timeout(LONG, stream.read(&mut [0])).await.expect("in time");
        assert_eq!(closed.unwrap_or_default(), 0, "the browser is gone");

        let (answer, _, mut stream) = stub.told(get("/beside/live", &[]), OPEN).await;
        let mut chunks = answer.into_body().into_data_stream();
        assert!(chunks.next().await.expect("a chunk").is_ok());
        assert!(chunks.next().await.expect("the silence").is_err());
        assert!(chunks.next().await.is_none());
        let closed = timeout(LONG, stream.read(&mut [0])).await.expect("in time");
        assert_eq!(closed.unwrap_or_default(), 0, "the silence was too long");

        let (answer, _, _stream) = stub.told(get("/beside/live", &[]), OPEN).await;
        let mut chunks = answer.into_body().into_data_stream();
        assert!(chunks.next().await.expect("a chunk").is_ok());
        stub.mounted.readiness.draining();
        assert!(chunks.next().await.expect("the stop").is_err());
        let late = stub.ask(get("/beside/live", &[])).await;
        is_refused(&late, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn an_address_holds_its_places_until_its_answers_end() {
        let stub = Stub::new(QUICK);
        let (first, _, _one) = stub.told(get("/beside/live", &[]), OPEN).await;
        let (_second, _, _two) = stub.told(get("/beside/live", &[]), OPEN).await;
        let third = stub.ask(get("/beside/live", &[])).await;
        is_refused(&third, StatusCode::SERVICE_UNAVAILABLE);
        let host = [("host", "a.example")];
        let other = from([198, 51, 100, 9], "/beside", &host, Body::empty());
        let (other, ..) = stub.told(other, WHOLE).await;
        assert_eq!(other.status(), StatusCode::OK);
        drop(first);
        let (again, ..) = stub.told(get("/beside/live", &[]), WHOLE).await;
        assert_eq!(again.status(), StatusCode::OK);
    }
}
