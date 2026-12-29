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
use crate::known::Reached;
use crate::lock::Guard;
use crate::look::Look;
use crate::machine::unit_of;
use crate::refused::Refused;
use crate::steps::goes_on;
use crate::store::{ROOT, Store};
use crate::system::System;

pub(crate) const READING: Timeouts =
    Timeouts::new(Duration::from_secs(10), Duration::from_secs(30));
pub(crate) const AT_ONCE: Timeouts = Timeouts::new(Duration::from_secs(2), Duration::from_secs(5));
pub(crate) const CHANGING: Timeouts =
    Timeouts::new(Duration::from_secs(10), Duration::from_secs(120));

pub(crate) const ENGINE_STOPPED: &str = "containers.failed.engine_stopped";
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

impl Paths {
    pub(crate) fn socket(&self, engine: Kind) -> &Path {
        match engine {
            Kind::Docker => &self.docker,
            Kind::Podman => &self.podman,
        }
    }

    pub(crate) fn has_engine(&self, engine: Kind) -> bool {
        let programs: &[&str] = match engine {
            Kind::Docker => &DOCKER_PROGRAMS,
            Kind::Podman => &PODMAN_PROGRAMS,
        };
        fs::symlink_metadata(self.socket(engine)).is_ok_and(|meta| meta.file_type().is_socket())
            || programs
                .iter()
                .any(|program| self.base.join(program).exists())
    }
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
            }
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        self.check_anew(&guard, now)
    }

    pub(crate) fn is_led(&self, op: &OperationId) -> bool {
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
        Self::whole(guard, self.look()?)
    }

    pub(crate) fn whole(guard: Guard<'_>, mut look: Look) -> Result<Held<'_>, Refused> {
        match look.broken.pop() {
            Some(broken) => Err(Error::from(broken).into()),
            None => Ok(Held { guard, look }),
        }
    }

    pub(crate) fn folders(&self) -> Folders<'_> {
        Folders::new(&self.store, &self.host, &self.policy)
    }

    pub(crate) fn connect(&self) -> Result<Engine, Refused> {
        Ok(self.reach()?.client)
    }

    pub(crate) fn connect_at_once(&self) -> Result<Engine, Refused> {
        self.engine_is_on().map_err(Refused::passing)?;
        Ok(self.reach_within(AT_ONCE)?.client)
    }

    pub(crate) fn reach(&self) -> Result<Reached, Refused> {
        self.engine_is_on().map_err(Refused::passing)?;
        self.reach_and_wake()
    }

    pub(crate) fn reach_and_wake(&self) -> Result<Reached, Refused> {
        self.reach_within(READING)
    }

    fn reach_within(&self, within: Timeouts) -> Result<Reached, Refused> {
        let wanted = self.wanted()?;
        let greeted = Engine::greet(self.paths.socket(wanted), within)?;
        let reached = Reached::through(greeted, &self.host, within)?;
        let found = reached.client.kind();
        if found != wanted {
            return Err(Refused::new("containers.failed.other_engine")
                .with("expected", name_of(wanted))
                .with("found", name_of(found)));
        }
        Ok(reached)
    }

    pub(crate) fn engine_is_on(&self) -> Result<(), Refused> {
        let engine = self.wanted()?;
        let stopped = Refused::new(ENGINE_STOPPED);
        let stopped = stopped
            .with("engine", name_of(engine))
            .with("command", format!("systemctl start {}", unit_of(engine)));
        match self.system.is_engine_on(engine) {
            Ok(true) => Ok(()),
            Ok(false) => Err(stopped),
            Err(message) => Err(stopped.with("message", message)),
        }
    }

    pub(crate) fn site_users_moved(&self) -> Option<Refused> {
        let users = self.policy.site_users();
        if self.uid_range == Some(users) {
            return None;
        }
        let refused = Refused::new("containers.failed.site_users")
            .with("from", users.from())
            .with("to", users.to())
            .with("command", "keel containers setup");
        Some(refused)
    }

    pub(crate) fn is_going_down(&self, engine: Kind) -> Result<bool, Refused> {
        self.system.is_going_down(engine).map_err(|message| {
            Refused::new("containers.failed.server_state")
                .with("message", message)
                .passing()
        })
    }

    pub(crate) fn wanted(&self) -> Result<Kind, Refused> {
        let has = |engine| self.paths.has_engine(engine);
        match self.policy.engine() {
            EngineChoice::Docker => Ok(Kind::Docker),
            EngineChoice::Podman => Ok(Kind::Podman),
            EngineChoice::Auto => match (has(Kind::Docker), has(Kind::Podman)) {
                (true, false) => Ok(Kind::Docker),
                (false, true) => Ok(Kind::Podman),
                (true, true) => Err(Refused::new("containers.failed.two_engines")),
                (false, false) => Err(Refused::new("containers.failed.no_engine")),
            },
        }
    }
}

pub(crate) fn name_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Docker => "docker",
        Kind::Podman => "podman",
    }
}
