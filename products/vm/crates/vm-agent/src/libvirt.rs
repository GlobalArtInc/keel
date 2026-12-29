#[cfg(all(test, feature = "testing"))]
mod daemon;
#[cfg(all(test, feature = "testing"))]
mod stand;
#[cfg(all(test, feature = "testing"))]
mod tests;

use std::cell::Cell;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keel::types::Id;
use keel_vm_libvirt::{
    CloseReason, Connection, Delivery, DestroyFlags, DiskErrorCode, Domain as Known, DomainStatus,
    Error, ErrorCode, OpenError, Options, RebootFlags, Result as Answer, ShutdownFlags, StartFlags,
    UndefineFlags, Uuid, Version, XmlFlags,
};
use tracing::span::EnteredSpan;
use ulid::Ulid;

use crate::MachineId;
use crate::hypervisor::{
    Confinement, Domain, DomainReason, DomainState, Hypervisor, HypervisorError, HypervisorVersion,
    Sent,
};
use crate::policy::{NodePolicy, OLDEST_LIBVIRT};
use crate::seen;

const OPENING: Duration = Duration::from_secs(2);
pub(crate) const CALL: Duration = Duration::from_secs(4);
pub(crate) const LIST: Duration = Duration::from_millis(2500);
pub(crate) const DESCRIPTION: Duration = Duration::from_millis(1500);
const DISK_ERRORS: Duration = Duration::from_millis(500);
const CLOSING: Duration = Duration::from_millis(250);
const JOURNAL_LIMIT: usize = 1024;
const UNREADABLE: &str = "libvirt gave an answer nobody can read";
const VIRTUALIZATION: &str = "kvm";

type Outcome<T = ()> = Result<T, HypervisorError>;

struct Libvirt {
    socket: PathBuf,
    oldest: Version,
    idle: Mutex<Option<Connection>>,
}

struct Talk {
    connection: Connection,
    begun: Instant,
    limit: Duration,
    sound: Cell<bool>,
}

pub(crate) fn connect(policy: &NodePolicy) -> Box<dyn Hypervisor> {
    Box::new(Libvirt::of(&policy.hypervisor, oldest()))
}

#[cfg(all(test, target_os = "linux", feature = "testing"))]
pub(crate) fn connect_to_any(policy: &NodePolicy) -> Box<dyn Hypervisor> {
    let any = Version {
        major: 0,
        minor: 0,
        release: 0,
    };
    Box::new(Libvirt::of(&policy.hypervisor, any))
}

fn oldest() -> Version {
    let [major, minor, release] = OLDEST_LIBVIRT;
    Version {
        major,
        minor,
        release,
    }
}

impl Libvirt {
    fn of(socket: &Path, oldest: Version) -> Self {
        Self {
            socket: socket.to_owned(),
            oldest,
            idle: Mutex::new(None),
        }
    }

    fn idle(&self) -> MutexGuard<'_, Option<Connection>> {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take_idle(&self) -> Option<Connection> {
        let taken = self.idle().take();
        taken.filter(|connection| connection.closed().is_none())
    }

    fn talk<T>(&self, limit: Duration, work: impl FnOnce(&Talk) -> Outcome<T>) -> Outcome<T> {
        let begun = Instant::now();
        let connection = match self.take_idle() {
            Some(connection) => connection,
            None => open(&self.socket, limit.min(OPENING))?,
        };
        let talk = Talk {
            connection,
            begun,
            limit,
            sound: Cell::new(true),
        };
        let outcome = work(&talk);
        if talk.sound.get() {
            let spare = self.idle().replace(talk.connection);
            drop(spare);
        }
        outcome
    }

    fn about<T>(
        &self,
        id: MachineId,
        limit: Duration,
        work: impl FnOnce(&Talk, &Known) -> Outcome<T>,
    ) -> Outcome<T> {
        let _machine = named(id);
        self.talk(limit, |talk| {
            let known = talk.ask(|connection| connection.domain(uuid_of(id)));
            work(talk, &known.map_err(before_the_request)?)
        })
    }

    fn change(
        &self,
        id: MachineId,
        ready: impl FnOnce(&Talk, &Known) -> Outcome,
        act: impl FnOnce(&Connection, &Known) -> Answer<()>,
    ) -> Outcome {
        self.about(id, CALL, |talk, known| {
            ready(talk, known).map_err(before_the_request)?;
            talk.ask(|connection| act(connection, known))
        })
    }

    fn recent_enough(&self, talk: &Talk) -> Outcome {
        let found = talk.ask(Connection::library_version)?;
        if found >= self.oldest {
            return Ok(());
        }
        Err(HypervisorError::Refused(format!(
            "libvirt {found} starts no machine, {} or a newer one is needed",
            self.oldest
        )))
    }

    fn look_closer(&self, known: &Known, seen: Domain, left: Duration) -> Domain {
        if seen.reason != DomainReason::DiskError || left.is_zero() {
            return seen;
        }
        let _machine = named(seen.id);
        let errors = self.talk(left.min(DISK_ERRORS), |talk| {
            talk.ask(|connection| connection.disk_errors(known))
        });
        let full = errors.is_ok_and(|errors| {
            errors
                .iter()
                .any(|error| error.code == DiskErrorCode::NO_SPACE)
        });
        if full {
            Domain {
                reason: DomainReason::NoSpace,
                ..seen
            }
        } else {
            seen
        }
    }
}

impl Drop for Libvirt {
    fn drop(&mut self) {
        if let Some(connection) = self.take_idle()
            && let Err(error) = connection.within(CLOSING).close()
        {
            tracing::debug!(error = %in_the_journal(&error), "libvirt was left without a farewell");
        }
    }
}

impl Talk {
    fn left(&self) -> Duration {
        self.limit.saturating_sub(self.begun.elapsed())
    }

    fn ask<T>(&self, call: impl FnOnce(&Connection) -> Answer<T>) -> Outcome<T> {
        self.ask_and_tell(call, told)
    }

    fn ask_and_tell<T>(
        &self,
        call: impl FnOnce(&Connection) -> Answer<T>,
        tell: impl FnOnce(&Error) -> HypervisorError,
    ) -> Outcome<T> {
        call(&self.connection.within(self.left())).map_err(|error| {
            let told = tell(&error);
            if matches!(
                told,
                HypervisorError::Timeout(_) | HypervisorError::Disconnected { .. }
            ) {
                self.sound.set(false);
            }
            if expected(&error, &told) {
                tracing::debug!(error = %in_the_journal(&error), "libvirt did not do what it was asked");
            } else {
                tracing::warn!(error = %in_the_journal(&error), "libvirt did not do what it was asked");
            }
            told
        })
    }

    fn state(&self, known: &Known) -> Outcome<DomainState> {
        let status = self.ask(|connection| connection.status(known))?;
        Ok(DomainState::of_libvirt(status.state.0))
    }

    fn running(&self, known: &Known) -> Outcome {
        match self.state(known)? {
            DomainState::Running => Ok(()),
            _ => Err(HypervisorError::WrongState),
        }
    }

    fn look(&self, known: &Known) -> Outcome<Domain> {
        let status = self.ask(|connection| connection.status(known))?;
        Ok(Domain {
            id: machine_of(known.uuid),
            name: known.name.clone(),
            state: DomainState::of_libvirt(status.state.0),
            reason: reason(status),
            autostart: self.ask(|connection| connection.autostart(known))?,
        })
    }
}

impl Hypervisor for Libvirt {
    fn version(&self) -> Outcome<HypervisorVersion> {
        self.talk(CALL, |talk| {
            Ok(HypervisorVersion {
                libvirt: talk.ask(Connection::library_version)?.to_string(),
                qemu: talk.ask(Connection::hypervisor_version)?.to_string(),
            })
        })
    }

    fn confinement(&self, limit: Duration) -> Outcome<Option<Confinement>> {
        let told = self.talk(limit, |talk| talk.ask(Connection::capabilities))?;
        let models = seen::security_models(&told).ok_or_else(unreadable)?;
        Ok([Confinement::AppArmor, Confinement::SeLinux]
            .into_iter()
            .find(|known| models.iter().any(|model| model == known.model())))
    }

    fn machine_type(&self, arch: &str, board: &str) -> Outcome<String> {
        let told = self.talk(CALL, |talk| {
            talk.ask(|connection| connection.domain_capabilities(arch, board, VIRTUALIZATION))
        })?;
        seen::machine_type(&told)
            .filter(|exact| exact != board)
            .ok_or_else(unreadable)
    }

    fn domains(&self) -> Outcome<Vec<Domain>> {
        let begun = Instant::now();
        let seen = self.talk(LIST, |talk| {
            let mut seen = Vec::new();
            for known in talk.ask(Connection::domains)? {
                match talk.look(&known) {
                    Ok(domain) => seen.push((known, domain)),
                    Err(HypervisorError::Missing) => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(seen)
        })?;
        let left = || LIST.saturating_sub(begun.elapsed());
        Ok(seen
            .into_iter()
            .map(|(known, domain)| self.look_closer(&known, domain, left()))
            .collect())
    }

    fn domain(&self, id: MachineId) -> Outcome<Domain> {
        let begun = Instant::now();
        let (known, seen) = self.about(id, CALL, |talk, known| {
            Ok((known.clone(), talk.look(known)?))
        })?;
        Ok(self.look_closer(&known, seen, CALL.saturating_sub(begun.elapsed())))
    }

    fn description(&self, id: MachineId, live: bool) -> Outcome<String> {
        let flags = if live {
            XmlFlags::NONE
        } else {
            XmlFlags::INACTIVE
        };
        self.about(id, DESCRIPTION, |talk, known| {
            talk.ask(|connection| connection.xml(known, flags))
        })
    }

    fn define(&self, xml: &str) -> Outcome {
        self.talk(CALL, |talk| {
            talk.ask(|connection| connection.define(xml).map(drop))
        })
    }

    fn undefine(&self, id: MachineId) -> Outcome {
        let flags = UndefineFlags::KEEP_NVRAM
            | UndefineFlags::MANAGED_SAVE
            | UndefineFlags::SNAPSHOTS_METADATA
            | UndefineFlags::CHECKPOINTS_METADATA;
        self.change(id, in_any_state, |connection, known| {
            connection.undefine(known, flags)
        })
    }

    fn forbid_autostart(&self, id: MachineId) -> Outcome {
        self.change(id, in_any_state, |connection, known| {
            connection.set_autostart(known, false)
        })
    }

    fn start(&self, id: MachineId) -> Outcome {
        self.change(
            id,
            |talk, _| self.recent_enough(talk),
            |connection, known| connection.start(known, StartFlags::NONE).map(drop),
        )
    }

    fn shutdown(&self, id: MachineId) -> Outcome {
        self.change(id, in_any_state, |connection, known| {
            connection.shutdown(known, ShutdownFlags::ACPI_POWER_BUTTON)
        })
    }

    fn destroy(&self, id: MachineId) -> Outcome {
        self.about(id, CALL, |talk, known| {
            let before = talk.state(known).map_err(before_the_request)?;
            let ended = talk.ask(|connection| connection.destroy(known, DestroyFlags::NONE));
            if ended != Err(HypervisorError::WrongState) || !before.active() {
                return ended;
            }
            match talk.state(known).map_err(after_the_request)? {
                DomainState::Stopped => Ok(()),
                _ => ended,
            }
        })
    }

    fn reset(&self, id: MachineId) -> Outcome {
        self.change(id, Talk::running, Connection::reset)
    }

    fn reboot(&self, id: MachineId) -> Outcome {
        self.change(id, Talk::running, |connection, known| {
            connection.reboot(known, RebootFlags::ACPI_POWER_BUTTON)
        })
    }

    fn resume(&self, id: MachineId) -> Outcome {
        self.change(id, in_any_state, Connection::resume)
    }

    fn resize_disk(&self, id: MachineId, target: &str, bytes: u64) -> Outcome {
        self.change(id, in_any_state, |connection, known| {
            connection.grow_disk(known, target, bytes)
        })
    }

    fn guest(&self, id: MachineId, command: &str, limit: Duration) -> Outcome<String> {
        self.about(id, limit, |talk, known| {
            let said = talk.ask_and_tell(
                |connection| connection.agent_command(known, command, limit),
                told_of_the_guest,
            )?;
            said.ok_or_else(|| HypervisorError::Refused("the guest said nothing".to_owned()))
        })
    }
}

fn open(socket: &Path, limit: Duration) -> Outcome<Connection> {
    let options = Options {
        open_limit: limit,
        ..Options::default()
    };
    Connection::open(socket, &options).map_err(|error| {
        tracing::warn!(error = %in_the_journal(&error), "libvirt does not open a connection");
        unopened(&error)
    })
}

fn named(id: MachineId) -> EnteredSpan {
    tracing::info_span!("libvirt", machine = %id.id()).entered()
}

fn in_any_state(_: &Talk, _: &Known) -> Outcome {
    Ok(())
}

fn uuid_of(id: MachineId) -> Uuid {
    Uuid::from_bytes(u128::from(Ulid::from(id.id())).to_be_bytes())
}

fn machine_of(uuid: Uuid) -> MachineId {
    let number = u128::from_be_bytes(*uuid.as_bytes());
    MachineId::from(Id::from(Ulid::from(number)))
}

fn reason(status: DomainStatus) -> DomainReason {
    match status {
        DomainStatus::OFF_BY_GUEST => DomainReason::Guest,
        DomainStatus::OFF_BY_HOST | DomainStatus::PAUSED_BY_REQUEST => DomainReason::Host,
        DomainStatus::OFF_AFTER_CRASH | DomainStatus::OFF_AFTER_FAILED_START => {
            DomainReason::Failed
        }
        DomainStatus::PAUSED_BY_DISK_ERROR => DomainReason::DiskError,
        _ => DomainReason::Unknown,
    }
}

fn told(error: &Error) -> HypervisorError {
    let lost = |sent, detail: &str| HypervisorError::Disconnected {
        sent,
        detail: detail.to_owned(),
    };
    match error {
        Error::Remote { error, .. } => refused(error.code),
        Error::TimedOut { delivery, .. } => HypervisorError::Timeout(sent(*delivery)),
        Error::ConnectionLost {
            reason, delivery, ..
        } => lost(sent(*delivery), ended(reason)),
        Error::InvalidReply { .. } => lost(Sent::Unknown, UNREADABLE),
        Error::InvalidRequest { .. } => {
            HypervisorError::Refused("libvirt has no room for such a request".to_owned())
        }
    }
}

fn told_of_the_guest(error: &Error) -> HypervisorError {
    match error.code() {
        Some(code @ ErrorCode::ARGUMENT_UNSUPPORTED) => because(
            "the machine has no channel for the agent of the guest",
            code,
        ),
        _ => told(error),
    }
}

fn because(why: &str, code: ErrorCode) -> HypervisorError {
    HypervisorError::Refused(format!("{why}, error {}", code.0))
}

fn refused(code: ErrorCode) -> HypervisorError {
    let why = match code {
        ErrorCode::NO_DOMAIN => return HypervisorError::Missing,
        ErrorCode::OPERATION_INVALID => return HypervisorError::WrongState,
        ErrorCode::OPERATION_TIMEOUT | ErrorCode::AGENT_COMMAND_TIMEOUT => {
            return HypervisorError::Timeout(Sent::Unknown);
        }
        ErrorCode::XML_ERROR | ErrorCode::XML_INVALID_SCHEMA => "the description breaks the schema",
        ErrorCode::CONFIG_UNSUPPORTED | ErrorCode::ARGUMENT_UNSUPPORTED => {
            "the node does not support this"
        }
        ErrorCode::INVALID_ARG => "an argument is not a valid one",
        ErrorCode::DOMAIN_EXISTS => "another machine has this name or uuid",
        ErrorCode::RESOURCE_BUSY => "something the machine needs is in use",
        ErrorCode::ACCESS_DENIED => "the agent has no right to do this",
        ErrorCode::AGENT_UNRESPONSIVE | ErrorCode::AGENT_UNSYNCED => {
            "the agent of the guest is silent"
        }
        ErrorCode::AGENT_COMMAND_FAILED => "the agent of the guest could not do it",
        _ => "the journal of the node says why",
    };
    because(why, code)
}

fn unopened(error: &OpenError) -> HypervisorError {
    let detail = match error {
        OpenError::TimedOut(_) => return HypervisorError::Timeout(Sent::No),
        OpenError::Connect { cause, .. } => format!("its socket does not open, {cause}"),
        OpenError::Setup(cause) => format!("the agent has no means to connect, {cause}"),
        OpenError::Lost(reason) => ended(reason).to_owned(),
        OpenError::AuthenticationRequired(_) => {
            "libvirt wants a password, and the agent has none".to_owned()
        }
        OpenError::NoKeepAlive => "libvirt does not support keepalive".to_owned(),
        OpenError::Refused(error) => {
            format!("libvirt turned the agent away, error {}", error.code.0)
        }
        OpenError::Malformed(_) => UNREADABLE.to_owned(),
    };
    HypervisorError::Disconnected {
        sent: Sent::No,
        detail,
    }
}

fn ended(reason: &CloseReason) -> &'static str {
    match reason {
        CloseReason::Requested => "the agent closed the connection",
        CloseReason::PeerClosed => "libvirt closed the connection",
        CloseReason::PeerSilent { .. } => "libvirt went silent",
        CloseReason::Socket(_) => "the socket failed",
        CloseReason::Protocol(_) => "libvirt broke the protocol",
        CloseReason::Crashed => "the client of libvirt stopped",
    }
}

fn sent(delivery: Delivery) -> Sent {
    match delivery {
        Delivery::NotSent => Sent::No,
        Delivery::Unknown => Sent::Unknown,
    }
}

fn unreadable() -> HypervisorError {
    HypervisorError::Refused(UNREADABLE.to_owned())
}

fn before_the_request(error: HypervisorError) -> HypervisorError {
    with_the_request(Sent::No, error)
}

fn after_the_request(error: HypervisorError) -> HypervisorError {
    with_the_request(Sent::Unknown, error)
}

fn with_the_request(sent: Sent, error: HypervisorError) -> HypervisorError {
    match error {
        HypervisorError::Timeout(_) => HypervisorError::Timeout(sent),
        HypervisorError::Disconnected { detail, .. } => {
            HypervisorError::Disconnected { sent, detail }
        }
        settled => settled,
    }
}

fn expected(error: &Error, told: &HypervisorError) -> bool {
    matches!(told, HypervisorError::Missing | HypervisorError::WrongState)
        || matches!(
            error.code(),
            Some(
                ErrorCode::AGENT_UNRESPONSIVE
                    | ErrorCode::AGENT_UNSYNCED
                    | ErrorCode::AGENT_COMMAND_TIMEOUT
                    | ErrorCode::AGENT_COMMAND_FAILED
            )
        )
}

fn in_the_journal(error: &impl fmt::Display) -> String {
    let said: String = error.to_string().chars().take(JOURNAL_LIMIT).collect();
    said.escape_debug().to_string()
}
