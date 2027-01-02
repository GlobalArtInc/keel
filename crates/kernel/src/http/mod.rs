mod assets;
mod auth;
mod boot;
mod brand;
mod call;
mod cookie;
mod descriptors;
mod events;
mod gate;
mod home;
mod i18n;
mod instance;
mod lines;
mod live;
mod mcp;
mod mount;
mod opening;
mod pipe;
mod plain;
mod proxy;
mod raw;
mod reply;
mod seats;

use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{any, get};
use axum::serve::ListenerExt;
use axum::{Router, middleware};
use axum_server::Server;
use axum_server::tls_rustls::RustlsConfig;
use hyper_util::rt::TokioTimer;
use ipnet::IpNet;
use keel_sdk::KeelError;
use keel_types::Principal;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::dispatcher::Dispatcher;
use crate::home::PATIENCE;
use crate::registry::Registry;
use crate::tls::TlsMaterial;

use events::{SSE_KEEP_ALIVE, Streams};
use gate::Gate;
use live::Live;
use mcp::Pace;
use mount::Mounted;
use opening::Prefaced;
use pipe::Pipes;
use plain::Greeted;
use seats::Seats;

pub use assets::Frontend;
pub use auth::{GUEST_LOGIN, ON_BEHALF_OF, ON_BEHALF_REFUSED, SESSION_COOKIE, guest};
pub use descriptors::Projection;
pub use events::{
    DATA_INVALIDATE, LAST_EVENT_ID, META_INVALIDATE, SSE_MAX_CLIENTS, SSE_REPLAY_WINDOW, SSE_RETRY,
};
pub use i18n::Catalogue;
pub use lines::{END_EVENT, LINE_EVENT};
pub use mount::{Mount, OffPage};
pub use pipe::{PIPE_PATH, PipeOptions};
pub use raw::{BODY_NOT_MULTIPART_KEY, PART_REPEATED_KEY, PART_UNKNOWN_KEY};
pub use reply::{IDEMPOTENCY_KEY, IDEMPOTENT_REPLAY, META_VERSION, REQUEST_ID};

pub(crate) use i18n::catalogue;
pub(crate) use reply::acceptable_request_id;

pub(crate) const API_PREFIX: &str = "/api/v1";
const MCP_PATH: &str = "/mcp";
pub const BODY_LIMIT: usize = 1024 * 1024;
pub const GUEST_BODY_LIMIT: usize = 32 * 1024;
pub const GUEST_BODY_PATIENCE: Duration = Duration::from_secs(10);
pub const ASSISTANT_PATIENCE: Duration = Duration::from_secs(30);
pub const TLS_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
pub const PIPE_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
const GUEST_CALLS: usize = 1024;
const GUEST_CALLS_PER_ADDRESS: usize = 16;
const GUEST_DELIVERIES: usize = 16;
const GUEST_DELIVERIES_PER_ADDRESS: usize = 4;
const CONNECTION_WINDOW: u32 = 4 * 1024 * 1024;
const CONNECTION_STREAMS: u32 = 100;
const CONNECTION_HANDSHAKE: Duration = Duration::from_secs(10);
const CONNECTION_IDLE: Duration = Duration::from_secs(150);
const CONNECTION_PING: Duration = Duration::from_secs(60);
const CONNECTION_PONG: Duration = Duration::from_secs(120);

#[derive(Clone, Debug)]
pub struct HttpOptions {
    pub body_limit: usize,
    pub guest_patience: Duration,
    pub frontend: Option<Frontend>,
    pub sse_replay_window: u64,
    pub sse_keep_alive: Duration,
    pub trusted_proxies: Vec<IpNet>,
    pub home_patience: Duration,
    pub pipes: PipeOptions,
    pub assistant_patience: Duration,
    pub mounts: Vec<&'static Mount>,
}

impl Default for HttpOptions {
    fn default() -> Self {
        Self {
            body_limit: BODY_LIMIT,
            guest_patience: GUEST_BODY_PATIENCE,
            frontend: None,
            sse_replay_window: SSE_REPLAY_WINDOW,
            sse_keep_alive: SSE_KEEP_ALIVE,
            trusted_proxies: Vec::new(),
            home_patience: PATIENCE,
            pipes: PipeOptions::default(),
            assistant_patience: ASSISTANT_PATIENCE,
            mounts: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Https,
}

impl Scheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }
}

#[derive(Debug)]
pub struct Readiness {
    migrated: AtomicBool,
    draining: watch::Sender<bool>,
}

impl Default for Readiness {
    fn default() -> Self {
        Self {
            migrated: AtomicBool::new(false),
            draining: watch::Sender::new(false),
        }
    }
}

impl Readiness {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    pub fn migrated(&self) {
        self.migrated.store(true, Ordering::SeqCst);
    }

    pub fn draining(&self) {
        self.draining.send_replace(true);
    }

    pub(crate) fn is_migrated(&self) -> bool {
        self.migrated.load(Ordering::SeqCst)
    }

    pub(crate) fn is_draining(&self) -> bool {
        *self.draining.borrow()
    }

    pub(crate) fn drained(&self) -> watch::Receiver<bool> {
        self.draining.subscribe()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("could not bind {addr}: {source}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: io::Error,
    },
    #[error("the listener has no local address: {0}")]
    LocalAddr(#[source] io::Error),
    #[error("serving HTTP failed: {0}")]
    Serve(#[source] io::Error),
    #[error("the kernel is already attached to the transport")]
    Attached,
    #[error(transparent)]
    Tls(crate::tls::TlsError),
}

#[derive(Clone)]
pub struct Http {
    state: Arc<Shared>,
}

pub(crate) struct Shared {
    db: DatabaseConnection,
    readiness: Arc<Readiness>,
    options: HttpOptions,
    live: OnceLock<Live>,
    streams: Arc<Streams>,
    tails: Arc<Streams>,
    pipes: Arc<Pipes>,
    guest_calls: Seats,
    guest_deliveries: Seats,
    assistants: Arc<Pace>,
}

pub struct Served {
    addr: SocketAddr,
    scheme: Scheme,
    stop: Option<Stop>,
    task: JoinHandle<Result<(), HttpError>>,
    pipes: Arc<Pipes>,
}

enum Stop {
    Plain(oneshot::Sender<()>),
    Tls(axum_server::Handle<SocketAddr>),
}

impl Http {
    pub fn new(db: DatabaseConnection, readiness: Arc<Readiness>, options: HttpOptions) -> Self {
        let streams = Arc::new(Streams::new(readiness.clone()));
        let tails = Arc::new(Streams::new(readiness.clone()));
        let pipes = Arc::new(Pipes::new(readiness.clone(), options.pipes.clone()));
        Self {
            state: Arc::new(Shared {
                db,
                readiness,
                options,
                live: OnceLock::new(),
                streams,
                tails,
                pipes,
                guest_calls: Seats::shrinking(GUEST_CALLS, GUEST_CALLS_PER_ADDRESS),
                guest_deliveries: Seats::new(GUEST_DELIVERIES, GUEST_DELIVERIES_PER_ADDRESS),
                assistants: Arc::new(Pace::new()),
            }),
        }
    }

    pub fn open_streams(&self) -> usize {
        self.state.streams.open()
    }

    pub fn attach(&self, dispatcher: Arc<Dispatcher>) -> Result<(), HttpError> {
        self.state
            .live
            .set(Live::new(dispatcher))
            .map_err(|_| HttpError::Attached)
    }

    pub fn router(&self) -> Router {
        let api = Router::new()
            .route("/boot", get(boot::serve))
            .route("/home", get(home::serve))
            .route("/functions", get(descriptors::list))
            .route("/functions/{name}", get(descriptors::one))
            .route("/call/{func}", get(call::get).post(call::post))
            .route("/i18n", get(i18n::serve))
            .route("/events", get(events::serve))
            .route("/pipe", get(pipe::serve).connect(pipe::serve))
            .route(
                "/x/{module}/{name}",
                get(raw::get)
                    .post(raw::post)
                    .layer(DefaultBodyLimit::disable()),
            )
            .layer(middleware::from_fn_with_state(
                self.state.clone(),
                auth::authenticate,
            ))
            .layer(middleware::from_fn(cookie::clear_former))
            .route("/instance", get(instance::serve));
        let router = Router::new()
            .route("/healthz", get(healthz))
            .route("/readyz", get(readyz))
            .route("/brand/logo.svg", get(brand::effective_logo))
            .route("/brand/mark.svg", get(brand::effective_mark))
            .route("/brand/{id}/logo.svg", get(brand::product_logo))
            .route("/brand/{id}/mark.svg", get(brand::product_mark))
            .route(MCP_PATH, any(mcp::serve))
            .nest(API_PREFIX, api)
            .fallback(fallback);
        let mounts = self.state.options.mounts.iter().copied();
        mounts
            .fold(router, |router, mount| {
                router.merge(Mounted::new(mount, &self.state).routes())
            })
            .layer(middleware::map_response(reply::apart))
            .layer(middleware::from_fn(reply::request_id))
            .with_state(self.state.clone())
    }

    pub async fn serve(
        self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), HttpError> {
        let addr = listener.local_addr().map_err(HttpError::LocalAddr)?;
        tracing::info!(%addr, "http listening");
        axum::serve(
            listener.tap_io(prompt),
            self.router()
                .into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown)
        .await
        .map_err(HttpError::Serve)
    }

    pub async fn bind(self, addr: SocketAddr) -> Result<Served, HttpError> {
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|source| HttpError::Bind { addr, source })?;
        let addr = listener.local_addr().map_err(HttpError::LocalAddr)?;
        let pipes = self.state.pipes.clone();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(self.serve(listener, async move {
            let _ = stopped.await;
        }));
        Ok(Served {
            addr,
            scheme: Scheme::Http,
            stop: Some(Stop::Plain(stop)),
            task,
            pipes,
        })
    }

    pub async fn bind_local(self) -> Result<Served, HttpError> {
        self.bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .await
    }

    pub async fn bind_tls(self, addr: SocketAddr, tls: &TlsMaterial) -> Result<Served, HttpError> {
        let config = tls.server_config().map_err(HttpError::Tls)?;
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|source| HttpError::Bind { addr, source })?;
        let addr = listener.local_addr().map_err(HttpError::LocalAddr)?;
        let listener = listener.into_std().map_err(HttpError::LocalAddr)?;
        let handle = axum_server::Handle::new();
        let config = RustlsConfig::from_config(config);
        let gate = Gate::new(&self.state.options.trusted_proxies);
        let server = secured(
            listener,
            config,
            gate,
            CONNECTION_HANDSHAKE,
            CONNECTION_IDLE,
        )
        .map_err(HttpError::Serve)?
        .handle(handle.clone());
        let service = self
            .router()
            .into_make_service_with_connect_info::<SocketAddr>();
        let task = tokio::spawn(async move {
            tracing::info!(%addr, "https listening");
            server.serve(service).await.map_err(HttpError::Serve)
        });
        Ok(Served {
            addr,
            scheme: Scheme::Https,
            stop: Some(Stop::Tls(handle)),
            task,
            pipes: self.state.pipes.clone(),
        })
    }
}

impl Served {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}://{}{path}", self.scheme.as_str(), self.addr)
    }

    pub async fn stop(mut self) -> Result<(), HttpError> {
        self.pipes.stopping();
        let deadline = Instant::now() + PIPE_SHUTDOWN_GRACE;
        match self.stop.take() {
            Some(Stop::Plain(stop)) => {
                let _ = stop.send(());
            }
            Some(Stop::Tls(handle)) => handle.graceful_shutdown(Some(TLS_SHUTDOWN_GRACE)),
            None => {}
        }
        let served = match self.task.await {
            Ok(outcome) => outcome,
            Err(error) => Err(HttpError::Serve(io::Error::other(error))),
        };
        self.pipes.emptied(deadline).await;
        served
    }
}

fn prompt(stream: &mut TcpStream) {
    if let Err(error) = stream.set_nodelay(true) {
        tracing::debug!(error = %error, "an accepted connection refused TCP_NODELAY");
    }
}

fn secured(
    listener: std::net::TcpListener,
    config: RustlsConfig,
    gate: Gate,
    handshake: Duration,
    idle: Duration,
) -> io::Result<Server<SocketAddr, Prefaced>> {
    let mut server = axum_server::from_tcp_rustls(listener, config)?.map(|acceptor| Prefaced {
        acceptor: acceptor.acceptor(Greeted(gate)),
        patience: handshake,
    });
    let builder = server.http_builder();
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(idle);
    builder
        .http2()
        .timer(TokioTimer::new())
        .keep_alive_interval(CONNECTION_PING)
        .keep_alive_timeout(CONNECTION_PONG)
        .max_concurrent_streams(CONNECTION_STREAMS)
        // https://www.rfc-editor.org/rfc/rfc8441#section-3
        .enable_connect_protocol()
        // https://www.rfc-editor.org/rfc/rfc9113#section-6.9.2
        .initial_connection_window_size(CONNECTION_WINDOW);
    Ok(server)
}

impl Shared {
    async fn meta_version(
        &self,
        registry: &Registry,
        principal: &Principal,
    ) -> Result<String, KeelError> {
        crate::meta::version(registry, &self.db, principal).await
    }
}

async fn healthz() -> Response {
    Json(json!({ "status": "ok" })).into_response()
}

async fn readyz(State(state): State<Arc<Shared>>) -> Response {
    let status = if !state.readiness.is_migrated() {
        "migrating"
    } else if state.readiness.is_draining() {
        "draining"
    } else {
        match state
            .db
            .execute(Statement::from_string(DbBackend::Postgres, "SELECT 1"))
            .await
        {
            Ok(_) => return Json(json!({ "status": "ready" })).into_response(),
            Err(error) => {
                tracing::warn!(error = %error, "readiness: the database did not answer");
                "database"
            }
        }
    };
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "status": status })),
    )
        .into_response()
}

async fn fallback(State(state): State<Arc<Shared>>, request: Request) -> Response {
    if let Some(frontend) = &state.options.frontend
        && let Some(response) =
            frontend.answer(request.method(), request.uri().path(), request.headers())
    {
        return response;
    }
    let request_id = reply::request_id_in(request.extensions());
    reply::error(unrouted(request.uri().path()), &request_id)
}

fn unrouted(path: &str) -> KeelError {
    KeelError::not_found("keel.error.route_not_found").param("path", path)
}

#[cfg(test)]
mod tests {
    use axum::serve::Listener;
    use axum_server::accept::Accept;
    use axum_server::tls_rustls::RustlsAcceptor;

    use super::*;
    use crate::tls::{Names, install_provider};

    #[tokio::test]
    async fn an_accepted_connection_holds_no_small_write_back_with_tls_and_without() {
        install_provider();
        let bind = || TcpListener::bind((Ipv4Addr::LOCALHOST, 0));
        let listener = bind().await.expect("a port");
        let addr = listener.local_addr().expect("its address");
        let mut listener = listener.tap_io(prompt);
        let (client, (plain, _)) = tokio::join!(TcpStream::connect(addr), listener.accept());
        client.expect("connected");
        assert!(plain.nodelay().expect("the option"));

        let listener = bind().await.expect("a port");
        let addr = listener.local_addr().expect("its address");
        let pair = TlsMaterial::generate(&Names::for_host(None, addr)).expect("a pair");
        let config = RustlsConfig::from_config(pair.server_config().expect("a config"));
        let acceptor = RustlsAcceptor::new(config).acceptor(Gate::new(&[]));
        let trusted = reqwest::Certificate::from_pem(pair.certificate_pem().as_bytes());
        let client = reqwest::Client::builder()
            .no_proxy()
            .tls_certs_only([trusted.expect("a certificate")])
            .build()
            .expect("a client");
        let accepted = async {
            let (stream, _) = listener.accept().await.expect("a connection");
            acceptor.accept(stream, ()).await.expect("a handshake")
        };
        let secure = tokio::select! {
            answer = client.get(format!("https://{addr}/")).send() => panic!("{answer:?}"),
            (stream, ()) = accepted => stream,
        };
        assert!(secure.get_ref().0.stream.nodelay().expect("the option"));
    }
}
