use std::io;
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::sync::Arc;

use keel::agent::{self, journal};
use keel_containers_agent::{Keeper, Machine, Moment, Paths, Refused, Server};
use keel_containers_rules::policy::{self, Policy, Span};

const SOCKET_VARIABLE: &str = "NOTIFY_SOCKET";
const READY: &[u8] = b"READY=1\n";

#[derive(Debug, thiserror::Error)]
pub(crate) enum Fault {
    #[error(transparent)]
    Journal(#[from] journal::JournalError),
    #[error(transparent)]
    Host(#[from] agent::PolicyError),
    #[error("the section of containers in the policy of the host agent is not valid: {0}")]
    Section(#[from] policy::PolicyError),
    #[error("the policy of the host agent has no section of containers; run keel containers setup")]
    NoSection,
    #[error("{0}")]
    Refused(Refused),
    #[error("systemd is not told that the service is ready: {0}")]
    Notify(io::Error),
}

pub(crate) fn section(path: &Path) -> Result<(Policy, Option<Span>), Fault> {
    let host = agent::Policy::load(path)?;
    let class = host.class("containers", "containers");
    let policy = Policy::parse(class.ok_or(Fault::NoSection)?)?;
    let uids = host.uids().and_then(|(from, to)| Span::new(from, to));
    Ok((policy, uids))
}

pub(crate) fn serve(path: &Path) -> Result<(), Fault> {
    journal::init()?;
    let (policy, uids) = section(path)?;
    let machine = Machine::new(policy.clone(), "/");
    let server = Server::open(policy, uids, Paths::default(), Box::new(machine));
    let server = Arc::new(server.map_err(Fault::Refused)?);
    server.move_name_server();
    let keeper = Keeper::begin(server, Moment::clock()).map_err(Fault::Refused)?;
    ready().map_err(Fault::Notify)?;
    Err(Fault::Refused(keeper.run()))
}

fn ready() -> io::Result<()> {
    let Some(socket) = std::env::var_os(SOCKET_VARIABLE) else {
        return Ok(());
    };
    UnixDatagram::unbound()?
        .send_to(READY, Path::new(&socket))
        .map(drop)
}
