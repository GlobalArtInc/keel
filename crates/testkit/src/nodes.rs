use std::collections::BTreeMap;
use std::io::{self, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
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
    Interest, split,
};
use tokio::net::UnixStream;
use tokio::task::JoinSet;

use crate::agent::{InProcessAgent, Prepared};
use crate::harness::Error;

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
pub struct FakeNodes(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    nodes: BTreeMap<Id, FakeNode>,
    operations: Vec<AgentOp>,
}

#[derive(Default)]
struct FakeNode {
    local: bool,
    policy: Option<String>,
    socket: Option<PathBuf>,
    version: Option<String>,
    doubt: bool,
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
        self.change(node, |kept| kept.policy = Some(policy.to_owned()));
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

    pub(crate) fn prepared(&self) -> Result<Vec<(Id, Prepared)>, Error> {
        self.state()
            .nodes
            .iter()
            .filter_map(|(node, kept)| Some((*node, kept.policy.as_deref()?)))
            .map(|(node, policy)| Ok((node, Prepared::new(policy)?.on_node(node))))
            .collect()
    }

    pub(crate) async fn start(
        &self,
        prepared: Vec<(Id, Prepared)>,
        contributions: &Contributions,
    ) -> Result<Vec<InProcessAgent>, Error> {
        self.state().operations = contributions.of::<AgentOp>().cloned().collect();
        let mut agents = Vec::new();
        for (node, prepared) in prepared {
            let agent = prepared.start(contributions).await?;
            self.plug(node, agent.socket());
            agents.push(agent);
        }
        Ok(agents)
    }

    fn change<T>(&self, node: Id, change: impl FnOnce(&mut FakeNode) -> T) -> T {
        change(self.state().nodes.entry(node).or_default())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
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
            socket
        };
        let agent = UnixStream::connect(&socket)
            .await
            .map_err(|error| unreachable(&error.to_string()))?;
        let (near, far) = tokio::io::duplex(WINDOW);
        self.change(*node, |kept| {
            if kept.socket.as_ref() != Some(&socket) {
                return Err(unplugged());
            }
            while kept.tunnels.try_join_next().is_some() {}
            if kept.cut_after != Some(0) {
                let left = Left(kept.cut_after.map(AtomicU64::new));
                kept.tunnels.spawn(tunnel(far, agent, call, left));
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

struct Left(Option<AtomicU64>);

impl Left {
    async fn carry(&self, to: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> io::Result<()> {
        let Some(left) = &self.0 else {
            return to.write_all(bytes).await;
        };
        let wanted = bytes.len() as u64;
        let before = left
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                Some(left.saturating_sub(wanted))
            })
            .unwrap_or_else(|left| left);
        let taken = usize::try_from(before.min(wanted)).unwrap_or(bytes.len());
        to.write_all(&bytes[..taken]).await?;
        if before <= wanted {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        Ok(())
    }

    async fn relay(
        &self,
        from: &mut (impl AsyncRead + Unpin),
        to: &mut (impl AsyncWrite + Unpin),
    ) -> io::Result<()> {
        let mut chunk = vec![0; CHUNK];
        loop {
            match from.read(&mut chunk).await? {
                0 => return to.shutdown().await,
                read => self.carry(to, &chunk[..read]).await?,
            }
        }
    }
}

async fn tunnel(mut far: DuplexStream, agent: UnixStream, call: NodeCall, left: Left) {
    let node_side = match call {
        NodeCall::Stream => match handed(&mut far, agent, &left).await {
            Ok(Some(stream)) => stream,
            Ok(None) | Err(_) => return,
        },
        _ => agent,
    };
    let (mut from_panel, mut to_panel) = split(far);
    let (mut from_node, mut to_node) = split(node_side);
    let mut up = std::pin::pin!(left.relay(&mut from_panel, &mut to_node));
    let mut down = std::pin::pin!(left.relay(&mut from_node, &mut to_panel));
    let cut = tokio::select! {
        _ = &mut down => return,
        ended = &mut up => {
            ended.is_err_and(|error| error.kind() == io::ErrorKind::ConnectionAborted)
        }
    };
    if !cut {
        let _ = tokio::time::timeout(ENDS_WITHIN, down).await;
    }
}

async fn handed(
    far: &mut DuplexStream,
    mut agent: UnixStream,
    left: &Left,
) -> io::Result<Option<UnixStream>> {
    let mut request = Vec::new();
    BufReader::new(&mut *far)
        .read_until(b'\n', &mut request)
        .await?;
    left.carry(&mut agent, &request).await?;
    let (answer, descriptor) = tokio::select! {
        answered = answered(&agent) => answered?,
        _ = far.read_u8() => return Ok(None),
    };
    let refused = serde_json::from_slice::<Value>(&answer).is_ok_and(|said| said["ok"] == false);
    if descriptor.is_none() && !refused {
        return Ok(None);
    }
    left.carry(far, &answer).await?;
    descriptor
        .map(|descriptor| {
            let stream = StdUnixStream::from(descriptor);
            stream.set_nonblocking(true)?;
            UnixStream::from_std(stream)
        })
        .transpose()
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
