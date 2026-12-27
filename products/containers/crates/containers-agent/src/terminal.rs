use std::io::Write;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use keel_containers_engine::{Engine, Error as EngineError, TerminalSize, Timeouts};
use keel_containers_rules::gate::{self, Operation};
use keel_containers_rules::kind::Kind;
use keel_containers_rules::names::{ContainerId, Shell};
use serde::{Deserialize, Serialize};

use crate::look::Look;
use crate::process::Process;
use crate::refused::Refused;
use crate::server::{AT_ONCE, READING, Server};

const STARTING: Timeouts = Timeouts::new(Duration::from_secs(5), Duration::from_secs(10));
const PATIENCE: Duration = Duration::from_secs(5);
const PAUSE: Duration = Duration::from_millis(100);
const MOST_CELLS: u16 = 500;
const LEAVE: &[u8] = b"exit\n";
const KILLED: i64 = 137;
const SETTLED: Duration = Duration::from_secs(2);
const LATE: &str = "containers.failed.shell_late";
const NO_SHELL: &str = "containers.failed.no_shell";

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalOpen {
    pub id: ContainerId,
    pub shell: Shell,
    pub size: Size,
}

pub struct OpenTerminal {
    pub said: Vec<u8>,
    pub stream: UnixStream,
    pub session: Session,
}

#[derive(Debug)]
pub struct Session {
    exec: String,
    container: String,
    started: String,
    shell: Process,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalEnd {
    Exited(i32),
    Stopped,
    Lost,
}

impl Size {
    fn checked(self) -> Result<TerminalSize, Refused> {
        let Self { columns, rows } = self;
        let may_be = 1..=MOST_CELLS;
        if may_be.contains(&columns) && may_be.contains(&rows) {
            Ok(TerminalSize { columns, rows })
        } else {
            Err(Refused::new("containers.failed.terminal_size").with("most", MOST_CELLS))
        }
    }
}

impl Session {
    pub fn container(&self) -> &str {
        &self.container
    }

    pub fn close(&self) -> Result<(), Refused> {
        Ok(self.shell.end(PATIENCE)?)
    }

    fn end(&self, engine: &Engine) -> Result<TerminalEnd, Refused> {
        let started = Instant::now();
        loop {
            let shell = engine.exec(AT_ONCE).inspect(&self.exec);
            if !self.is_container_up(engine)? {
                return Ok(TerminalEnd::Stopped);
            }
            let code = match shell {
                Ok(state) => state.exit_code,
                Err(EngineError::NotFound { .. }) => return Ok(TerminalEnd::Lost),
                Err(error) => return Err(error.into()),
            };
            if let Some(end) = judged(code, started.elapsed()) {
                return Ok(end);
            }
            thread::sleep(PAUSE);
        }
    }

    fn is_container_up(&self, engine: &Engine) -> Result<bool, Refused> {
        let state = match engine.containers(AT_ONCE).inspect(&self.container) {
            Ok(found) => found.typed.state,
            Err(EngineError::NotFound { .. }) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let is_up = (state.running || state.paused) && !state.restarting;
        Ok(is_up && state.started_at == self.started)
    }
}

fn judged(code: Option<i64>, waited: Duration) -> Option<TerminalEnd> {
    match code {
        Some(KILLED) if waited < SETTLED => None,
        None if waited < PATIENCE => None,
        Some(code) => Some(i32::try_from(code).map_or(TerminalEnd::Lost, TerminalEnd::Exited)),
        None => Some(TerminalEnd::Lost),
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Err(refused) = self.close() {
            tracing::warn!(container = self.container, %refused, "a shell is left in a container");
        }
    }
}

impl Server {
    pub fn terminal(&self, request: &TerminalOpen) -> Result<OpenTerminal, Refused> {
        let size = request.size.checked()?;
        let held = self.hold()?;
        let look = &held.look;
        let container = look.expect(request.id.as_str())?;
        self.is_at_rest(look, container)?;
        match container.seen.verdict.kind {
            Kind::Foreign => self.before_start(&held, container, Operation::Terminal)?,
            Kind::Own | Kind::Violator => gate::allowed(
                Operation::Terminal,
                &container.seen,
                &look.taint,
                &look.facts.bounds,
            )?,
        }
        if !container.is_running() {
            return Err(Refused::new("containers.failed.not_running"));
        }
        self.store
            .touched()
            .add(&held.guard, &container.seen.uses)?;
        let id = container.seen.id.clone();
        let started = container.inspect.typed.state.started_at.clone();
        let sessions = look.client.exec(STARTING);
        let exec = sessions.create(&id, request.shell.path(), size)?;
        let mut terminal = sessions.start(&exec, size)?;
        let shell = self.shell(look, &exec, &id).inspect_err(|refused| {
            if refused.key() != NO_SHELL
                && let Err(error) = terminal.write_all(LEAVE)
            {
                tracing::warn!(container = id, %error, "a shell is left in a container");
            }
        })?;
        let (said, stream) = terminal.into_parts();
        Ok(OpenTerminal {
            said,
            stream,
            session: Session {
                exec,
                container: id,
                started,
                shell,
            },
        })
    }

    pub fn terminal_end(&self, session: &Session) -> TerminalEnd {
        let told = self
            .connect_at_once()
            .and_then(|engine| session.end(&engine));
        told.unwrap_or_else(|refused| {
            let container = session.container();
            tracing::warn!(container, %refused, "the end of a shell is not known");
            TerminalEnd::Lost
        })
    }

    pub fn terminal_resize(&self, session: &Session, size: Size) -> Result<(), Refused> {
        let size = size.checked()?;
        let look = self.look()?;
        let container = look.expect(&session.container)?;
        gate::allowed(
            Operation::TerminalResize {
                same_connection: true,
            },
            &container.seen,
            &look.taint,
            &look.facts.bounds,
        )?;
        let sessions = look.client.exec(READING);
        Ok(sessions.resize(&session.exec, size)?)
    }

    fn shell(&self, look: &Look, exec: &str, container: &str) -> Result<Process, Refused> {
        let started = Instant::now();
        while started.elapsed() < PATIENCE {
            let state = look.client.exec(AT_ONCE).inspect(exec)?;
            if state.container != container {
                break;
            }
            if let Some(code) = state.exit_code.filter(|_| !state.running) {
                return Err(Refused::new(NO_SHELL).with("code", code));
            }
            if let Some(pid) = state.pid {
                let (base, owner) = (&self.paths.base, self.paths.owner);
                return Process::inside(base, owner, container, pid)?
                    .ok_or_else(|| Refused::new(LATE));
            }
            thread::sleep(PAUSE);
        }
        Err(Refused::new(LATE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kill_waits_for_the_stop_of_the_container_and_no_code_for_the_engine() {
        let soon = Duration::ZERO;
        for (code, waited, end) in [
            (Some(0), soon, Some(TerminalEnd::Exited(0))),
            (Some(KILLED), soon, None),
            (Some(KILLED), SETTLED, Some(TerminalEnd::Exited(137))),
            (Some(i64::MAX), soon, Some(TerminalEnd::Lost)),
            (None, SETTLED, None),
            (None, PATIENCE, Some(TerminalEnd::Lost)),
        ] {
            assert_eq!(judged(code, waited), end, "{code:?} after {waited:?}");
        }
    }
}
