use std::fmt;
use std::fs;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use keel_containers_engine::{Engine, Kind, Timeouts};
use keel_containers_rules::names::OperationId;
use keel_containers_rules::policy::{EngineChoice, Policy, Span};

use crate::error::Error;
use crate::folders::Folders;
use crate::host::Host;
use crate::lock::Guard;
use crate::look::Look;
use crate::refused::Refused;
use crate::steps::goes_on;
use crate::store::{ROOT, Store};
use crate::system::System;

pub(crate) const READING: Timeouts =
    Timeouts::new(Duration::from_secs(10), Duration::from_secs(30));
pub(crate) const CHANGING: Timeouts =
    Timeouts::new(Duration::from_secs(10), Duration::from_secs(120));

const LOCK_PATIENCE: Duration = Duration::from_secs(30);
const DOCKER_PROGRAMS: [&str; 2] = ["usr/bin/dockerd", "usr/sbin/dockerd"];
const PODMAN_PROGRAMS: [&str; 1] = ["usr/bin/podman"];

#[derive(Clone, Debug)]
pub struct Paths {
    pub state: PathBuf,
    pub base: PathBuf,
    pub docker: PathBuf,
    pub podman: PathBuf,
    pub owner: u32,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            state: ROOT.into(),
            base: "/".into(),
            docker: "/run/docker.sock".into(),
            podman: "/run/keel-containers/podman.sock".into(),
            owner: 0,
        }
    }
}

pub struct Server {
    pub(crate) policy: Policy,
    pub(crate) paths: Paths,
    pub(crate) host: Host,
    pub(crate) store: Store,
    pub(crate) uid_range: Option<Span>,
    pub(crate) system: Box<dyn System>,
}

impl fmt::Debug for Server {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Server")
            .field("paths", &self.paths)
            .finish_non_exhaustive()
    }
}

pub(crate) struct Held<'a> {
    pub(crate) guard: Guard<'a>,
    pub(crate) look: Look,
}

impl Server {
    pub fn open(
        policy: Policy,
        uid_range: Option<Span>,
        paths: Paths,
        system: Box<dyn System>,
    ) -> Result<Self, Refused> {
        let store = Store::open(&paths.state, paths.owner)?;
        let host = Host::new(paths.base.clone(), paths.owner);
        Ok(Self {
            policy,
            paths,
            host,
            store,
            uid_range,
            system,
        })
    }

    pub fn recover(&self, now: SystemTime) -> Result<(), Refused> {
        let guard = self.lock()?;
        let operations = self.store.operations();
        operations.interrupt(&guard, now, |operation| {
            goes_on(operation) || self.is_led(&operation.id)
        })?;
        self.store.clean(&guard, now)?;
        let touched = self.store.touched();
        match touched.forget_gone_folders(&guard, &self.folders()) {
            Err(error @ Error::BrokenRecord { .. }) => {
                tracing::warn!(%error, "no folder is forgotten");
                Ok(())
            }
            other => Ok(other.map(drop)?),
        }
    }

    fn is_led(&self, op: &OperationId) -> bool {
        match self.store.lead(op) {
            Ok(lead) => lead.is_none(),
            Err(error) => {
                tracing::warn!(%op, %error, "an operation is taken for one that goes on");
                true
            }
        }
    }

    pub(crate) fn lock(&self) -> Result<Guard<'_>, Refused> {
        Ok(self.store.lock(Instant::now() + LOCK_PATIENCE)?)
    }

    pub(crate) fn hold(&self) -> Result<Held<'_>, Refused> {
        self.held(self.lock()?)
    }

    pub(crate) fn held<'a>(&'a self, guard: Guard<'a>) -> Result<Held<'a>, Refused> {
        let mut look = self.look()?;
        match look.broken.pop() {
            Some(broken) => Err(Error::from(broken).into()),
            None => Ok(Held { guard, look }),
        }
    }

    pub(crate) fn folders(&self) -> Folders<'_> {
        Folders::new(&self.store, &self.host, &self.policy)
    }

    pub(crate) fn connect(&self) -> Result<Engine, Refused> {
        let wanted = self.wanted()?;
        let socket = match wanted {
            Kind::Docker => &self.paths.docker,
            Kind::Podman => &self.paths.podman,
        };
        let engine = Engine::connect(socket, READING)?;
        if engine.kind() != wanted {
            return Err(Refused::new("containers.failed.other_engine")
                .with("expected", name_of(wanted))
                .with("found", name_of(engine.kind())));
        }
        Ok(engine)
    }

    fn wanted(&self) -> Result<Kind, Refused> {
        let docker = || self.is_installed(&self.paths.docker, &DOCKER_PROGRAMS);
        let podman = || self.is_installed(&self.paths.podman, &PODMAN_PROGRAMS);
        match self.policy.engine() {
            EngineChoice::Docker => Ok(Kind::Docker),
            EngineChoice::Podman => Ok(Kind::Podman),
            EngineChoice::Auto => match (docker(), podman()) {
                (true, false) => Ok(Kind::Docker),
                (false, true) => Ok(Kind::Podman),
                (true, true) => Err(Refused::new("containers.failed.two_engines")),
                (false, false) => Err(Refused::new("containers.failed.no_engine")),
            },
        }
    }

    fn is_installed(&self, socket: &Path, programs: &[&str]) -> bool {
        fs::symlink_metadata(socket).is_ok_and(|meta| meta.file_type().is_socket())
            || programs
                .iter()
                .any(|program| self.paths.base.join(program).exists())
    }
}

pub(crate) fn name_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Docker => "docker",
        Kind::Podman => "podman",
    }
}
