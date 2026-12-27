use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use keel_containers_engine::{Engine, Error as EngineError, Greeted, Info, Timeouts};

use crate::dir::descend;
use crate::error::Error;
use crate::host::Host;
use crate::refused::Refused;
use crate::server::READING;

const ENGINES: [&str; 2] = ["dockerd", "podman"];
const STAT_LIMIT: u64 = 4 << 10;
const STARTED: usize = 19;

static KNOWN: Mutex<BTreeMap<PathBuf, Reached>> = Mutex::new(BTreeMap::new());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Running {
    pid: u32,
    started: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct Reached {
    pub(crate) client: Engine,
    running: Option<Running>,
    info: Option<Info>,
}

impl Reached {
    pub(crate) fn through(
        greeted: Greeted,
        host: &Host,
        within: Timeouts,
    ) -> Result<Self, EngineError> {
        let running = Running::behind(&greeted, host).unwrap_or_else(|refused| {
            tracing::warn!(%refused, "the process of the engine is not known");
            None
        });
        let kept = known().get(greeted.socket()).cloned();
        if let Some(kept) = kept.filter(|kept| running.is_some() && kept.running == running) {
            return Ok(kept);
        }
        let reached = Self {
            client: greeted.agree(within)?,
            running,
            info: None,
        };
        reached.keep();
        Ok(reached)
    }

    pub(crate) fn info(&mut self) -> Result<Info, EngineError> {
        if let Some(info) = &self.info {
            return Ok(info.clone());
        }
        let info = self.client.info(READING)?;
        self.info = Some(info.clone());
        self.keep();
        Ok(info)
    }

    fn keep(&self) {
        if self.running.is_some() {
            known().insert(self.client.socket().to_owned(), self.clone());
        }
    }
}

impl Running {
    fn behind(greeted: &Greeted, host: &Host) -> Result<Option<Self>, Refused> {
        let Some(pid) = greeted.listener()? else {
            return Ok(None);
        };
        let folder = format!("/proc/{pid}");
        let dir = match descend(&host.base, Path::new(&folder), host.owner) {
            Ok(walk) => walk.dir,
            Err(Error::Missing { .. }) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let stat = dir.read_of_any_owner("stat", STAT_LIMIT)?;
        Ok(stat.and_then(|stat| Self::engine(pid, &String::from_utf8_lossy(&stat))))
    }

    fn engine(pid: u32, stat: &str) -> Option<Self> {
        let (head, rest) = stat.rsplit_once(')')?;
        let (_, program) = head.split_once('(')?;
        let started = rest.split_ascii_whitespace().nth(STARTED)?;
        let started = started.parse().ok()?;
        ENGINES.contains(&program).then_some(Self { pid, started })
    }
}

fn known() -> MutexGuard<'static, BTreeMap<PathBuf, Reached>> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_engine_that_listens_itself_is_known_by_the_time_it_was_started() {
        let numbers = "S 1 812 812 0 -1 4194560 9 0 0 0 5 6 0 0 20 0 14 0 90210 1 2";
        let found = |program: &str| Running::engine(812, &format!("812 ({program}) {numbers}"));
        for engine in ENGINES {
            let started = found(engine).map(|running| running.started);
            assert_eq!(started, Some(90_210), "{engine}");
        }
        for other in ["systemd", "podman) (x", "(podman)", ""] {
            assert_eq!(found(other), None, "{other}");
        }
        assert_eq!(Running::engine(812, "812 (podman) S 1 812"), None);
        assert_eq!(Running::engine(812, ""), None);
    }
}
