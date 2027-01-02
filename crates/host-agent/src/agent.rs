use std::any::Any;
use std::fs;
use std::future::{Future, poll_fn};
use std::io::{self, IoSlice};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixListener as StdUnixListener;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::socket::{ControlMessage, MsgFlags, recv, sendmsg};
use nix::sys::stat::Mode;
use tokio::io::{AsyncReadExt, AsyncWriteExt, Interest};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{oneshot, watch};
use tokio::task::coop::{consume_budget, unconstrained};

use crate::accounts::Accounts;
use crate::duty::{self, Clock, Duty, Hold};
use crate::journal;
use crate::node::Node;
use crate::ops::{
    self, Claim, Context, Ended, Held, Leaving, Operation, Returned, Template, plugin,
};
use crate::peer::{self, Peer};
use crate::policy::{Policy, PolicyError};
use crate::protocol::{
    Answer, ERROR_BUSY, ERROR_FRAME, ERROR_IO, ERROR_TIMEOUT, ERROR_UNAVAILABLE, Failure,
    LINE_LIMIT, Request, parse_request,
};

pub const DEFAULT_TEMPLATES: &str = "/etc/keel/templates";
pub const DEFAULT_USER: &str = "keel";

#[cfg(target_os = "linux")]
const SOCKET_UMASK: Mode = Mode::from_bits_truncate(0o111);
#[cfg(not(target_os = "linux"))]
const SOCKET_MODE: Mode = Mode::from_bits_truncate(0o666);
const SOCKET_WATCH: Duration = Duration::from_secs(2);
#[cfg(target_os = "linux")]
const EXIT_POLL: Duration = Duration::from_secs(1);
const CHUNK: usize = 8 * 1024;
const BEHIND_LIMIT: usize = LINE_LIMIT + 1;

type Outcome = Result<Returned, Failure>;

enum Handed {
    Nothing,
    Plugin(plugin::Launched),
    Stream(OwnedFd),
}

impl Handed {
    fn descriptor(&self) -> Option<&OwnedFd> {
        match self {
            Self::Nothing => None,
            Self::Plugin(launched) => Some(&launched.descriptor),
            Self::Stream(stream) => Some(stream),
        }
    }

    fn into_descriptor(self) -> Option<OwnedFd> {
        match self {
            Self::Nothing => None,
            Self::Plugin(launched) => Some(launched.descriptor),
            Self::Stream(stream) => Some(stream),
        }
    }
}

enum Line {
    Whole(Vec<u8>),
    TooLong,
    End,
}

struct Incoming {
    read: OwnedReadHalf,
    buffer: Vec<u8>,
    taken: usize,
    ended: bool,
}

impl Incoming {
    fn new(read: OwnedReadHalf) -> Self {
        Self {
            read,
            buffer: Vec::new(),
            taken: 0,
            ended: false,
        }
    }

    fn unread(&self) -> &[u8] {
        &self.buffer[self.taken..]
    }

    async fn line(&mut self) -> Line {
        let mut searched = 0;
        loop {
            let unread = self.unread();
            let unseen = &unread[searched..];
            if let Some(end) = unseen.iter().position(|byte| *byte == b'\n') {
                let line = unread[..searched + end].to_vec();
                self.taken += line.len() + 1;
                return if line.len() > LINE_LIMIT {
                    Line::TooLong
                } else {
                    Line::Whole(line)
                };
            }
            searched = unread.len();
            if searched > LINE_LIMIT {
                return Line::TooLong;
            }
            if !self.more().await {
                let line = self.unread().to_vec();
                self.end();
                return if line.is_empty() {
                    Line::End
                } else {
                    Line::Whole(line)
                };
            }
        }
    }

    async fn more(&mut self) -> bool {
        if self.ended {
            return false;
        }
        if self.taken >= self.unread().len() {
            self.buffer.drain(..self.taken);
            self.taken = 0;
        }
        self.buffer.reserve(CHUNK);
        match self.read.read_buf(&mut self.buffer).await {
            Ok(0) => self.ended = true,
            Ok(_) => {}
            Err(_) => self.end(),
        }
        !self.ended
    }

    fn end(&mut self) {
        self.ended = true;
        self.taken = self.buffer.len();
    }

    async fn closed(&mut self) -> Option<Failure> {
        while self.more().await {
            if self.unread().len() > BEHIND_LIMIT {
                self.end();
                return Some(Failure::new(
                    ERROR_FRAME,
                    format!("over {BEHIND_LIMIT} bytes were sent behind a call that waits"),
                ));
            }
        }
        None
    }

    fn is_closed(&self) -> bool {
        if self.ended {
            return true;
        }
        let descriptor = self.read.as_ref().as_raw_fd();
        let flags = MsgFlags::MSG_PEEK | MsgFlags::MSG_DONTWAIT;
        !matches!(
            recv(descriptor, &mut [0], flags),
            Ok(1..) | Err(Errno::EAGAIN | Errno::EINTR)
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("the user {user} is not an account of this host")]
    UnknownUser { user: String },
    #[error("could not look up the user {user}: {detail}")]
    Lookup { user: String, detail: String },
    #[error(transparent)]
    Policy(#[from] PolicyError),
    #[error("another agent is listening on {0}")]
    Busy(PathBuf),
    #[error("could not create the directory of {path}: {source}")]
    Directory {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not bind {path}: {source}")]
    Bind {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the operation {0} is contributed twice")]
    OperationTwice(String),
    #[error("the operation {0} takes a name of the built-in catalogue")]
    BuiltIn(String),
    #[error("the configuration template {0} is contributed twice")]
    TemplateTwice(String),
    #[error("the operation {0} opens a stream, so it cannot be kept for the console of the host")]
    StreamAtConsole(String),
    #[error("the duty {name} of the product {product} is contributed twice")]
    DutyTwice { product: String, name: String },
    #[error(
        "the duty {name} of the product {product} is called every {period:?}, and a period is more than nothing and at most a year"
    )]
    DutyPeriod {
        product: String,
        name: String,
        period: Duration,
    },
}

pub struct Agent {
    context: Context,
    duties: Vec<Duty>,
}

pub struct Bound {
    context: Arc<Context>,
    duties: Vec<Duty>,
    listener: UnixListener,
    socket: PathBuf,
}

impl Agent {
    pub fn new(policy: Policy, admitted: u32, templates: PathBuf) -> Self {
        Self {
            context: Context::new(policy, admitted, templates),
            duties: Vec::new(),
        }
    }

    pub fn extend(
        mut self,
        operations: Vec<Operation>,
        templates: Vec<Template>,
    ) -> Result<Self, AgentError> {
        self.context.extend(operations, templates)?;
        Ok(self)
    }

    pub fn duties(mut self, duties: Vec<Duty>) -> Result<Self, AgentError> {
        self.duties.extend(duties);
        duty::checked(&self.duties)?;
        Ok(self)
    }

    pub fn held_by(mut self, holds: Vec<Hold>) -> Self {
        self.context.hold(holds);
        self
    }

    pub fn leaving(mut self, leavings: Vec<Leaving>) -> Self {
        self.context.leaving(leavings);
        self
    }

    pub fn holds(self, within: Duration) -> Vec<String> {
        duty::holds(&Arc::new(self.context), within)
    }

    pub fn on_node(mut self, node: Node) -> Self {
        self.context = self.context.on_node(node);
        self
    }

    pub fn kept_in(mut self, opt: PathBuf, state: &Path) -> Self {
        self.context = self.context.kept_in(opt, state);
        self
    }

    pub fn for_user(
        policy: Result<Policy, PolicyError>,
        user: &str,
        templates: PathBuf,
        node: Option<Node>,
    ) -> Result<Self, AgentError> {
        let (policy, unread) = match policy {
            Ok(policy) => (policy, None),
            Err(error) if node.is_some() => (Policy::default(), Some(error.to_string())),
            Err(error) => return Err(error.into()),
        };
        let found = Accounts::new(&policy)
            .user(user)
            .map_err(|failure| AgentError::Lookup {
                user: user.to_owned(),
                detail: failure.detail,
            })?;
        let account = found.ok_or_else(|| AgentError::UnknownUser {
            user: user.to_owned(),
        })?;
        let mut agent = Self::new(policy, account.uid, templates);
        if let Some(reason) = unread {
            tracing::error!(
                %reason,
                "the policy of this node was not read; the agent answers for the node itself and refuses every other operation"
            );
            agent.context = agent.context.without_policy(&reason);
        }
        Ok(match node {
            Some(node) => agent.on_node(node),
            None => agent,
        })
    }

    pub fn admitted(&self) -> u32 {
        self.context.admitted()
    }

    pub async fn bind(self, socket: &Path) -> Result<Bound, AgentError> {
        let listener = bind(socket).await?;
        if let Err(failure) = self.context.empty_credentials() {
            tracing::error!(
                detail = %failure.detail,
                "could not delete the credentials of jobs an earlier agent left"
            );
        }
        self.context.recall_contact();
        ops::clear_unfinished(&self.context);
        tracing::info!(
            socket = %socket.display(),
            admitted_uid = self.context.admitted(),
            templates = %self.context.templates().display(),
            "the agent listens"
        );
        Ok(Bound {
            context: Arc::new(self.context),
            duties: self.duties,
            listener,
            socket: socket.to_owned(),
        })
    }
}

impl Bound {
    pub async fn serve(mut self, shutdown: impl Future<Output = ()>) {
        let (stop, stopped) = watch::channel(false);
        let clock = Clock::start(&self.context, std::mem::take(&mut self.duties), &stop);
        tokio::spawn(ops::sweep_restores(
            Arc::clone(&self.context),
            stopped.clone(),
        ));
        let mut shutdown = std::pin::pin!(shutdown);
        let mut watch = tokio::time::interval(SOCKET_WATCH);
        watch.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let context = Arc::clone(&self.context);
                        tokio::spawn(connection(stream, context, stopped.clone()));
                    }
                    Err(error) => tracing::warn!(error = %error, "accept failed"),
                },
                _ = watch.tick() => self.rebind_if_gone().await,
            }
        }
        stop.send_replace(true);
        drop(self.listener);
        self.context.processes().stop_all();
        if let Err(error) = fs::remove_file(&self.socket)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(socket = %self.socket.display(), error = %error, "could not remove the socket");
        }
        if let Some(clock) = clock {
            clock.ended(duty::ENDS_WITHIN).await;
        }
        tracing::info!(socket = %self.socket.display(), "the agent stopped");
    }

    async fn rebind_if_gone(&mut self) {
        match fs::symlink_metadata(&self.socket) {
            Ok(meta) if meta.file_type().is_socket() => return,
            Ok(_) | Err(_) => {}
        }
        match bind(&self.socket).await {
            Ok(listener) => {
                self.listener = listener;
                tracing::warn!(socket = %self.socket.display(), "the socket had disappeared; bound again");
            }
            Err(error) => {
                tracing::error!(socket = %self.socket.display(), error = %error, "the socket has disappeared and could not be bound again");
            }
        }
    }
}

async fn bind(path: &Path) -> Result<UnixListener, AgentError> {
    let failed = |source| AgentError::Bind {
        path: path.to_owned(),
        source,
    };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.is_dir()
    {
        fs::create_dir_all(parent).map_err(|source| AgentError::Directory {
            path: path.to_owned(),
            source,
        })?;
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_socket() && UnixStream::connect(path).await.is_ok() {
                return Err(AgentError::Busy(path.to_owned()));
            }
            fs::remove_file(path).map_err(failed)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(failed(error)),
    }
    let listener = listen(path).map_err(failed)?;
    listener.set_nonblocking(true).map_err(failed)?;
    UnixListener::from_std(listener).map_err(failed)
}

#[cfg(target_os = "linux")]
fn listen(path: &Path) -> io::Result<StdUnixListener> {
    use nix::sched::{CloneFlags, unshare};
    use nix::sys::stat::umask;

    let path = path.to_owned();
    std::thread::spawn(move || {
        unshare(CloneFlags::CLONE_FS)?;
        let previous = umask(SOCKET_UMASK);
        let bound = StdUnixListener::bind(&path);
        umask(previous);
        bound
    })
    .join()
    .map_err(|_| io::Error::other("the thread that binds the socket panicked"))?
}

#[cfg(not(target_os = "linux"))]
fn listen(path: &Path) -> io::Result<StdUnixListener> {
    use nix::sys::stat::{FchmodatFlags, fchmodat};

    let listener = StdUnixListener::bind(path)?;
    fchmodat(None, path, SOCKET_MODE, FchmodatFlags::NoFollowSymlink)?;
    Ok(listener)
}

async fn connection(stream: UnixStream, context: Arc<Context>, mut stopped: Stopped) {
    let admitted = context.admitted();
    let uid = match peer::uid(&stream) {
        Ok(uid) => uid,
        Err(error) => {
            journal::refused_peer(None, admitted, &error.to_string());
            return;
        }
    };
    let Some(peer) = context.peer(uid) else {
        journal::refused_peer(Some(uid), admitted, "neither the admitted uid nor root");
        return;
    };
    let (read, mut write) = stream.into_split();
    let mut incoming = Incoming::new(read);
    let mut held: Option<OwnedFd> = None;
    loop {
        let line = tokio::select! {
            biased;
            () = told(&mut stopped) => break,
            line = incoming.line() => line,
        };
        let payload = match line {
            Line::Whole(payload) => payload,
            Line::TooLong => {
                let failure =
                    Failure::new(ERROR_FRAME, format!("a line is over {LINE_LIMIT} bytes"));
                journal::frame(peer, context.node(), 0, &failure);
                let _ = send(&mut write, &Answer::failed(0, failure), None).await;
                break;
            }
            Line::End => break,
        };
        drop(held.take());
        if payload.iter().all(u8::is_ascii_whitespace) {
            consume_budget().await;
            continue;
        }
        let mut asker = Asker {
            stopped: &mut stopped,
            incoming: Some(&mut incoming),
        };
        let Some((answer, handed)) = answer(peer, &payload, &context, &mut asker).await else {
            break;
        };
        if send(&mut write, &answer, handed.descriptor())
            .await
            .is_err()
        {
            if let Handed::Plugin(launched) = handed {
                plugin::abandon(&context, launched).await;
            }
            break;
        }
        held = handed.into_descriptor();
    }
}

async fn answer(
    peer: Peer,
    line: &[u8],
    context: &Arc<Context>,
    asker: &mut Asker<'_>,
) -> Option<(Answer, Handed)> {
    let request = match parse_request(line) {
        Ok(request) => request,
        Err((id, failure)) => {
            journal::frame(peer, context.node(), id, &failure);
            return Some((Answer::failed(id, failure), Handed::Nothing));
        }
    };
    let (outcome, handed) = carried_out(context, peer, &request, asker).await?;
    let answer = match outcome {
        Ok(data) => Answer::ok(request.id, data),
        Err(failure) => Answer::failed(request.id, failure),
    };
    Some((answer, handed))
}

pub(crate) type Stopped = watch::Receiver<bool>;

pub(crate) async fn told(stopped: &mut Stopped) {
    let _ = stopped.wait_for(|stopped| *stopped).await;
}

struct Asker<'a> {
    stopped: &'a mut Stopped,
    incoming: Option<&'a mut Incoming>,
}

pub(crate) async fn called(
    context: &Arc<Context>,
    request: &Request,
    mut stopped: Stopped,
) -> Result<serde_json::Value, Failure> {
    let mut asker = Asker {
        stopped: &mut stopped,
        incoming: None,
    };
    match carried_out(context, Peer::itself(), request, &mut asker).await {
        Some((outcome, _)) => outcome,
        None => Err(Failure::new(
            ERROR_UNAVAILABLE,
            format!("the agent stops, and {} was not begun", request.op),
        )),
    }
}

async fn carried_out(
    context: &Arc<Context>,
    peer: Peer,
    request: &Request,
    asker: &mut Asker<'_>,
) -> Option<(Result<serde_json::Value, Failure>, Handed)> {
    let started = Instant::now();
    let (outcome, handed) = match context.admit(peer.caller, request) {
        Ok(()) => performed(context, peer, request, started, asker).await?,
        Err(failure) => (Err(failure), Handed::Nothing),
    };
    journal::operation(
        peer,
        context.node(),
        request,
        context.class_of(&request.op),
        &outcome,
        started.elapsed(),
    );
    Some((outcome, handed))
}

async fn performed(
    context: &Arc<Context>,
    peer: Peer,
    request: &Request,
    started: Instant,
    asker: &mut Asker<'_>,
) -> Option<(Result<serde_json::Value, Failure>, Handed)> {
    Some(match request.op.as_str() {
        plugin::OP_SPAWN => match spawn(context, request).await {
            Ok(launched) => (
                Ok(serde_json::json!({ "pid": launched.pid })),
                Handed::Plugin(launched),
            ),
            Err(failure) => (Err(failure), Handed::Nothing),
        },
        plugin::OP_STOP => (stop(context, request).await, Handed::Nothing),
        _ => match execute(context, peer, request, started, asker).await? {
            Ok(Returned { data, stream }) => {
                (Ok(data), stream.map_or(Handed::Nothing, Handed::Stream))
            }
            Err(failure) => (Err(failure), Handed::Nothing),
        },
    })
}

async fn held_or_abandoned(
    claim: &Claim,
    limit: Duration,
    expired: Pin<&mut impl Future<Output = ()>>,
    asker: &mut Asker<'_>,
    again: bool,
) -> Option<Result<Held, Failure>> {
    let Asker { stopped, incoming } = asker;
    let held = async {
        match incoming {
            Some(incoming) => held_or_left(claim, limit, expired, incoming, again).await,
            None => Some(claim.hold(limit, expired).await),
        }
    };
    tokio::select! {
        biased;
        () = told(stopped) => None,
        held = held => held,
    }
}

async fn held_or_left(
    claim: &Claim,
    limit: Duration,
    expired: Pin<&mut impl Future<Output = ()>>,
    incoming: &mut Incoming,
    again: bool,
) -> Option<Result<Held, Failure>> {
    let mut hold = pin!(unconstrained(claim.hold(limit, expired)));
    if !again && let Poll::Ready(held) = poll_fn(|cx| Poll::Ready(hold.as_mut().poll(cx))).await {
        return Some(held);
    }
    let held = tokio::select! {
        biased;
        flooded = incoming.closed() => return flooded.map(Err),
        held = &mut hold => held,
    };
    (!incoming.is_closed()).then_some(held)
}

async fn execute(
    context: &Arc<Context>,
    peer: Peer,
    request: &Request,
    started: Instant,
    asker: &mut Asker<'_>,
) -> Option<Outcome> {
    let limit = context.answer_limit(request);
    let mut expired = pin!(tokio::time::sleep(limit));
    let mut again = false;
    loop {
        let claim = match claimed(context, request, limit, expired.as_mut()).await {
            Ok(claim) => claim,
            Err(failure) => return Some(Err(failure)),
        };
        let held = match held_or_abandoned(&claim, limit, expired.as_mut(), asker, again).await {
            Some(Ok(held)) => held,
            Some(Err(failure)) => return Some(Err(failure)),
            None => {
                journal::abandoned(
                    peer,
                    context.node(),
                    request,
                    context.class_of(&request.op),
                    &claim.names(),
                    started.elapsed(),
                );
                return None;
            }
        };
        let mut receiver = begun(context, peer, request, started, held);
        let ended = tokio::select! {
            biased;
            sent = &mut receiver => sent.unwrap_or_else(|error| {
                Err(Failure::new(
                    ERROR_IO,
                    format!("the operation did not finish: {error}"),
                ))
            }),
            () = &mut expired => {
                receiver.close();
                receiver.try_recv().unwrap_or_else(|_| {
                    Err(Failure::new(
                        ERROR_TIMEOUT,
                        format!(
                            "the operation did not return within {limit:?}; it goes on and keeps {} until it returns",
                            claim.names()
                        ),
                    ))
                })
            }
        };
        match ended {
            Ok(Ended::Returned(returned)) => return Some(Ok(returned)),
            Ok(Ended::Again) => again = true,
            Err(failure) => return Some(Err(failure)),
        }
    }
}

async fn claimed(
    context: &Arc<Context>,
    request: &Request,
    limit: Duration,
    mut expired: Pin<&mut impl Future<Output = ()>>,
) -> Result<Claim, Failure> {
    let mut claiming = {
        let context = Arc::clone(context);
        let request = request.clone();
        tokio::task::spawn_blocking(move || unwound(|| context.claim(&request)))
    };
    tokio::select! {
        biased;
        () = &mut expired => Err(Failure::new(
            ERROR_BUSY,
            format!(
                "the operation did not start within {limit:?}: the agent was still looking up what it works on"
            ),
        )),
        claim = &mut claiming => claim.unwrap_or_else(|error| {
            Err(Failure::new(
                ERROR_IO,
                format!("the operation did not start: {error}"),
            ))
        }),
    }
}

fn begun(
    context: &Arc<Context>,
    peer: Peer,
    request: &Request,
    started: Instant,
    mut held: Held,
) -> oneshot::Receiver<Result<Ended, Failure>> {
    let (sender, receiver) = oneshot::channel();
    let context = Arc::clone(context);
    let request = request.clone();
    tokio::task::spawn_blocking(move || {
        let ended = unwound(|| ops::run(&context, peer, &request, &mut held));
        drop(held);
        if let Err(ended) = sender.send(ended) {
            let outcome = ended.and_then(|ended| match ended {
                Ended::Returned(Returned { data, stream }) => {
                    drop(stream);
                    Ok(data)
                }
                Ended::Again => Err(Failure::new(
                    ERROR_BUSY,
                    "nothing was done: what the operation works on changed while it waited",
                )),
            });
            journal::returned_late(
                peer,
                context.node(),
                &request,
                context.class_of(&request.op),
                &outcome,
                started.elapsed(),
            );
        }
    });
    receiver
}

pub(crate) async fn apart<T: Send + 'static>(
    context: &Arc<Context>,
    work: impl FnOnce(&Context) -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    let context = Arc::clone(context);
    tokio::task::spawn_blocking(move || unwound(|| work(&context)))
        .await
        .unwrap_or_else(|error| {
            Err(Failure::new(
                ERROR_IO,
                format!("the work did not finish: {error}"),
            ))
        })
}

fn unwound<T>(work: impl FnOnce() -> Result<T, Failure>) -> Result<T, Failure> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|payload| {
        let message = message(&*payload);
        let task = tokio::task::id();
        Err(Failure::new(
            ERROR_IO,
            match message {
                Some(message) => format!(
                    "the operation did not finish: task {task} panicked with message {message:?}"
                ),
                None => format!("the operation did not finish: task {task} panicked"),
            },
        ))
    })
}

pub(crate) fn message(panic: &(dyn Any + Send)) -> Option<&str> {
    panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
}

async fn stop(context: &Arc<Context>, request: &Request) -> Result<serde_json::Value, Failure> {
    let (answer, sweep) = plugin::stop(context, request).await?;
    if let Some(plugin) = sweep {
        let context = Arc::clone(context);
        tokio::task::spawn_blocking(move || plugin::sweep(&context, &plugin))
            .await
            .map_err(|error| {
                Failure::new(ERROR_IO, format!("the sweep did not finish: {error}"))
            })??;
    }
    Ok(answer)
}

#[cfg(target_os = "linux")]
pub(crate) async fn exited(pid: u32) -> bool {
    use nix::errno::Errno;
    use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
    use nix::unistd::Pid;
    use tokio::signal::unix::{SignalKind, signal};

    let Ok(raw) = i32::try_from(pid) else {
        return false;
    };
    let mut children = signal(SignalKind::child()).ok();
    let mut tick = tokio::time::interval(EXIT_POLL);
    loop {
        match waitid(
            Id::Pid(Pid::from_raw(raw)),
            WaitPidFlag::WEXITED | WaitPidFlag::WNOWAIT | WaitPidFlag::WNOHANG,
        ) {
            Ok(WaitStatus::StillAlive) | Err(Errno::EINTR) => {}
            Ok(_) => return true,
            Err(_) => return false,
        }
        match children.as_mut() {
            Some(children) => {
                tokio::select! {
                    _ = children.recv() => {}
                    _ = tick.tick() => {}
                }
            }
            None => {
                tick.tick().await;
            }
        }
    }
}

async fn spawn(context: &Arc<Context>, request: &Request) -> Result<plugin::Launched, Failure> {
    let prepared = {
        let context = Arc::clone(context);
        let request = request.clone();
        tokio::task::spawn_blocking(move || plugin::prepare(&context, &request))
            .await
            .map_err(|error| {
                Failure::new(ERROR_IO, format!("the spawn was not prepared: {error}"))
            })??
    };
    plugin::launch(context, prepared)
}

async fn send(
    write: &mut OwnedWriteHalf,
    answer: &Answer,
    handed: Option<&OwnedFd>,
) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(answer).map_err(io::Error::other)?;
    bytes.push(b'\n');
    let sent = match handed {
        Some(handed) => with_descriptor(write.as_ref(), &bytes, handed).await?,
        None => 0,
    };
    write.write_all(&bytes[sent..]).await?;
    write.flush().await
}

async fn with_descriptor(stream: &UnixStream, bytes: &[u8], handed: &OwnedFd) -> io::Result<usize> {
    let descriptors = [handed.as_raw_fd()];
    loop {
        stream.writable().await?;
        let sent = stream.try_io(Interest::WRITABLE, || {
            sendmsg::<()>(
                stream.as_raw_fd(),
                &[IoSlice::new(bytes)],
                &[ControlMessage::ScmRights(&descriptors)],
                MsgFlags::empty(),
                None,
            )
            .map_err(io::Error::from)
        });
        match sent {
            Ok(sent) => return Ok(sent),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Mutex, Once};

    use serde_json::{Value, json};
    use tokio::task::coop::has_budget_remaining;

    use super::*;
    use crate::ops::Access;
    use crate::protocol::{ERROR_ARGS, ERROR_POLICY, ERROR_UNKNOWN_OP};

    const KEEL: u32 = 990;
    const ROOT: u32 = 0;
    const NODE: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z3";
    const OTHER: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z4";
    const POLICY: &str = "policy:\n  file_roots: { zones: /nonexistent }\n  plugins: { root: /nonexistent, user_prefix: kp_ }\n  products:\n    demo: { drop_in_prefix: keel-demo-, classes: { probe: {} } }\n";

    static JOURNAL: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    static INIT: Once = Once::new();

    struct Capture;

    impl io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            JOURNAL.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn journal() -> String {
        String::from_utf8(JOURNAL.lock().unwrap().clone()).unwrap()
    }

    fn node(number: Option<&str>) -> Node {
        Node {
            version: 1,
            panel: "panel.example.net:1501".to_owned(),
            ca: "sha256:00".to_owned(),
            instance: None,
            node: number.map(|number| number.parse().unwrap()),
            release_key: None,
        }
    }

    struct Host {
        context: Arc<Context>,
        handled: Arc<AtomicUsize>,
        request_id: &'static str,
        number: Option<&'static str>,
        dir: tempfile::TempDir,
    }

    impl Host {
        fn new(is_node: bool, request_id: &'static str) -> Self {
            let number = is_node.then_some(NODE);
            let mut host = Self::of(number.map(|number| node(Some(number))), None, request_id);
            host.number = number;
            host
        }

        fn of(node: Option<Node>, without_policy: Option<&str>, request_id: &'static str) -> Self {
            INIT.call_once(|| {
                tracing_subscriber::fmt()
                    .with_writer(|| Capture)
                    .with_ansi(false)
                    .init();
            });
            let handled = Arc::new(AtomicUsize::new(0));
            let operation = |name: &str| {
                let handled = Arc::clone(&handled);
                Operation::new(name, "probe", move |call, _| {
                    handled.fetch_add(1, Ordering::Relaxed);
                    Ok(json!({ "uid": call.caller_uid(), "caller": call.caller().to_string() }))
                })
            };
            let handling = Arc::clone(&handled);
            let open = Operation::stream("probe.open", "probe", move |_, args| {
                handling.fetch_add(1, Ordering::Relaxed);
                let (kernel, _) = std::os::unix::net::UnixStream::pair().unwrap();
                Ok((args, OwnedFd::from(kernel)))
            });
            let object = |args: &Value| match args["machine"].as_str() {
                Some(machine) => Ok(Access::Object(machine.to_owned())),
                None => Err(Failure::args("no machine")),
            };
            let dir = tempfile::tempdir().unwrap();
            let mut context = Context::new(Policy::parse(POLICY).unwrap(), KEEL, PathBuf::new())
                .kept_in(dir.path().join("opt"), &dir.path().join("state"));
            if let Some(node) = node {
                context = context.on_node(node);
            }
            if let Some(reason) = without_policy {
                context = context.without_policy(reason);
            }
            context
                .extend(
                    vec![
                        operation("probe.look").access(|_| Ok(Access::Read)),
                        operation("probe.tune"),
                        operation("probe.start").access(object),
                        operation("probe.purge").at_console(),
                        open,
                    ],
                    Vec::new(),
                )
                .unwrap();
            Self {
                context: Arc::new(context),
                handled,
                request_id,
                number: None,
                dir,
            }
        }

        async fn ask(&self, uid: u32, op: &str, args: Value) -> Result<Value, String> {
            let number = self.number.filter(|_| uid == KEEL);
            self.told(uid, number, op, args)
                .await
                .map_err(|failure| failure.key)
        }

        async fn told(
            &self,
            uid: u32,
            number: Option<&str>,
            op: &str,
            args: Value,
        ) -> Result<Value, Failure> {
            let mut request = json!({
                "id": 1,
                "op": op,
                "actor": { "login": "alice", "level": "user" },
                "request_id": self.request_id,
                "product": "demo",
                "args": args,
            });
            if let Some(number) = number {
                request["node"] = json!(number);
            }
            let peer = self.context.peer(uid).unwrap();
            let (ours, _theirs) = UnixStream::pair().unwrap();
            let (_stop, mut stopped) = watch::channel(false);
            let mut asker = Asker {
                stopped: &mut stopped,
                incoming: Some(&mut Incoming::new(ours.into_split().0)),
            };
            let line = request.to_string();
            let (answer, _) = answer(peer, line.as_bytes(), &self.context, &mut asker)
                .await
                .unwrap();
            match answer.error {
                Some(failure) => Err(failure),
                None => Ok(answer.data.unwrap()),
            }
        }

        fn handled(&self) -> usize {
            self.handled.swap(0, Ordering::Relaxed)
        }
    }

    #[tokio::test]
    async fn the_console_reads_and_calls_what_is_kept_for_it_and_never_changes_the_host_otherwise()
    {
        let machine = || json!({ "machine": "a" });
        for node in [false, true] {
            let host = Host::new(node, "console");
            for op in ["probe.look", "probe.purge"] {
                assert_eq!(
                    host.ask(ROOT, op, machine()).await,
                    Ok(json!({ "uid": KEEL, "caller": "console" })),
                    "{op}"
                );
                assert_eq!(host.handled(), 1, "{op}");
            }
            assert!(
                host.ask(ROOT, "host.policy.get", json!({})).await.is_ok(),
                "a read of the catalogue"
            );
            for (op, args, key) in [
                ("probe.tune", machine(), ERROR_POLICY),
                ("probe.start", machine(), ERROR_POLICY),
                ("probe.start", json!({}), ERROR_POLICY),
                ("probe.open", machine(), ERROR_POLICY),
                ("probe.invented", json!({}), ERROR_UNKNOWN_OP),
                ("host.invented", json!({}), ERROR_UNKNOWN_OP),
                ("host.fs.write", json!({}), ERROR_POLICY),
                ("host.exec", json!({}), ERROR_POLICY),
                ("mariadb.exec", json!({}), ERROR_POLICY),
                ("host.plugin.account", json!({}), ERROR_POLICY),
                ("host.plugin.spawn", json!({}), ERROR_POLICY),
                ("host.plugin.stop", json!({}), ERROR_POLICY),
                ("host.software.install", json!({}), ERROR_POLICY),
                ("host.postgres.login", json!({}), ERROR_POLICY),
                ("host.postgres.dump", json!({}), ERROR_POLICY),
            ] {
                assert_eq!(
                    host.ask(ROOT, op, args).await,
                    Err(key.to_owned()),
                    "{op} on a node: {node}"
                );
                assert_eq!(host.handled(), 0, "{op}");
            }
        }
    }

    #[tokio::test]
    async fn the_panel_calls_everything_but_what_is_kept_for_the_console_and_the_journal_names_it()
    {
        for (node, caller) in [(false, "kernel"), (true, "link")] {
            let host = Host::new(node, caller);
            for op in ["probe.look", "probe.tune", "probe.start", "probe.open"] {
                assert!(
                    host.ask(KEEL, op, json!({ "machine": "a" })).await.is_ok(),
                    "{op}"
                );
                assert_eq!(host.handled(), 1, "{op}");
            }
            assert_eq!(
                host.ask(KEEL, "host.plugin.stop", json!({})).await,
                Err(ERROR_ARGS.to_owned())
            );
            assert_eq!(
                host.ask(KEEL, "probe.purge", json!({})).await,
                Err(ERROR_POLICY.to_owned())
            );
            assert_eq!(host.handled(), 0);
            assert_eq!(
                host.ask(ROOT, "probe.tune", json!({})).await,
                Err(ERROR_POLICY.to_owned())
            );
            let journal = journal();
            let own = host
                .number
                .map(|number| format!("node={number} "))
                .unwrap_or_default();
            for (op, uid, by, outcome) in [
                ("probe.look", KEEL, caller, "ok"),
                ("probe.purge", KEEL, caller, ERROR_POLICY),
                ("probe.tune", ROOT, "console", ERROR_POLICY),
            ] {
                let record = format!(
                    "op={op} actor=alice level=user request_id={caller} product=demo class=probe peer_uid={uid} caller={by} {own}outcome={outcome} "
                );
                assert!(journal.contains(&record), "{record} in:\n{journal}");
            }
        }
    }

    #[tokio::test]
    async fn a_call_is_for_the_node_it_names_and_a_host_that_is_not_a_node_is_never_named() {
        let enrolling = "the node is not enrolled yet";
        for (own, uid, number, detail) in [
            (Some(None), KEEL, None, enrolling),
            (Some(None), KEEL, Some(NODE), enrolling),
            (Some(Some(NODE)), KEEL, None, "the request names no node"),
            (Some(Some(NODE)), KEEL, Some(OTHER), "is for the node"),
            (Some(Some(NODE)), KEEL, Some("node-1"), "is for the node"),
            (Some(Some(NODE)), ROOT, Some(NODE), "the console of a host"),
            (None, KEEL, Some(NODE), "the kernel of a host"),
            (None, ROOT, Some(NODE), "the console of a host"),
        ] {
            let host = Host::of(own.map(node), None, "numbers");
            for op in [
                "probe.look",
                "probe.start",
                "probe.open",
                "probe.purge",
                "probe.invented",
                "host.fs.write",
                "host.plugin.spawn",
            ] {
                let args = json!({ "machine": "a" });
                let failure = host.told(uid, number, op, args).await.unwrap_err();
                assert_eq!(failure.key, ERROR_POLICY, "{op} {own:?} {number:?}");
                assert!(failure.detail.contains(detail), "{op}: {}", failure.detail);
                assert_eq!(host.handled(), 0, "{op} {own:?} {number:?}");
            }
            if number.is_some() {
                let refused = host.told(uid, number, "host.node.facts", json!({})).await;
                assert_eq!(refused.unwrap_err().key, ERROR_POLICY);
            }
        }
        let journal = journal();
        let foreign = format!("caller=link node={NODE} outcome={ERROR_POLICY} ");
        assert!(journal.contains(&foreign), "{journal}");
        assert!(!journal.contains(&format!("node={OTHER} ")), "{journal}");
    }

    #[tokio::test]
    async fn a_node_tells_of_itself_and_hears_of_the_panel_without_a_number_and_without_a_policy() {
        let policy = "services[0]: invalid type\nat line 3";
        for (own, without_policy) in [
            (None, None),
            (Some(node(None)), None),
            (Some(node(Some(NODE))), Some(policy)),
        ] {
            let is_node = own.is_some();
            let host = Host::of(own, without_policy, "service");
            let told = json!({ "recordedAt": 1_800_000_000_000_i64, "term": 1, "later": 1 });
            assert_eq!(
                host.ask(KEEL, "host.panel.seen", told.clone()).await,
                Ok(json!({}))
            );
            assert!(host.dir.path().join("state/contact.json").exists());
            for (uid, op, args, key) in [
                (KEEL, "host.panel.seen", json!({ "term": 1 }), ERROR_ARGS),
                (ROOT, "host.panel.seen", told, ERROR_POLICY),
            ] {
                assert_eq!(host.ask(uid, op, args).await, Err(key.to_owned()));
            }
            let facts = |uid| host.ask(uid, "host.node.facts", json!({ "later": 1 }));
            let refused = (!is_node).then(|| ERROR_POLICY.to_owned());
            assert_eq!(facts(KEEL).await.err(), refused);
            let facts = facts(ROOT).await.unwrap();
            let expected = without_policy.map(|_| "services[0]: invalid type at line 3");
            assert_eq!(facts["policyError"].as_str(), expected);
        }
    }

    #[tokio::test]
    async fn the_word_of_the_panel_is_recorded_when_it_revokes_restores_or_is_refused_and_not_every_time()
     {
        let host = Host::new(true, "word");
        let told = |term: i64| json!({ "recordedAt": 1_800_000_000_000_i64, "term": term });
        let revoked = json!({ "revoked": true });
        for (args, answered) in [
            (told(1), true),
            (revoked, true),
            (told(2), true),
            (told(2), true),
            (told(-1), false),
        ] {
            let answer = host.ask(KEEL, "host.panel.seen", args).await;
            assert_eq!(answer.is_ok(), answered);
        }
        let journal = journal();
        let lines: Vec<&str> = journal
            .lines()
            .filter(|line| line.contains("request_id=word "))
            .collect();
        let outcomes: Vec<bool> = ["ok", "ok", ERROR_ARGS]
            .iter()
            .zip(&lines)
            .map(|(outcome, line)| line.contains(&format!("outcome={outcome} ")))
            .collect();
        assert_eq!((outcomes, lines.len()), (vec![true; 3], 3), "{lines:?}");
        let restored = format!("product=demo peer_uid={KEEL} caller=link node={NODE} outcome=ok ");
        assert!(lines[1].contains(&restored), "{lines:?}");
    }

    #[tokio::test]
    async fn an_agent_that_starts_again_remembers_the_last_contact_and_the_revocation() {
        let host = Host::new(true, "again");
        for told in [
            json!({ "recordedAt": 1_800_000_000_000_i64, "term": 1 }),
            json!({ "revoked": true }),
        ] {
            assert!(host.ask(KEEL, "host.panel.seen", told).await.is_ok());
        }
        let root = host.dir.path();
        let again = Agent::new(Policy::default(), KEEL, PathBuf::new())
            .on_node(node(Some(NODE)))
            .kept_in(root.join("opt"), &root.join("state"))
            .bind(&root.join("agent.sock"))
            .await
            .unwrap();
        let [before, after] = [&host.context, &again.context].map(|context| {
            let contact = context.contact().unwrap();
            [contact.recorded_at, contact.revoked_at].map(|at| at.map(|at| at.timestamp_millis()))
        });
        assert!(before.iter().all(Option::is_some), "{before:?}");
        assert_eq!(after, before);
    }

    #[tokio::test]
    async fn a_free_place_is_taken_at_once_by_a_task_whose_budget_is_spent_and_only_the_first_time()
    {
        let host = Host::new(false, "budget");
        let request = json!({
            "id": 1,
            "op": "probe.start",
            "actor": { "login": "alice", "level": "user" },
            "request_id": host.request_id,
            "product": "demo",
            "args": { "machine": "a" },
        });
        let request: Request = serde_json::from_value(request).unwrap();
        let claim = host.context.claim(&request).unwrap();
        let limit = Duration::from_secs(60);
        for again in [false, true] {
            let (ours, theirs) = UnixStream::pair().unwrap();
            drop(theirs);
            let mut incoming = Incoming::new(ours.into_split().0);
            let expired = pin!(tokio::time::sleep(limit));
            while has_budget_remaining() {
                consume_budget().await;
            }
            let held = held_or_left(&claim, limit, expired, &mut incoming, again).await;
            assert_eq!(matches!(held, Some(Ok(_))), !again);
            assert_eq!(held.is_none(), again);
        }
    }

    #[tokio::test]
    async fn a_line_is_taken_without_moving_what_is_read_behind_it() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let mut incoming = Incoming::new(ours.into_split().0);
        theirs.write_all(b"a\nbc\n\nd\ne").await.unwrap();
        assert!(incoming.more().await);
        let last = |incoming: &Incoming| std::ptr::from_ref(incoming.buffer.last().unwrap());
        let before = last(&incoming);
        for expected in ["a", "bc", "", "d"] {
            let line = incoming.line().await;
            assert!(matches!(&line, Line::Whole(line) if line == expected.as_bytes()));
            assert_eq!(last(&incoming), before, "{expected:?}");
        }
        theirs.write_all(b"f\ng").await.unwrap();
        drop(theirs);
        for expected in ["ef", "g"] {
            let line = incoming.line().await;
            assert!(matches!(&line, Line::Whole(line) if line == expected.as_bytes()));
        }
        assert!(matches!(incoming.line().await, Line::End));
    }

    #[tokio::test]
    async fn a_node_whose_policy_is_not_read_refuses_the_rest_and_says_why() {
        let mut host = Host::of(Some(node(Some(NODE))), Some("no such file"), "unread");
        host.number = Some(NODE);
        for (uid, op) in [
            (KEEL, "probe.look"),
            (KEEL, "probe.tune"),
            (KEEL, "host.policy.get"),
            (KEEL, "host.system.info"),
            (KEEL, "host.plugin.stop"),
            (ROOT, "probe.look"),
            (ROOT, "probe.purge"),
        ] {
            let number = host.number.filter(|_| uid == KEEL);
            let failure = host.told(uid, number, op, json!({})).await.unwrap_err();
            assert_eq!(failure.key, ERROR_POLICY, "{op}");
            assert!(failure.detail.ends_with(": no such file"), "{op}");
            assert_eq!(host.handled(), 0, "{op}");
        }
        let started = |own: Option<Node>| {
            let unread = Policy::load(Path::new("/nonexistent/agent.yaml"));
            Agent::for_user(unread, "root", PathBuf::new(), own).err()
        };
        assert!(matches!(started(None), Some(AgentError::Policy(_))));
        let refused = started(Some(node(None)));
        assert!(
            !matches!(refused, Some(AgentError::Policy(_))),
            "{refused:?}"
        );
    }

    #[tokio::test]
    async fn the_facts_name_the_run_the_versions_and_every_operation_in_order() {
        let host = Host::new(true, "facts");
        let opt = host.dir.path().join("opt");
        fs::create_dir_all(opt.join("bin")).unwrap();
        std::os::unix::fs::symlink(opt.join("versions/0.8.0/keel"), opt.join("bin/previous"))
            .unwrap();
        let facts = host.ask(KEEL, "host.node.facts", json!({})).await.unwrap();
        let again = host.ask(ROOT, "host.node.facts", json!({})).await.unwrap();
        assert_eq!(facts["run"], again["run"]);
        let restarted = Host::new(true, "facts");
        let other = restarted.ask(KEEL, "host.node.facts", json!({})).await;
        assert_ne!(other.unwrap()["run"], facts["run"]);
        assert_eq!(facts["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(facts["previous"], "0.8.0");
        assert_eq!(facts["arch"], std::env::consts::ARCH);
        let fields: Vec<&str> = facts
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut expected = [
            "run",
            "bootId",
            "uptimeMs",
            "version",
            "previous",
            "arch",
            "os",
            "host",
            "ops",
            "policyError",
            "held",
            "trial",
            "lastUpdate",
        ];
        expected.sort_unstable();
        let mut sorted = fields.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, expected);
        for absent in ["policyError", "held", "trial", "lastUpdate"] {
            assert_eq!(facts[absent], Value::Null, "{absent}");
        }
        let ops: Vec<&str> = facts["ops"]
            .as_array()
            .unwrap()
            .iter()
            .map(|op| op.as_str().unwrap())
            .collect();
        assert!(ops.is_sorted(), "{ops:?}");
        for op in [
            "host.fs.write",
            "host.node.facts",
            "host.panel.seen",
            "host.plugin.spawn",
            "mariadb.exec",
            "probe.open",
            "probe.purge",
        ] {
            assert!(ops.contains(&op), "{op}");
        }
        assert_eq!(ops.len(), 57 + 5);
    }
}
