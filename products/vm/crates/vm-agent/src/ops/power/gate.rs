use std::cell::Cell;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keel::prelude::AgentOpError;

use crate::errors::BUSY;
use crate::policy::StartPolicy;

#[derive(Clone, Default)]
pub struct StartGate(Arc<Mutex<Places>>);

#[derive(Default)]
struct Places {
    starting: usize,
    resting: Vec<Instant>,
}

pub(super) struct Place<'a> {
    gate: &'a StartGate,
    pause: Duration,
    used: Cell<bool>,
}

impl StartGate {
    pub(super) fn enter(&self, starts: StartPolicy) -> Result<Place<'_>, AgentOpError> {
        let now = Instant::now();
        let mut places = self.places();
        places.resting.retain(|until| *until > now);
        let taken = places.starting + places.resting.len();
        if usize::try_from(starts.at_once).is_ok_and(|most| taken >= most) {
            return Err(AgentOpError::new(
                BUSY,
                format!(
                    "{taken} machines of the node are starting, and the policy lets {} start at once",
                    starts.at_once
                ),
            ));
        }
        places.starting += 1;
        Ok(Place {
            gate: self,
            pause: Duration::from_secs(starts.pause_seconds),
            used: Cell::new(false),
        })
    }

    fn places(&self) -> MutexGuard<'_, Places> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Place<'_> {
    pub(super) fn used(&self) {
        self.used.set(true);
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut places = self.gate.places();
        places.starting -= 1;
        if self.used.get() {
            places.resting.push(Instant::now() + self.pause);
        }
    }
}
