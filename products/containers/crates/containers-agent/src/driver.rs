use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use keel_containers_rules::names::OperationId;

use crate::containers::Number;
use crate::keeper::{AGAIN, Clock, MANY_FALLS, PASS, Problem, is_rising, pause_after};
use crate::refused::Refused;
use crate::server::Server;
use crate::steps::Progress;

const STEPS_AT_ONCE: usize = 20;

#[derive(Debug, Default)]
pub(crate) struct Told {
    may_drive: AtomicBool,
    stuck: Mutex<Vec<Problem>>,
}

struct Trouble {
    failures: usize,
    after: Duration,
    problem: Problem,
}

pub struct Driver {
    server: Arc<Server>,
    clock: Clock,
    told: Arc<Told>,
    troubles: BTreeMap<OperationId, Trouble>,
}

impl Told {
    pub(crate) fn may_drive(&self) {
        self.may_drive.store(true, Ordering::SeqCst);
    }

    pub(crate) fn stuck(&self) -> Vec<Problem> {
        let stuck = self.stuck.lock().unwrap_or_else(PoisonError::into_inner);
        stuck.clone()
    }
}

impl fmt::Debug for Driver {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Driver")
            .field("told", &self.told)
            .finish_non_exhaustive()
    }
}

impl Driver {
    pub(crate) fn new(server: Arc<Server>, clock: Clock, told: Arc<Told>) -> Self {
        Self {
            server,
            clock,
            told,
            troubles: BTreeMap::new(),
        }
    }

    pub fn round(&mut self) -> Duration {
        if !self.told.may_drive.load(Ordering::SeqCst) {
            return AGAIN;
        }
        let unfinished = match self.server.unfinished_changes() {
            Ok(unfinished) => unfinished,
            Err(refused) => {
                tracing::error!(%refused, "the unfinished changes are not read");
                return PASS;
            }
        };
        self.troubles.retain(|op, _| unfinished.contains(op));
        if unfinished.is_empty() {
            self.tell();
            return PASS;
        }
        let next = match self.may_go_on() {
            Ok(false) => AGAIN,
            Ok(true) => unfinished
                .iter()
                .map(|op| self.go_on_with(op))
                .min()
                .unwrap_or(PASS),
            Err(refused) => {
                if is_rising(&refused, (self.clock)().passed) {
                    tracing::info!(%refused, "the unfinished changes wait, the engine is still coming up");
                } else {
                    tracing::warn!(%refused, "the unfinished changes wait");
                }
                AGAIN
            }
        };
        self.tell();
        next
    }

    fn may_go_on(&self) -> Result<bool, Refused> {
        self.server.engine_is_on()?;
        let engine = self.server.wanted()?;
        Ok(!self.server.is_going_down(engine)?)
    }

    fn go_on_with(&mut self, op: &OperationId) -> Duration {
        let now = (self.clock)().passed;
        if let Some(trouble) = self.troubles.get(op)
            && trouble.after > now
            && !self.server.waits_for_its_new_one(op)
        {
            return trouble.after.saturating_sub(now).min(AGAIN);
        }
        for _ in 0..STEPS_AT_ONCE {
            match self.server.advance_unled(op, (self.clock)().wall) {
                Ok(None) => return AGAIN,
                Ok(Some(Progress::Going { .. })) => {}
                Ok(Some(Progress::Waiting { .. })) => {
                    self.troubles.remove(op);
                    return AGAIN;
                }
                Ok(Some(Progress::Finished(outcome))) => {
                    tracing::info!(%op, ?outcome, "a change is brought to its end");
                    self.troubles.remove(op);
                    return PASS;
                }
                Err(refused) => return self.failed(op, &refused),
            }
        }
        AGAIN
    }

    fn failed(&mut self, op: &OperationId, refused: &Refused) -> Duration {
        tracing::error!(%op, %refused, "a change does not go on");
        let earlier = self.troubles.get(op).map_or(0, |trouble| trouble.failures);
        let failures = earlier + 1;
        let pause = pause_after(failures);
        let trouble = Trouble {
            failures,
            after: (self.clock)().passed + pause,
            problem: Problem {
                container: self.container_of(op),
                failure: refused.failure(),
            },
        };
        self.troubles.insert(op.clone(), trouble);
        pause
    }

    fn container_of(&self, op: &OperationId) -> Option<Number> {
        match self.server.store.operations().get(op) {
            Ok(operation) => operation?.container,
            Err(error) => {
                tracing::error!(%op, %error, "the container of a change is not known");
                None
            }
        }
    }

    fn tell(&self) {
        let stuck = self.troubles.values();
        let stuck = stuck.filter(|trouble| trouble.failures >= MANY_FALLS);
        let stuck = stuck.map(|trouble| trouble.problem.clone()).collect();
        *self
            .told
            .stuck
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = stuck;
    }
}
