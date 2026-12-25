use std::thread;
use std::time::Duration;

use keel_containers_engine::{TerminalReader, TerminalSize, TerminalWriter};
use keel_containers_rules::gate::{self, Operation};
use keel_containers_rules::kind::Kind;
use keel_containers_rules::names::{ContainerId, Shell};
use serde::{Deserialize, Serialize};

use crate::look::Look;
use crate::process::Process;
use crate::refused::Refused;
use crate::server::{CHANGING, READING, Server};

const PATIENCE: Duration = Duration::from_secs(5);
const LOOKS: u32 = 50;
const PAUSE: Duration = Duration::from_millis(100);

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
    pub reader: TerminalReader,
    pub writer: TerminalWriter,
    pub session: Session,
}

#[derive(Debug)]
pub struct Session {
    exec: String,
    container: String,
    shell: Process,
}

impl From<Size> for TerminalSize {
    fn from(size: Size) -> Self {
        Self {
            columns: size.columns,
            rows: size.rows,
        }
    }
}

impl Session {
    pub fn close(&self) -> Result<(), Refused> {
        Ok(self.shell.end(PATIENCE)?)
    }
}

impl Server {
    pub fn terminal(&self, request: &TerminalOpen) -> Result<OpenTerminal, Refused> {
        let held = self.hold()?;
        let look = &held.look;
        let container = look.expect(request.id.as_str())?;
        self.is_at_rest(look, container)?;
        match container.seen.verdict.kind {
            Kind::Foreign => self.before_start(look, container, Operation::Terminal)?,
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
        let sessions = look.client.exec(CHANGING);
        let exec = sessions.create(&id, request.shell.path(), request.size.into())?;
        let (reader, writer) = sessions.start(&exec, request.size.into())?.split();
        let shell = self.shell(look, &exec, &id)?;
        Ok(OpenTerminal {
            reader,
            writer,
            session: Session {
                exec,
                container: id,
                shell,
            },
        })
    }

    pub fn terminal_resize(&self, session: &Session, size: Size) -> Result<(), Refused> {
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
        Ok(sessions.resize(&session.exec, size.into())?)
    }

    fn shell(&self, look: &Look, exec: &str, container: &str) -> Result<Process, Refused> {
        for _ in 0..LOOKS {
            let state = look.client.exec(READING).inspect(exec)?;
            if state.container != container {
                return Err(Refused::new("containers.failed.no_shell"));
            }
            if let Some(code) = state.exit_code.filter(|_| !state.running) {
                return Err(Refused::new("containers.failed.no_shell").with("code", code));
            }
            if let Some(pid) = state.pid {
                let (base, owner) = (&self.paths.base, self.paths.owner);
                return Process::inside(base, owner, container, pid)?
                    .ok_or_else(|| Refused::new("containers.failed.no_shell"));
            }
            thread::sleep(PAUSE);
        }
        Err(Refused::new("containers.failed.no_shell"))
    }
}
