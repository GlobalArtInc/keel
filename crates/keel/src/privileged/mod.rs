mod carried;
mod catalogue;
mod channel;
mod outcome;
mod request;
mod update;

use std::future::Future;
use std::path::Path;
use std::time::Duration;

use keel_host_agent::journal::JournalError;
use keel_host_agent::{Agent, AgentError, Node, NodeError, Policy};
use keel_release::ReleaseError;

use crate::agent::{CommandError, Commands, ToolError, Tools};

pub(crate) use catalogue::Catalogue;
pub(crate) use channel::{Source, SourceError};
pub(crate) use outcome::Report;
pub(crate) use request::{Request, RequestError};
pub(crate) use update::{Releases, Runner, UpdateError};

pub(crate) const DEFAULT_SOCKET: &str = "/run/keel/agent.sock";
pub(crate) const DEFAULT_POLICY: &str = "/etc/keel/agent.yaml";
pub(crate) const DEFAULT_NODE: &str = "/etc/keel/node.yaml";
pub(crate) const DEFAULT_REQUEST: &str = "/var/lib/keel/update.request";
pub(crate) const DEFAULT_RESULT: &str = "/run/keel-update/result.json";
pub(crate) const DEFAULT_OPT: &str = keel_host_agent::DEFAULT_OPT;
pub(crate) const DEFAULT_UNIT_DIR: &str = "/etc/systemd/system";
pub(crate) const DEFAULT_SYSTEMCTL: &str = "systemctl";

#[derive(Debug, thiserror::Error)]
pub(crate) enum PrivilegedError {
    #[error(transparent)]
    Request(#[from] RequestError),
    #[error(transparent)]
    Source(#[from] SourceError),
    #[error(transparent)]
    Release(#[from] ReleaseError),
    #[error(transparent)]
    Update(#[from] UpdateError),
    #[error(transparent)]
    Node(#[from] NodeError),
    #[error(transparent)]
    Agent(#[from] AgentError),
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error(transparent)]
    Command(#[from] CommandError),
    #[error(transparent)]
    Tool(#[from] ToolError),
}

pub(crate) struct HostPolicy<'a> {
    pub(crate) socket: &'a Path,
    pub(crate) policy: &'a Path,
    pub(crate) node: &'a Path,
    pub(crate) user: &'a str,
    pub(crate) templates: &'a Path,
    pub(crate) catalogue: Catalogue,
}

pub(crate) async fn serve(
    host: HostPolicy<'_>,
    shutdown: impl Future<Output = ()>,
) -> Result<(), PrivilegedError> {
    keel_host_agent::journal::init()?;
    let socket = host.socket;
    let bound = agent_of(host)?.bind(socket).await?;
    bound.serve(shutdown).await;
    Ok(())
}

pub(crate) fn holds(
    host: HostPolicy<'_>,
    within: Duration,
) -> Result<Vec<String>, PrivilegedError> {
    Ok(agent_of(host)?.holds(within))
}

fn agent_of(host: HostPolicy<'_>) -> Result<Agent, PrivilegedError> {
    Commands::of(host.catalogue.commands)?;
    Tools::of(host.catalogue.tools)?;
    let node = Node::load(host.node)?;
    let node_id = node.as_ref().and_then(|node| node.node);
    let is_node = node.is_some();
    let policy = Policy::load(host.policy);
    let operations = host.catalogue.operations.len();
    let templates = host.catalogue.templates.len();
    let duties = host.catalogue.duties.len();
    let agent = Agent::for_user(policy, host.user, host.templates.to_owned(), node)?
        .extend(host.catalogue.operations, host.catalogue.templates)?
        .duties(host.catalogue.duties)?
        .held_by(host.catalogue.holds)
        .leaving(host.catalogue.leavings);
    tracing::info!(
        policy = %host.policy.display(),
        user = %host.user,
        admitted_uid = agent.admitted(),
        node = is_node,
        node_id = node_id.map(tracing::field::display),
        operations,
        templates,
        duties,
        "keel privileged serves the host policy; the update policy runs from the request file"
    );
    Ok(agent)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use keel_sdk::AgentCommand;

    use super::*;

    #[test]
    fn a_name_two_products_give_a_command_keeps_the_agent_from_starting() {
        let command = |product: &str| AgentCommand::new(product, "trash", "", |_, _| Ok(()));
        let absent = Path::new("/nonexistent");
        let refused = agent_of(HostPolicy {
            socket: absent,
            policy: absent,
            node: absent,
            user: "keel",
            templates: absent,
            catalogue: Catalogue {
                commands: vec![command("vm"), command("dns")],
                ..Catalogue::default()
            },
        })
        .err();
        assert!(
            matches!(
                refused,
                Some(PrivilegedError::Command(CommandError::Twice { .. }))
            ),
            "{refused:?}"
        );
    }

    #[test]
    fn a_file_of_the_node_that_is_not_understood_keeps_the_agent_from_starting_and_a_policy_does_not()
     {
        let dir = tempfile::tempdir().unwrap();
        let node = dir.path().join("node.yaml");
        let absent = Path::new("/nonexistent");
        let started = || {
            agent_of(HostPolicy {
                socket: absent,
                policy: absent,
                node: &node,
                user: "root",
                templates: absent,
                catalogue: Catalogue::default(),
            })
            .err()
        };
        let unread = |refused: &Option<PrivilegedError>| {
            matches!(refused, Some(PrivilegedError::Agent(AgentError::Policy(_))))
        };
        assert!(unread(&started()));
        fs::write(&node, "").unwrap();
        assert!(matches!(started(), Some(PrivilegedError::Node(_))));
        fs::write(&node, "version: 1\npanel: p\nca: c\n").unwrap();
        assert!(!unread(&started()));
    }
}
