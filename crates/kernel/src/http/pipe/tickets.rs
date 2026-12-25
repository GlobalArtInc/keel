use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use chrono::Utc;
use keel_sdk::{ByteStream, KeelError};
use keel_types::{Id, PipeTicket};
use rand::TryRng;
use rand::rngs::SysRng;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::{PIPE_PATH, PipeOptions, Reason};
use crate::dispatcher::{Dispatcher, Passage, PipeClosed};
use crate::http::Readiness;
use crate::http::events::draining;

const TICKET_LEN: usize = 32;
const ERROR_LIMIT: &str = "keel.error.pipe_limit";
const ERROR_FULL: &str = "keel.error.pipe_full";
const ERROR_DRAINING: &str = "keel.error.pipe_draining";
const ERROR_ENTROPY: &str = "keel.error.pipe_entropy";

type TicketKey = [u8; 32];

#[derive(Default)]
struct State {
    held: HashMap<Id, usize>,
    parked: HashMap<TicketKey, Parked>,
}

pub(in crate::http) struct Pipes {
    state: Mutex<State>,
    options: PipeOptions,
    readiness: Arc<Readiness>,
    open: watch::Sender<usize>,
}

impl Pipes {
    pub(in crate::http) fn new(readiness: Arc<Readiness>, options: PipeOptions) -> Self {
        Self {
            state: Mutex::default(),
            options,
            readiness,
            open: watch::Sender::new(0),
        }
    }

    pub(super) fn reserve(self: &Arc<Self>, principal: Id) -> Result<Place, KeelError> {
        if self.readiness.is_draining() {
            return Err(KeelError::unavailable(ERROR_DRAINING));
        }
        let mut state = self.state();
        let held = state.held.get(&principal).copied().unwrap_or_default();
        if held >= self.options.per_principal {
            return Err(
                KeelError::limit_exceeded(ERROR_LIMIT).param("limit", self.options.per_principal)
            );
        }
        if *self.open.borrow() >= self.options.total {
            return Err(KeelError::unavailable(ERROR_FULL));
        }
        state.held.insert(principal, held + 1);
        self.open.send_modify(|open| *open += 1);
        Ok(Place {
            pipes: self.clone(),
            principal,
        })
    }

    pub(super) fn park(
        self: &Arc<Self>,
        stream: ByteStream,
        journey: Journey,
    ) -> Result<PipeTicket, KeelError> {
        let parked = Parked { stream, journey };
        let ticket = match issue() {
            Ok(ticket) => ticket,
            Err(error) => {
                parked.close();
                return Err(error);
            }
        };
        let keeper = Keeper {
            pipes: self.clone(),
            key: key_of(&ticket),
        };
        let deadline = tokio::time::Instant::now() + self.options.ticket_life;
        let expires_at = Utc::now() + self.options.ticket_life;
        let displaced = self.state().parked.insert(keeper.key, parked);
        drop(displaced);
        let mut drained = self.readiness.drained();
        tokio::spawn(async move {
            tokio::select! {
                () = tokio::time::sleep_until(deadline) => {}
                () = draining(&mut drained) => {}
            }
            drop(keeper);
        });
        Ok(PipeTicket {
            ticket,
            path: PIPE_PATH.to_owned(),
            expires_at,
        })
    }

    fn take(&self, key: &TicketKey) -> Option<Parked> {
        self.state().parked.remove(key)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(super) struct Place {
    pipes: Arc<Pipes>,
    principal: Id,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut state = self.pipes.state();
        if let Entry::Occupied(mut held) = state.held.entry(self.principal) {
            if *held.get() > 1 {
                *held.get_mut() -= 1;
            } else {
                held.remove();
            }
        }
        self.pipes.open.send_modify(|open| *open -= 1);
    }
}

pub(super) struct Journey {
    dispatcher: Arc<Dispatcher>,
    passage: Passage,
    started: Instant,
    sent: AtomicU64,
    received: AtomicU64,
    reason: Mutex<Reason>,
    _place: Place,
}

impl Journey {
    pub(super) fn new(dispatcher: Arc<Dispatcher>, passage: Passage, place: Place) -> Self {
        Self {
            dispatcher,
            passage,
            started: Instant::now(),
            sent: AtomicU64::new(0),
            received: AtomicU64::new(0),
            reason: Mutex::new(Reason::Unclaimed),
            _place: place,
        }
    }
}

impl Drop for Journey {
    fn drop(&mut self) {
        let reason = *self
            .reason
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        let closed = PipeClosed {
            reason: reason.word(),
            sent: *self.sent.get_mut(),
            received: *self.received.get_mut(),
            elapsed: self.started.elapsed(),
        };
        self.dispatcher.pipe_closed(&self.passage, closed);
    }
}

struct Parked {
    stream: ByteStream,
    journey: Journey,
}

impl Parked {
    fn close(self) {
        let Parked { stream, journey } = self;
        drop(stream);
        drop(journey);
    }
}

struct Keeper {
    pipes: Arc<Pipes>,
    key: TicketKey,
}

impl Drop for Keeper {
    fn drop(&mut self) {
        if let Some(parked) = self.pipes.take(&self.key) {
            parked.close();
        }
    }
}

fn issue() -> Result<String, KeelError> {
    let mut bytes = [0u8; TICKET_LEN];
    SysRng.try_fill_bytes(&mut bytes).map_err(|error| {
        KeelError::internal(ERROR_ENTROPY).source(std::io::Error::other(error.to_string()))
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn key_of(ticket: &str) -> TicketKey {
    Sha256::digest(ticket.as_bytes()).into()
}
