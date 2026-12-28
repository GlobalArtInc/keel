use keel::prelude::*;
use keel::types::ErrorCode;
use keel_containers_servers::api::Server;
use keel_host::api::{Host, HostExecutor, Origin};

use crate::poll::PRODUCT;

pub(crate) const NO_ANSWER: &str = "containers.server.error.no_answer";
const BROKEN_FRAME: &str = "host.error.frame";
const NODE: &str = "node";
const OUTCOME: &str = "outcome";
const NOTHING_DONE: &str = "none";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fate {
    Unsent,
    Unknown,
    Silent,
    Answered,
}

pub(crate) struct Reach {
    executor: Arc<dyn HostExecutor>,
    origin: Origin,
    node: Option<Id>,
}

pub(crate) fn is_reachable(server: &Server) -> bool {
    let node = server.node.as_deref();
    server.local || node.is_some_and(|node| node.parse::<Id>().is_ok())
}

pub(crate) fn fate_of(error: &KeelError) -> Fate {
    let params = error.params();
    match params.get(OUTCOME) {
        Some(outcome) if outcome == NOTHING_DONE => Fate::Unsent,
        Some(_) => Fate::Unknown,
        None if params.contains_key(NODE) => Fate::Answered,
        None if error.code() == ErrorCode::Unavailable || error.key() == BROKEN_FRAME => {
            Fate::Silent
        }
        None => Fate::Answered,
    }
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
        let origin = Origin::new(PRODUCT, call.principal(), call.request_id());
        let executor = call.require::<dyn HostExecutor>()?;
        Ok(Self::to(server, executor, origin))
    }

    pub(crate) fn of_installation(
        executor: &Arc<dyn HostExecutor>,
        server: &Server,
        request_id: &str,
    ) -> Result<Self> {
        answering(server)?;
        let origin = Origin::installation(PRODUCT, request_id);
        Ok(Self::to(server, Arc::clone(executor), origin))
    }

    fn to(server: &Server, executor: Arc<dyn HostExecutor>, origin: Origin) -> Self {
        let node = node_of(server);
        Self {
            executor,
            origin: match node {
                Some(node) => origin.at(node),
                None => origin,
            },
            node,
        }
    }

    pub(crate) fn host(&self) -> Host<'_> {
        self.executor.on(self.origin.clone())
    }

    pub(crate) fn node(&self) -> Option<Id> {
        self.node
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outcome_is_told_by_the_parameter_and_without_a_node_by_the_code_as_ever() {
        let unavailable = || KeelError::unavailable("host.error.unreachable");
        let refused = || KeelError::conflict("containers.failed.exists");
        let there = |error: KeelError| error.param(NODE, "01J9Q3W6B1R8N5X2K4T7M0V9Z3");
        for (error, fate) in [
            (unavailable(), Fate::Silent),
            (KeelError::internal(BROKEN_FRAME), Fate::Silent),
            (KeelError::internal("host.error.unknown_op"), Fate::Answered),
            (refused(), Fate::Answered),
            (there(unavailable()).param(OUTCOME, "none"), Fate::Unsent),
            (there(refused()).param(OUTCOME, "none"), Fate::Unsent),
            (
                there(unavailable()).param(OUTCOME, "unknown"),
                Fate::Unknown,
            ),
            (there(refused()).param(OUTCOME, "later"), Fate::Unknown),
            (there(unavailable()), Fate::Answered),
            (there(refused()), Fate::Answered),
        ] {
            assert_eq!(fate_of(&error), fate, "{error:?}");
        }
    }

    #[test]
    fn a_server_is_reached_as_the_one_of_the_panel_or_by_a_number_that_is_one() {
        let server = |node: Option<&str>| Server {
            id: "s".to_owned(),
            name: "s".to_owned(),
            node: node.map(str::to_owned),
            local: node.is_none(),
            engine: None,
            state: "connected".to_owned(),
            site_told: None,
            site_address: None,
            panel_known: false,
        };
        let number = Some("01J9Q3W6B1R8N5X2K4T7M0V9Z3");
        for (node, is_here) in [(None, true), (number, true), (Some("node-1"), false)] {
            assert_eq!(is_reachable(&server(node)), is_here, "{node:?}");
        }
    }
}
