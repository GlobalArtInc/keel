use std::future::{Future, poll_fn};
use std::pin::pin;
use std::time::Duration;

use bytes::Bytes;
use h2::client::{Builder as ClientBuilder, SendRequest};
use h2::server::{Builder as ServerBuilder, SendResponse};
use h2::{Ping, PingPong, RecvStream, SendStream};
use http::uri::Authority;
use http::{Method, Request, Response, StatusCode, Uri};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{OwnedSemaphorePermit, watch};
use tokio::time::{sleep, timeout};

use crate::channel::Channel;

pub(crate) const SESSION: &str = "session";
pub(crate) const AGENT: &str = "agent";
pub(crate) const AGENT_STREAM: &str = "agent-stream";

pub(crate) const CALLS: usize = 64;
pub(crate) const STREAMS: usize = 32;

const PING: Duration = Duration::from_secs(10);
const PONG: Duration = Duration::from_secs(20);
const TUNNEL_WINDOW: u32 = 256 * 1024;
const CONNECTION_WINDOW: u32 = 32 * 1024 * 1024;
const FRAMES_OVERHEAD: usize = 32 * 1024 * 1024;
const HEADERS: u32 = 8 * 1024;
const TUNNELS: u32 = 128;
const REMEMBERED: usize = 64 * 1024;
const REMEMBERED_FOR: Duration = Duration::from_secs(60);
const FAULTS: usize = 1024;
const GIVEN_UP: usize = 1024 * 1024;

pub(crate) type Requests = SendRequest<Bytes>;

#[derive(Debug, thiserror::Error)]
pub(crate) enum LinkBroken {
    #[error(transparent)]
    Http(#[from] h2::Error),
    #[error("the other side does not answer")]
    Silent,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum TunnelError {
    #[error(transparent)]
    Http(#[from] h2::Error),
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

    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut over = self.0.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = task => {}
                _ = over.changed() => {}
            }
        });
    }
}

pub(crate) async fn client<IO>(io: IO) -> Result<(Alive, Requests), h2::Error>
where
    IO: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (requests, mut connection) = ClientBuilder::new()
        .enable_push(false)
        .initial_window_size(TUNNEL_WINDOW)
        .initial_connection_window_size(CONNECTION_WINDOW)
        .data_frame_budget(FRAMES_OVERHEAD)
        .max_header_list_size(HEADERS)
        .max_send_buffer_size(TUNNEL_WINDOW as usize)
        .max_concurrent_reset_streams(REMEMBERED)
        .reset_stream_duration(REMEMBERED_FOR)
        .max_local_error_reset_streams(Some(FAULTS))
        .handshake(io)
        .await?;
    let (alive, tasks) = Tasks::new();
    tasks.spawn(async move {
        let pings = connection.ping_pong();
        let ended = tokio::select! {
            biased;
            ended = connection => ended.map_err(LinkBroken::Http),
            silent = silence(pings) => Err(silent),
        };
        if let Err(error) = ended {
            tracing::debug!(%error, "the connection to a node broke");
        }
    });
    Ok((alive, requests))
}

pub(crate) async fn serve<IO>(io: IO, mut take: impl FnMut(Offer)) -> Result<(), LinkBroken>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    let mut connection = ServerBuilder::new()
        .initial_window_size(TUNNEL_WINDOW)
        .initial_connection_window_size(CONNECTION_WINDOW)
        .data_frame_budget(FRAMES_OVERHEAD)
        .max_header_list_size(HEADERS)
        .max_send_buffer_size(TUNNEL_WINDOW as usize)
        .max_concurrent_streams(TUNNELS)
        .max_concurrent_reset_streams(REMEMBERED)
        .reset_stream_duration(REMEMBERED_FOR)
        .max_local_error_reset_streams(Some(FAULTS))
        .max_pending_accept_reset_streams(GIVEN_UP)
        .handshake::<_, Bytes>(io)
        .await?;
    let mut silent = pin!(silence(connection.ping_pong()));
    loop {
        tokio::select! {
            biased;
            offered = connection.accept() => match offered {
                Some(offered) => {
                    let (request, respond) = offered?;
                    take(Offer { request, respond });
                }
                None => return Ok(()),
            },
            silent = &mut silent => return Err(silent),
        }
    }
}

async fn silence(pings: Option<PingPong>) -> LinkBroken {
    let Some(mut pings) = pings else {
        return LinkBroken::Silent;
    };
    loop {
        sleep(PING).await;
        match timeout(PONG, pings.ping(Ping::opaque())).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => return LinkBroken::Http(error),
            Err(_) => return LinkBroken::Silent,
        }
    }
}

pub(crate) struct Offer {
    request: Request<RecvStream>,
    respond: SendResponse<Bytes>,
}

impl Offer {
    pub(crate) fn kind(&self) -> Option<&str> {
        let kind = self.request.uri().authority().map(Authority::as_str);
        kind.filter(|_| self.request.method() == Method::CONNECT)
    }

    pub(crate) fn accept(mut self) -> Result<Channel, h2::Error> {
        let outgoing = self.respond.send_response(Response::new(()), false)?;
        Ok(Channel::new(outgoing, self.request.into_body(), None))
    }

    pub(crate) fn refuse(mut self, status: StatusCode) {
        let mut answer = Response::new(());
        *answer.status_mut() = status;
        if let Err(error) = self.respond.send_response(answer, true) {
            tracing::debug!(%error, %status, "a refusal of a tunnel was not sent");
        }
    }

    pub(crate) async fn given_up(&mut self) {
        let _ = poll_fn(|cx| self.respond.poll_reset(cx)).await;
    }
}

async fn request(
    requests: &Requests,
    kind: &'static str,
    ended: bool,
) -> Result<(Response<RecvStream>, SendStream<Bytes>), h2::Error> {
    let mut request = Request::new(());
    *request.method_mut() = Method::CONNECT;
    *request.uri_mut() = Uri::from_static(kind);
    let mut requests = requests.clone().ready().await?;
    let (answer, outgoing) = requests.send_request(request, ended)?;
    Ok((answer.await?, outgoing))
}

pub(crate) async fn connect(
    requests: &Requests,
    kind: &'static str,
) -> Result<StatusCode, h2::Error> {
    let (answer, _) = request(requests, kind, true).await?;
    Ok(answer.status())
}

pub(crate) async fn tunnel(
    requests: &Requests,
    kind: &'static str,
    place: Option<OwnedSemaphorePermit>,
) -> Result<Channel, TunnelError> {
    let (answer, outgoing) = request(requests, kind, false).await?;
    if answer.status() != StatusCode::OK {
        return Err(TunnelError::Refused(answer.status()));
    }
    Ok(Channel::new(outgoing, answer.into_body(), place))
}
