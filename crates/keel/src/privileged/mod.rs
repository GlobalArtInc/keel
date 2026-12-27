mod catalogue;
mod channel;
mod outcome;
mod request;
mod update;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::{fs, io};

use keel_host_agent::journal::JournalError;
use keel_host_agent::{Agent, AgentError, Policy, PolicyError};
use keel_release::ReleaseError;

use crate::agent::{CommandError, Commands};

pub(crate) use catalogue::Catalogue;
pub(crate) use channel::{Source, SourceError};
pub(crate) use outcome::Report;
pub(crate) use request::{Request, RequestError};
pub(crate) use update::{Runner, UpdateError};

pub(crate) const DEFAULT_SOCKET: &str = "/run/keel/agent.sock";
pub(crate) const DEFAULT_POLICY: &str = "/etc/keel/agent.yaml";
pub(crate) const DEFAULT_NODE: &str = "/etc/keel/node.yaml";
pub(crate) const DEFAULT_REQUEST: &str = "/var/lib/keel/update.request";
pub(crate) const DEFAULT_RESULT: &str = "/run/keel-update/result.json";
pub(crate) const DEFAULT_OPT: &str = "/opt/keel";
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
    Policy(#[from] PolicyError),
    #[error(transparent)]
    Agent(#[from] AgentError),
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error(transparent)]
    Command(#[from] CommandError),
    #[error(
        "whether this host is a node of a cluster is not known, {path} cannot be looked up: {source}"
    )]
    Node {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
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

fn agent_of(host: HostPolicy<'_>) -> Result<Agent, PrivilegedError> {
    Commands::of(host.catalogue.commands)?;
    let node = is_node(host.node)?;
    let policy = Policy::load(host.policy)?;
    let operations = host.catalogue.operations.len();
    let templates = host.catalogue.templates.len();
    let agent = Agent::for_user(policy, host.user, host.templates.to_owned(), node)?
        .extend(host.catalogue.operations, host.catalogue.templates)?;
    tracing::info!(
        policy = %host.policy.display(),
        user = %host.user,
        admitted_uid = agent.admitted(),
        node,
        operations,
        templates,
        "keel privileged serves the host policy; the update policy runs from the request file"
    );
    Ok(agent)
}

fn is_node(path: &Path) -> Result<bool, PrivilegedError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(PrivilegedError::Node {
            path: path.to_owned(),
            source,
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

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
                operations: Vec::new(),
                templates: Vec::new(),
                commands: vec![command("vm"), command("dns")],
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
    fn a_host_is_a_node_while_its_file_is_there_and_an_unanswered_question_is_no_answer() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("node.yaml");
        assert!(!is_node(&file).unwrap());
        assert!(!is_node(&dir.path().join("absent/node.yaml")).unwrap());
        symlink(dir.path().join("gone"), &file).unwrap();
        assert!(is_node(&file).unwrap());
        fs::remove_file(&file).unwrap();
        fs::write(&file, "").unwrap();
        assert!(is_node(&file).unwrap());
        let below = file.join("node.yaml");
        assert!(
            matches!(is_node(&below), Err(PrivilegedError::Node { path, .. }) if path == below)
        );
    }
}
