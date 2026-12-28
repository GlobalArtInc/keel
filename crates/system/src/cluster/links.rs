use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use keel_link::panel::{Fault, LinkError, Tunnel};
use keel_sdk::prelude::*;
use keel_sdk::system::{NodeCall, NodeLinks, NodeRoute};
use tokio::time::timeout;

use super::gate::carried;
use super::nodes::Registry;
use super::records::{self, Way};
use super::sessions::{Agent, Known, Live};

const ERROR_UNREACHABLE: &str = "host.error.unreachable";
const ERROR_FROZEN: &str = "host.error.frozen";
const ERROR_OUTDATED: &str = "host.error.outdated";
const ERROR_BUSY: &str = "host.error.busy";
const READ_WITHIN: Duration = Duration::from_secs(2);

pub static LINKS: ModuleDef = ModuleDef {
    id: "cluster_links",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["cluster"],
    migrations: None,
    init,
};

#[derive(Default)]
struct Offered(OnceLock<Arc<Links>>);

fn init(r: &mut Registrar) -> Result<()> {
    let offered = Arc::new(Offered::default());
    r.require::<Links>()
        .provide::<dyn NodeLinks>(offered.clone())
        .attach(move |ctx| async move {
            let links = ctx.require::<Links>()?;
            if offered.0.set(links).is_err() {
                tracing::warn!("the links were attached twice; the first ones stand");
            }
            Ok(())
        });
    Ok(())
}

#[async_trait]
impl NodeLinks for Offered {
    async fn open(&self, node: &Id, op: &str, args: &Value, call: NodeCall) -> Result<NodeRoute> {
        let links = self.0.get().ok_or_else(starting)?;
        links.open(node, op, args, call).await
    }
}

pub struct Routing {
    pub db: Db,
    pub clock: Arc<dyn Clock>,
    pub keel: String,
    pub operations: Vec<AgentOp>,
}

struct Route {
    db: Db,
    clock: Arc<dyn Clock>,
    keel: String,
    operations: HashMap<String, AgentOp>,
}

struct Asked<'a> {
    op: &'a str,
    args: &'a Value,
    call: NodeCall,
}

struct Ready {
    live: Live,
    agent: Arc<Agent>,
    other: Option<String>,
}

pub struct Links {
    registry: Arc<Registry>,
    route: OnceLock<Route>,
    local: OnceLock<Id>,
}

impl Links {
    pub fn new(registry: Arc<Registry>) -> Self {
        Self {
            registry,
            route: OnceLock::new(),
            local: OnceLock::new(),
        }
    }

    pub fn attach(&self, routing: Routing) {
        let operations = routing.operations.into_iter();
        let route = Route {
            db: routing.db,
            clock: routing.clock,
            keel: routing.keel,
            operations: operations.map(|op| (op.name().to_owned(), op)).collect(),
        };
        if self.route.set(route).is_err() {
            tracing::warn!("the cluster module was started twice; the first start stands");
        }
    }

    async fn way(&self, route: &Route, node: &Id, live: Option<&Live>) -> Result<Way> {
        let decisions = self.registry.decisions();
        let (name, session, now) = (node.to_string(), live.map(carried), route.clock.now());
        let reading = records::way(&route.db, &name, session.as_ref(), now);
        let reason = match timeout(READ_WITHIN, reading).await {
            Ok(Ok(way)) => {
                if way == Some(Way::Local) {
                    self.local.get_or_init(|| *node);
                }
                self.learn(live, decisions, way);
                return way.ok_or_else(|| unreachable("there is no such node"));
            }
            Ok(Err(error)) => error.to_string(),
            Err(_) => "no answer in time".to_owned(),
        };
        if self.local.get() == Some(node) {
            return Ok(Way::Local);
        }
        tracing::warn!(%node, reason, "the database does not tell the state of a node; the last known one counts");
        live.and_then(|live| self.registry.sessions().known(&live.session))
            .filter(|known| known.decisions == decisions && !known.is_closed)
            .map(|Known { is_frozen, .. }| Way::Link { is_frozen })
            .ok_or_else(|| unreachable("the database does not tell whether the node may be asked"))
    }

    fn learn(&self, live: Option<&Live>, decisions: u64, way: Option<Way>) {
        if let Some(live) = live {
            let known = Known {
                decisions,
                is_frozen: way == Some(Way::Link { is_frozen: true }),
                is_closed: !matches!(way, Some(Way::Link { .. })),
            };
            self.registry.sessions().learn(&live.session, known);
        }
    }

    async fn ready(&self, node: &Id, asked: &Asked<'_>) -> Result<Option<Ready>> {
        let route = self.route.get().ok_or_else(starting)?;
        let live = self.registry.sessions().of(&node.to_string());
        let is_frozen = match self.way(route, node, live.as_ref()).await? {
            Way::Local => return Ok(None),
            Way::Closed => return Err(unreachable("the node is not approved")),
            Way::Over { reason } => {
                if let Some(live) = &live {
                    live.session.close(reason);
                }
                return Err(unreachable("the node is not connected"));
            }
            Way::Link { is_frozen } => is_frozen,
        };
        let live = live
            .filter(|live| live.recorded.is_some())
            .ok_or_else(|| unreachable("the node is not connected"))?;
        if !live.agent_up {
            return Err(unreachable("the agent of the node does not answer"));
        }
        if is_frozen && !route.reads(asked) {
            return Err(KeelError::unavailable(ERROR_FROZEN));
        }
        let agent = live
            .agent
            .clone()
            .ok_or_else(|| unreachable("the agent of the node has not told what it can do"))?;
        if !agent.ops.contains(asked.op) {
            return Err(outdated(asked.op, &agent.version));
        }
        let other = (agent.version != route.keel).then(|| agent.version.clone());
        Ok(Some(Ready { live, agent, other }))
    }
}

impl Route {
    fn reads(&self, asked: &Asked<'_>) -> bool {
        asked.call == NodeCall::Answer
            && self.operations.get(asked.op).is_some_and(|operation| {
                !operation.is_stream()
                    && matches!(operation.access(asked.args), Ok(AgentAccess::Read))
            })
    }
}

#[async_trait]
impl NodeLinks for Links {
    async fn open(&self, node: &Id, op: &str, args: &Value, call: NodeCall) -> Result<NodeRoute> {
        let tunnel = match call {
            NodeCall::Answer => Tunnel::Agent,
            NodeCall::Stream => Tunnel::Stream,
            _ => return Err(unreachable("the link has no tunnel for such a call")),
        };
        let asked = Asked { op, args, call };
        let decisions = self.registry.decisions();
        let Some(Ready { live, agent, other }) = self.ready(node, &asked).await? else {
            return Ok(NodeRoute::Local);
        };
        let pipe = live
            .session
            .open(tunnel)
            .await
            .map_err(|error| refused(error, op, &agent.version))?;
        if self.registry.decisions() != decisions {
            self.ready(node, &asked).await?;
        }
        if !self.registry.sessions().is_live(&live.session) {
            return Err(unreachable(
                "the session of the node ended while the tunnel was opened",
            ));
        }
        Ok(NodeRoute::Remote {
            stream: ByteStream::new(pipe),
            other,
        })
    }
}

fn refused(error: LinkError, op: &str, version: &str) -> KeelError {
    match error.key {
        Fault::Busy => KeelError::conflict(ERROR_BUSY).param("detail", error.detail),
        Fault::Unreachable => unreachable(&error.detail),
        Fault::Unknown => outdated(op, version),
    }
}

fn starting() -> KeelError {
    unreachable("the panel is still starting")
}

fn unreachable(detail: &str) -> KeelError {
    KeelError::unavailable(ERROR_UNREACHABLE).param("detail", detail)
}

fn outdated(op: &str, version: &str) -> KeelError {
    KeelError::unavailable(ERROR_OUTDATED)
        .param("op", op)
        .param("version", version)
}
