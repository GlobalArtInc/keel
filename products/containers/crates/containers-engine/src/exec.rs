use serde::{Deserialize, Deserializer};
use serde_json::json;

use crate::containers::CONTAINER;
use crate::decode::or_default;
use crate::engine::{ApiVersion, Engine, Kind};
use crate::error::Error;
use crate::http::{ANSWER_LIMIT, Request};
use crate::path::{Path, printable};
use crate::terminal::Terminal;
use crate::wire::{Patience, Timeouts};

const SESSION: &str = "the number of the terminal";
const SHELL: &str = "the shell";
const DETACH_KEYS: &str = "ctrl-^,ctrl-@,ctrl-^,ctrl-@,ctrl-_,ctrl-@,ctrl-^,ctrl-_";
const SIZED_START: ApiVersion = ApiVersion::new(1, 42);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalSize {
    pub columns: u16,
    pub rows: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ExecState {
    #[serde(rename = "Running")]
    pub running: bool,
    #[serde(rename = "ExitCode")]
    pub exit_code: Option<i64>,
    #[serde(rename = "ContainerID", default, deserialize_with = "or_default")]
    pub container: String,
    #[serde(rename = "Pid", default, deserialize_with = "process")]
    pub pid: Option<u32>,
}

fn process<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    let pid: i64 = or_default(deserializer)?;
    Ok(i32::try_from(pid)
        .ok()
        .filter(|pid| *pid > 1)
        .map(i32::unsigned_abs))
}

pub struct Exec<'a> {
    engine: &'a Engine,
    within: Timeouts,
}

impl<'a> Exec<'a> {
    pub(crate) fn new(engine: &'a Engine, within: Timeouts) -> Self {
        Self { engine, within }
    }

    pub fn create(
        &self,
        container: &str,
        shell: &str,
        size: TerminalSize,
    ) -> Result<String, Error> {
        #[derive(Deserialize)]
        struct Said {
            #[serde(rename = "Id")]
            id: String,
        }
        if shell.is_empty() {
            return Err(Error::Invalid(SHELL));
        }
        printable(SHELL, shell)?;
        let path = self
            .engine
            .path()
            .fixed("containers")
            .name(CONTAINER, container)?
            .fixed("exec");
        let body = json!({
            "AttachStdin": true,
            "AttachStdout": true,
            "AttachStderr": true,
            "Tty": true,
            "DetachKeys": DETACH_KEYS,
            "ConsoleSize": [size.rows, size.columns],
            "Cmd": [shell],
        });
        let answer = self
            .engine
            .ask(&Request::post(path).with(&body), self.within)?;
        let said: Said = answer.body.json(ANSWER_LIMIT)?;
        Ok(said.id)
    }

    pub fn start(&self, id: &str, size: TerminalSize) -> Result<Terminal, Error> {
        let body = json!({
            "Detach": false,
            "Tty": true,
            "ConsoleSize": [size.rows, size.columns],
            "h": size.rows,
            "w": size.columns,
        });
        let request = Request {
            upgrade: true,
            ..Request::post(self.of(id)?.fixed("start")).with(&body)
        };
        let answer = self
            .engine
            .listen(&request, Patience::Silence, self.within)?;
        let terminal = Terminal::new(answer.body.into_raw()?, self.within.write)?;
        if self.engine.kind() == Kind::Docker && self.engine.api() < SIZED_START {
            self.resize(id, size).ok();
        }
        Ok(terminal)
    }

    pub fn resize(&self, id: &str, size: TerminalSize) -> Result<(), Error> {
        let path = self
            .of(id)?
            .fixed("resize")
            .query("h", &size.rows.to_string())?
            .query("w", &size.columns.to_string())?;
        self.engine.ask(&Request::post(path), self.within).map(drop)
    }

    pub fn inspect(&self, id: &str) -> Result<ExecState, Error> {
        let path = self.of(id)?.fixed("json");
        let state: ExecState = self.engine.read(path, self.within)?;
        Ok(ExecState {
            exit_code: state.exit_code.filter(|_| !state.running),
            pid: state.pid.filter(|_| state.running),
            ..state
        })
    }

    fn of(&self, id: &str) -> Result<Path, Error> {
        self.engine.path().fixed("exec").name(SESSION, id)
    }
}
