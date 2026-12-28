use std::collections::BTreeMap;
use std::future::{Future, pending};
use std::io::{self, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use keel_sdk::async_trait::async_trait;
use keel_sdk::registrar::Contributions;
use keel_sdk::system::{NodeCall, NodeLinks, NodeRoute};
use keel_sdk::{AgentAccess, AgentOp, ByteStream, KeelError, ModuleDef, Registrar, Result};
use keel_types::Id;
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg};
use serde_json::Value;
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream,
    Interest, ReadBuf, ReadHalf, WriteHalf, copy, duplex, sink, split,
};
use tokio::net::UnixStream;
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::agent::{InProcessAgent, Prepared};
use crate::harness::Error;

pub(crate) const LINKS: &str = "cluster_links";

const WINDOW: usize = 256 * 1024;
const CHUNK: usize = 8 * 1024;
const ENDS_WITHIN: Duration = Duration::from_secs(10);

pub(crate) static MODULE: ModuleDef = ModuleDef {
    id: "testkit_nodes",
    version: crate::VERSION,
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init,
};

tokio::task_local! {
    pub(crate) static BOOTING: FakeNodes;
}

fn init(r: &mut Registrar) -> Result<()> {
    let nodes = BOOTING
        .try_with(FakeNodes::clone)
        .map_err(|error| KeelError::internal("testkit.error.nodes").source(error))?;
    r.provide::<dyn NodeLinks>(Arc::new(nodes));
    Ok(())
}

#[derive(Clone, Default)]
pub struct FakeNodes(Arc<Shared>);

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    starts: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct State {
    nodes: BTreeMap<Id, FakeNode>,
    operations: Vec<AgentOp>,
}

#[derive(Default)]
struct FakeNode {
    local: bool,
    policy: Option<String>,
    agent: Option<InProcessAgent>,
    socket: Option<PathBuf>,
    version: Option<String>,
    doubt: bool,
    busy: bool,
    cut_after: Option<u64>,
    tunnels: JoinSet<()>,
}

impl FakeNodes {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn local(&self, node: Id) {
        self.change(node, |kept| kept.local = true);
    }

    pub fn agent(&self, node: Id, policy: &str) {
        let is_new = self.change(node, |kept| {
            let is_new = kept.agent.is_none() || kept.policy.as_deref() == Some(policy);
            if is_new {
                kept.policy = Some(policy.to_owned());
            }
            is_new
        });
        assert!(
            is_new,
            "the agent of {node} already runs with another policy"
        );
    }

    pub fn plug(&self, node: Id, socket: impl Into<PathBuf>) {
        self.change(node, |kept| kept.socket = Some(socket.into()));
    }

    pub fn unplug(&self, node: Id) -> Option<PathBuf> {
        self.change(node, |kept| {
            kept.tunnels.abort_all();
            kept.socket.take()
        })
    }

    pub fn cut_after(&self, node: Id, bytes: impl Into<Option<u64>>) {
        self.change(node, |kept| kept.cut_after = bytes.into());
    }

    pub fn version<'a>(&self, node: Id, other: impl Into<Option<&'a str>>) {
        self.change(node, |kept| {
            kept.version = other.into().map(str::to_owned);
        });
    }

    pub fn doubt(&self, node: Id, doubt: bool) {
        self.change(node, |kept| kept.doubt = doubt);
    }

    pub fn busy(&self, node: Id, busy: bool) {
        self.change(node, |kept| kept.busy = busy);
    }

    pub(crate) async fn start(&self, contributions: &Contributions) -> Result<(), Error> {
        let _turn = self.0.starts.lock().await;
        for (node, policy) in self.waiting(contributions) {
            let prepared = Prepared::new(&policy)?.on_node(node);
            let agent = prepared.start(contributions).await?;
            self.change(node, |kept| {
                kept.socket = Some(agent.socket());
                kept.agent = Some(agent);
            });
        }
        Ok(())
    }

    fn waiting(&self, contributions: &Contributions) -> Vec<(Id, String)> {
        let mut state = self.state();
        state.operations = contributions.of::<AgentOp>().cloned().collect();
        let nodes = state.nodes.iter();
        nodes
            .filter(|(_, kept)| kept.agent.is_none())
            .filter_map(|(node, kept)| Some((*node, kept.policy.clone()?)))
            .collect()
    }

    fn change<T>(&self, node: Id, change: impl FnOnce(&mut FakeNode) -> T) -> T {
        change(self.state().nodes.entry(node).or_default())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn reads(&self, op: &str, args: &Value, call: NodeCall) -> bool {
        call == NodeCall::Answer
            && self
                .operations
                .iter()
                .find(|operation| operation.name() == op)
                .is_some_and(|operation| {
                    !operation.is_stream() && operation.access(args) == Ok(AgentAccess::Read)
                })
    }
}

#[async_trait]
impl NodeLinks for FakeNodes {
    async fn open(&self, node: &Id, op: &str, args: &Value, call: NodeCall) -> Result<NodeRoute> {
        let socket = {
            let state = self.state();
            let kept = state.nodes.get(node).ok_or_else(unplugged)?;
            if kept.local {
                return Ok(NodeRoute::Local);
            }
            let socket = kept.socket.clone().ok_or_else(unplugged)?;
            if kept.doubt && !state.reads(op, args, call) {
                return Err(KeelError::unavailable("host.error.frozen"));
            }
            if kept.busy {
                let detail = "as many tunnels to the node are open as may be";
                return Err(KeelError::conflict("host.error.busy").param("detail", detail));
            }
            socket
        };
        let agent = UnixStream::connect(&socket)
            .await
            .map_err(|error| unreachable(&error.to_string()))?;
        let (near, far) = tunnel();
        self.change(*node, |kept| {
            if kept.socket.as_ref() != Some(&socket) {
                return Err(unplugged());
            }
            while kept.tunnels.try_join_next().is_some() {}
            if kept.cut_after != Some(0) {
                let left = Left(kept.cut_after.map(AtomicU64::new));
                kept.tunnels.spawn(carried(far, agent, call, left));
            }
            Ok(NodeRoute::Remote {
                stream: ByteStream::new(near),
                other: kept.version.clone(),
            })
        })
    }
}

fn unplugged() -> KeelError {
    unreachable("the node is not connected")
}

fn unreachable(detail: &str) -> KeelError {
    KeelError::unavailable("host.error.unreachable").param("detail", detail)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Open,
    Ended,
    Gone,
}

struct Near {
    wire: DuplexStream,
    side: watch::Sender<Side>,
    is_ended: Arc<AtomicBool>,
}

struct Far {
    panel: Panel,
    from_panel: FromPanel,
    to_panel: ToPanel,
}

struct Panel(watch::Receiver<Side>);

type FromPanel = BufReader<ReadHalf<DuplexStream>>;

struct ToPanel {
    wire: WriteHalf<DuplexStream>,
    is_ended: Arc<AtomicBool>,
}

fn tunnel() -> (Near, Far) {
    let (wire, far) = duplex(WINDOW);
    let (side, panel) = watch::channel(Side::Open);
    let is_ended = Arc::new(AtomicBool::new(false));
    let (from_panel, to_panel) = split(far);
    let far = Far {
        panel: Panel(panel),
        from_panel: BufReader::with_capacity(CHUNK, from_panel),
        to_panel: ToPanel {
            wire: to_panel,
            is_ended: Arc::clone(&is_ended),
        },
    };
    let near = Near {
        wire,
        side,
        is_ended,
    };
    (near, far)
}

impl Near {
    fn leave(&self, how: Side) {
        self.side.send_if_modified(|side| {
            let is_open = *side == Side::Open;
            if is_open {
                *side = how;
            }
            is_open
        });
    }

    fn is_broken(&self) -> bool {
        !self.is_ended.load(Ordering::SeqCst)
    }
}

impl Drop for Near {
    fn drop(&mut self) {
        self.leave(Side::Gone);
    }
}

impl AsyncRead for Near {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let room = buffer.remaining();
        ready!(Pin::new(&mut self.wire).poll_read(cx, buffer))?;
        let is_over = room > 0 && buffer.remaining() == room;
        Poll::Ready(if is_over && self.is_broken() {
            Err(broken())
        } else {
            Ok(())
        })
    }
}

impl AsyncWrite for Near {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.wire).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.wire).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.side.is_closed() && self.is_broken() {
            return Poll::Ready(Err(broken()));
        }
        ready!(Pin::new(&mut self.wire).poll_shutdown(cx))?;
        self.leave(Side::Ended);
        Poll::Ready(Ok(()))
    }
}

fn broken() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the tunnel to the node broke")
}

impl Panel {
    async fn over(&self) {
        let mut side = self.0.clone();
        let _ = side.wait_for(|side| *side != Side::Open).await;
    }

    async fn gone(&self) {
        let mut side = self.0.clone();
        if side.wait_for(|side| *side == Side::Gone).await.is_err() {
            pending::<()>().await;
        }
    }
}

impl ToPanel {
    async fn end(&mut self) {
        self.is_ended.store(true, Ordering::SeqCst);
        takes(&mut self.wire, &[]).await;
    }
}

struct Left(Option<AtomicU64>);

impl Left {
    async fn carry(&self, to: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> io::Result<bool> {
        let Some(left) = &self.0 else {
            return Ok(takes(to, bytes).await);
        };
        let wanted = bytes.len() as u64;
        let before = left
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                Some(left.saturating_sub(wanted))
            })
            .unwrap_or_else(|left| left);
        let passed = usize::try_from(before.min(wanted)).unwrap_or(bytes.len());
        let taken = takes(to, &bytes[..passed]).await;
        if before <= wanted {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        Ok(taken)
    }
}

async fn carried(far: Far, agent: UnixStream, call: NodeCall, left: Left) {
    let Far {
        panel,
        mut from_panel,
        mut to_panel,
    } = far;
    let carried = match call {
        NodeCall::Stream => stream(&panel, &mut from_panel, &mut to_panel, agent, &left).await,
        _ => answer(&panel, &mut from_panel, &mut to_panel, agent, &left).await,
    };
    match carried {
        Ok(()) => {
            let _ = timeout(ENDS_WITHIN, copy(&mut from_panel, &mut sink())).await;
        }
        Err(error) => tracing::debug!(%error, "a tunnel to a node of the harness broke"),
    }
}

async fn answer(
    panel: &Panel,
    from_panel: &mut FromPanel,
    to_panel: &mut ToPanel,
    agent: UnixStream,
    left: &Left,
) -> io::Result<()> {
    let (from_agent, to_agent) = split(agent);
    let refused = async {
        there(from_panel, to_agent, left, pending::<()>).await?;
        sleep(ENDS_WITHIN).await;
        Err::<(), io::Error>(io::ErrorKind::TimedOut.into())
    };
    tokio::select! {
        biased;
        () = panel.over() => Err(io::ErrorKind::UnexpectedEof.into()),
        answered = back(from_agent, to_panel, left) => answered,
        refused = refused => refused,
    }
}

async fn stream(
    panel: &Panel,
    from_panel: &mut FromPanel,
    to_panel: &mut ToPanel,
    mut agent: UnixStream,
    left: &Left,
) -> io::Result<()> {
    let takes_nothing = Notify::new();
    let (ended, product_ended) = watch::channel(false);
    let carried = async {
        let mut request = Vec::new();
        from_panel.read_until(b'\n', &mut request).await?;
        if !left.carry(&mut agent, &request).await? {
            takes_nothing.notify_one();
        }
        let (line, descriptor) = answered(&agent).await?;
        drop(agent);
        let verdict: Value = serde_json::from_slice(&line)?;
        let is_open = verdict["ok"] == true;
        if is_open && descriptor.is_none() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        left.carry(&mut to_panel.wire, &line).await?;
        let Some(descriptor) = descriptor.filter(|_| is_open) else {
            to_panel.end().await;
            return Ok(());
        };
        let product = StdUnixStream::from(descriptor);
        product.set_nonblocking(true)?;
        let (from_product, to_product) = split(UnixStream::from_std(product)?);
        let sent = async {
            there(from_panel, to_product, left, || {
                silence(product_ended.clone())
            })
            .await?;
            takes_nothing.notify_one();
            Ok::<_, io::Error>(())
        };
        let received = async {
            back(from_product, to_panel, left).await?;
            ended.send_replace(true);
            Ok::<_, io::Error>(())
        };
        tokio::try_join!(sent, received).map(|_| ())
    };
    let late = async {
        tokio::select! {
            () = panel.over() => {}
            () = takes_nothing.notified() => {}
        }
        sleep(ENDS_WITHIN).await;
    };
    tokio::select! {
        biased;
        () = panel.gone() => Err(io::ErrorKind::UnexpectedEof.into()),
        carried = carried => carried,
        () = late => Err(io::ErrorKind::TimedOut.into()),
    }
}

async fn silence(mut ended: watch::Receiver<bool>) {
    let _ = ended.wait_for(|ended| *ended).await;
    sleep(ENDS_WITHIN).await;
}

async fn there<F: Future<Output = ()>>(
    from_panel: &mut FromPanel,
    mut to_agent: impl AsyncWrite + Unpin,
    left: &Left,
    silence: impl Fn() -> F,
) -> io::Result<()> {
    let mut chunk = vec![0; CHUNK];
    loop {
        let read = tokio::select! {
            biased;
            read = from_panel.read(&mut chunk) => read?,
            () = silence() => return Err(io::ErrorKind::TimedOut.into()),
        };
        if read == 0 {
            takes(&mut to_agent, &[]).await;
            return Ok(());
        }
        if !left.carry(&mut to_agent, &chunk[..read]).await? {
            return Ok(());
        }
    }
}

async fn back(
    mut from_agent: impl AsyncRead + Unpin,
    to_panel: &mut ToPanel,
    left: &Left,
) -> io::Result<()> {
    let mut chunk = vec![0; CHUNK];
    loop {
        let read = match from_agent.read(&mut chunk).await {
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => 0,
            read => read?,
        };
        if read == 0 {
            to_panel.end().await;
            return Ok(());
        }
        if !left.carry(&mut to_panel.wire, &chunk[..read]).await? {
            copy(&mut from_agent, &mut sink()).await?;
            return Ok(());
        }
    }
}

async fn takes(side: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> bool {
    let taken = if bytes.is_empty() {
        side.shutdown().await
    } else {
        side.write_all(bytes).await
    };
    if let Err(error) = &taken {
        tracing::debug!(%error, "one side of a tunnel takes nothing more");
    }
    taken.is_ok()
}

async fn answered(agent: &UnixStream) -> io::Result<(Vec<u8>, Option<OwnedFd>)> {
    let mut answer = Vec::new();
    let mut descriptor = None;
    while !answer.ends_with(b"\n") {
        let (read, last) = agent
            .async_io(Interest::READABLE, || received(agent, &mut answer))
            .await?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        descriptor = last.or(descriptor);
    }
    Ok((answer, descriptor))
}

fn received(agent: &UnixStream, answer: &mut Vec<u8>) -> io::Result<(usize, Option<OwnedFd>)> {
    let mut chunk = [0; CHUNK];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let message = recvmsg(
        agent,
        &mut [IoSliceMut::new(&mut chunk)],
        &mut control,
        RecvFlags::empty(),
    )?;
    let mut descriptor = None;
    for part in control.drain() {
        if let RecvAncillaryMessage::ScmRights(received) = part {
            for given in received {
                fcntl_setfd(&given, FdFlags::CLOEXEC)?;
                descriptor = Some(given);
            }
        }
    }
    answer.extend_from_slice(&chunk[..message.bytes]);
    Ok((message.bytes, descriptor))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::Shutdown;

    use keel_sdk::{AgentOpError, AgentScope, AgentStream};
    use serde_json::json;
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;

    const FAREWELL: &str = "probe.farewell";
    const POLICY: &str = "policy:\n  products:\n    demo: { classes: { probe: {} } }\n";
    const MIB: usize = 1024 * 1024;

    fn request(node: Id) -> String {
        let actor = json!({ "login": "alice", "level": "user" });
        let request = json!({
            "id": 1, "op": FAREWELL, "actor": actor, "request_id": "r", "product": "demo", "node": node.to_string(), "args": {},
        });
        format!("{request}\n")
    }

    async fn started() -> (FakeNodes, Id, UnboundedReceiver<usize>) {
        let (told, heard) = unbounded_channel();
        let farewell = move |_: &dyn AgentScope, args: Value| {
            let (near, far) = StdUnixStream::pair()
                .map_err(|error| AgentOpError::new("host.error.io", error.to_string()))?;
            let told = told.clone();
            std::thread::spawn(move || {
                (&far).write_all(b"bye").unwrap();
                far.shutdown(Shutdown::Write).unwrap();
                told.send((&far).read_to_end(&mut Vec::new()).unwrap()).ok();
            });
            Ok((args, AgentStream::from(near)))
        };
        let mut contributions = Contributions::default();
        contributions.add(AgentOp::stream::<Value, Value>(FAREWELL, farewell));
        let (nodes, node) = (FakeNodes::new(), Id::generate());
        nodes.agent(node, POLICY);
        nodes.start(&contributions).await.unwrap();
        (nodes, node, heard)
    }

    async fn opened(nodes: &FakeNodes, node: Id) -> ByteStream {
        let args = json!({});
        let route = nodes.open(&node, FAREWELL, &args, NodeCall::Stream);
        let NodeRoute::Remote { mut stream, .. } = route.await.unwrap() else {
            panic!("the node is another host");
        };
        stream.write_all(request(node).as_bytes()).await.unwrap();
        stream
    }

    #[tokio::test]
    async fn a_product_that_ended_still_gets_what_the_panel_sends_and_a_cut_is_never_an_end() {
        let (nodes, node, mut heard) = started().await;
        let mut stream = opened(&nodes, node).await;
        let mut said = Vec::new();
        stream.read_to_end(&mut said).await.unwrap();
        let text = String::from_utf8_lossy(&said);
        assert!(text.ends_with("\nbye"), "{text}");
        stream.write_all(&vec![7; MIB]).await.unwrap();
        stream.shutdown().await.unwrap();
        assert_eq!(heard.recv().await, Some(MIB));

        let but_two = said.len() - 2;
        nodes.cut_after(node, (request(node).len() + but_two) as u64);
        let mut stream = opened(&nodes, node).await;
        let mut part = Vec::new();
        stream.read_to_end(&mut part).await.unwrap_err();
        assert_eq!(part, said[..but_two]);
        stream.write_all(b"more").await.unwrap_err();
        stream.shutdown().await.unwrap_err();
    }

    #[tokio::test]
    async fn the_agent_of_a_node_goes_when_the_last_who_holds_the_nodes_has_gone() {
        let (nodes, node, _heard) = started().await;
        let other = nodes.clone();
        let socket = nodes.unplug(node).unwrap();
        nodes.start(&Contributions::default()).await.unwrap();
        assert_eq!(nodes.unplug(node), None);
        drop(nodes);
        sleep(Duration::from_millis(50)).await;
        assert!(socket.exists());
        drop(other);
        let home = socket.parent().unwrap();
        let cleared = async {
            while home.exists() {
                sleep(Duration::from_millis(5)).await;
            }
        };
        timeout(ENDS_WITHIN, cleared).await.unwrap();
    }
}
