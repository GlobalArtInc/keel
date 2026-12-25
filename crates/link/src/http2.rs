use std::future::Future;
use std::time::Duration;

use http_body_util::Empty;
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http2::{Builder as ClientBuilder, SendRequest};
use hyper::rt::Executor;
use hyper::server::conn::http2::Builder as ServerBuilder;
use hyper::upgrade::Upgraded;
use hyper::{Method, Request, Response, StatusCode, Uri};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;

pub(crate) const SESSION: &str = "session";

const PING: Duration = Duration::from_secs(10);
const PONG: Duration = Duration::from_secs(20);
const TUNNEL_WINDOW: u32 = 256 * 1024;
const CONNECTION_WINDOW: u32 = 32 * 1024 * 1024;
const HEADERS: u32 = 8 * 1024;
const TUNNELS: u32 = 128;

pub(crate) type Requests = SendRequest<Empty<Bytes>>;
pub(crate) type Tunnel = TokioIo<Upgraded>;

#[derive(Debug, thiserror::Error)]
pub(crate) enum TunnelError {
    #[error(transparent)]
    Http(#[from] hyper::Error),
    #[error("the node answered {0}")]
    Refused(StatusCode),
}

pub(crate) struct Alive {
    _ends_the_tasks: watch::Sender<()>,
}

#[derive(Clone)]
pub(crate) struct Tasks(watch::Receiver<()>);

impl Tasks {
    pub(crate) fn new() -> (Alive, Self) {
        let (alive, over) = watch::channel(());
        let alive = Alive {
            _ends_the_tasks: alive,
        };
        (alive, Self(over))
    }
}

impl<F> Executor<F> for Tasks
where
    F: Future<Output = ()> + Send + 'static,
{
    fn execute(&self, future: F) {
        let mut over = self.0.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = future => {}
                _ = over.changed() => {}
            }
        });
    }
}

pub(crate) async fn client<IO>(io: IO) -> hyper::Result<(Alive, Requests)>
where
    IO: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (alive, tasks) = Tasks::new();
    let (requests, connection) = ClientBuilder::new(tasks.clone())
        .timer(TokioTimer::new())
        .keep_alive_interval(PING)
        .keep_alive_timeout(PONG)
        .keep_alive_while_idle(true)
        .initial_stream_window_size(TUNNEL_WINDOW)
        .initial_connection_window_size(CONNECTION_WINDOW)
        .max_header_list_size(HEADERS)
        .handshake(TokioIo::new(io))
        .await?;
    tasks.execute(async move {
        if let Err(error) = connection.await {
            tracing::debug!(%error, "the connection to a node broke");
        }
    });
    Ok((alive, requests))
}

pub(crate) fn server(tasks: Tasks) -> ServerBuilder<Tasks> {
    let mut builder = ServerBuilder::new(tasks);
    builder
        .timer(TokioTimer::new())
        .keep_alive_interval(PING)
        .keep_alive_timeout(PONG)
        .initial_stream_window_size(TUNNEL_WINDOW)
        .initial_connection_window_size(CONNECTION_WINDOW)
        .max_header_list_size(HEADERS)
        .max_concurrent_streams(TUNNELS)
        .auto_date_header(false);
    builder
}

pub(crate) async fn connect(
    requests: &Requests,
    kind: &'static str,
) -> hyper::Result<Response<Incoming>> {
    let mut request = Request::new(Empty::new());
    *request.method_mut() = Method::CONNECT;
    *request.uri_mut() = Uri::from_static(kind);
    requests.clone().send_request(request).await
}

pub(crate) async fn tunnel(requests: &Requests, kind: &'static str) -> Result<Tunnel, TunnelError> {
    let answer = connect(requests, kind).await?;
    if answer.status() != StatusCode::OK {
        return Err(TunnelError::Refused(answer.status()));
    }
    Ok(TokioIo::new(hyper::upgrade::on(answer).await?))
}
