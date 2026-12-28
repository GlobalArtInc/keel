use keel::prelude::*;
use keel_containers_servers::api::Server;
use keel_host::api::{Host, HostExecutor, Origin};

use crate::poll::PRODUCT;

pub(crate) const NO_ANSWER: &str = "containers.server.error.no_answer";

pub(crate) struct Reach {
    executor: Arc<dyn HostExecutor>,
    origin: Origin,
    node: Option<Id>,
}

pub(crate) fn is_reachable(server: &Server) -> bool {
    server.local
}

pub(crate) fn admit<P>(call: &Call<P>, server: &Server) -> Result<()> {
    if let Some(node) = node_of(server) {
        call.on_node(node);
    }
    answering(server)
}

fn answering(server: &Server) -> Result<()> {
    if is_reachable(server) {
        Ok(())
    } else {
        Err(KeelError::unavailable(NO_ANSWER))
    }
}

fn node_of(server: &Server) -> Option<Id> {
    let node = server.node.as_deref()?;
    node.parse::<Id>()
        .inspect_err(|error| {
            tracing::error!(server = server.id, %error, "the node of a server is not recorded as it should be");
        })
        .ok()
}

impl Reach {
    pub(crate) fn of<P>(call: &Call<P>, server: &Server) -> Result<Self> {
        admit(call, server)?;
        Ok(Self {
            executor: call.require::<dyn HostExecutor>()?,
            origin: Origin::new(PRODUCT, call.principal(), call.request_id()),
            node: node_of(server),
        })
    }

    pub(crate) fn of_installation(
        executor: &Arc<dyn HostExecutor>,
        server: &Server,
        request_id: &str,
    ) -> Result<Self> {
        answering(server)?;
        Ok(Self {
            executor: Arc::clone(executor),
            origin: Origin::installation(PRODUCT, request_id),
            node: node_of(server),
        })
    }

    pub(crate) fn host(&self) -> Host<'_> {
        self.executor.on(self.origin.clone())
    }

    pub(crate) fn node(&self) -> Option<Id> {
        self.node
    }
}
