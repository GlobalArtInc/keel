use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use chrono::Utc;
use keel_sdk::{ByteStream, KeelError};
use keel_types::{Id, Level, PipeTicket, Principal, Via};
use rand::TryRng;
use rand::rngs::SysRng;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::{ERROR_DRAINING, PIPE_PATH, PipeOptions, Reason};
use crate::dispatcher::{Dispatcher, Passage, PipeClosed};
use crate::http::events::{SessionKey, draining, session_key};
use crate::http::{Readiness, auth};

const TICKET_LEN: usize = 32;
const WARN_EVERY: Duration = Duration::from_secs(60);
const ERROR_LIMIT: &str = "keel.error.pipe_limit";
const ERROR_FULL: &str = "keel.error.pipe_full";
const ERROR_ENTROPY: &str = "keel.error.pipe_entropy";

type TicketKey = [u8; 32];

#[derive(Default)]
struct State {
    held: HashMap<Id, usize>,
    parked: HashMap<TicketKey, Parked>,
    warned: Option<Instant>,
}

impl State {
    fn may_warn(&mut self) -> bool {
        let now = Instant::now();
        if self
            .warned
            .is_some_and(|warned| now.duration_since(warned) < WARN_EVERY)
        {
            return false;
        }
        self.warned = Some(now);
        true
    }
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

    pub(super) fn reserve(self: &Arc<Self>, principal: &Principal) -> Result<Place, KeelError> {
        if self.readiness.is_draining() {
            return Err(KeelError::unavailable(ERROR_DRAINING));
        }
        let person = person(principal);
        let mut state = self.state();
        let held = state.held.get(&person).copied().unwrap_or_default();
        if held >= self.options.per_principal {
            return Err(
                KeelError::limit_exceeded(ERROR_LIMIT).param("limit", self.options.per_principal)
            );
        }
        let open = *self.open.borrow();
        if open >= self.room(principal.level) {
            let warn = state.may_warn();
            drop(state);
            if warn {
                tracing::warn!(
                    principal = %principal.id,
                    open,
                    total = self.options.total,
                    reserved = self.options.reserved,
                    "a byte stream was refused for want of room"
                );
            }
            return Err(KeelError::unavailable(ERROR_FULL));
        }
        state.held.insert(person, held + 1);
        self.open.send_modify(|open| *open += 1);
        Ok(Place {
            pipes: self.clone(),
            person,
        })
    }

    fn room(&self, level: Level) -> usize {
        if level >= Level::Admin {
            self.options.total
        } else {
            self.options.total.saturating_sub(self.options.reserved)
        }
    }

    pub(super) fn park(
        self: &Arc<Self>,
        stream: ByteStream,
        journey: Journey,
        holder: Holder,
    ) -> Result<PipeTicket, KeelError> {
        let deadline = tokio::time::Instant::now() + self.options.ticket_life;
        let expires_at = Utc::now() + self.options.ticket_life;
        let parked = Parked {
            stream,
            journey,
            holder,
            deadline,
        };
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

    pub(super) fn claim(&self, ticket: &str) -> Option<Parked> {
        let key = key_of(ticket);
        let parked = match self.state().parked.entry(key) {
            Entry::Occupied(parked) if tokio::time::Instant::now() < parked.get().deadline => {
                parked.remove()
            }
            Entry::Occupied(_) | Entry::Vacant(_) => return None,
        };
        parked.journey.ends(Reason::Failed);
        Some(parked)
    }

    pub(in crate::http) fn stopping(&self) {
        self.readiness.draining();
    }

    pub(in crate::http) async fn emptied(&self, deadline: tokio::time::Instant) {
        let mut open = self.open.subscribe();
        let empty = tokio::time::timeout_at(deadline, open.wait_for(|open| *open == 0));
        if empty.await.is_err() {
            tracing::warn!(
                open = *self.open.borrow(),
                "the server stops before its byte streams have closed"
            );
        }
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
    person: Id,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut state = self.pipes.state();
        if let Entry::Occupied(mut held) = state.held.entry(self.person) {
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

    pub(super) fn passage(&self) -> &Passage {
        &self.passage
    }

    pub(super) fn ends(&self, reason: Reason) {
        *self.reason.lock().unwrap_or_else(PoisonError::into_inner) = reason;
    }

    pub(super) fn sent(&self, bytes: usize) {
        self.sent.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub(super) fn received(&self, bytes: usize) {
        self.received.fetch_add(bytes as u64, Ordering::Relaxed);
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

#[derive(PartialEq, Eq)]
pub(super) struct Holder {
    key: SessionKey,
    on_behalf: Option<String>,
    principal: Id,
    level: Level,
}

impl Holder {
    pub(super) fn of(headers: &HeaderMap, principal: &Principal) -> Option<Self> {
        let credential = auth::credential(headers)?;
        Some(Self {
            key: session_key(&credential),
            on_behalf: auth::on_behalf(headers),
            principal: principal.id,
            level: principal.level,
        })
    }
}

pub(super) struct Parked {
    pub(super) stream: ByteStream,
    pub(super) journey: Journey,
    pub(super) holder: Holder,
    deadline: tokio::time::Instant,
}

impl Parked {
    pub(super) fn close(self) {
        let Parked {
            stream, journey, ..
        } = self;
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

fn person(principal: &Principal) -> Id {
    principal
        .actor
        .as_deref()
        .filter(|actor| matches!(actor.via, Via::Su))
        .map_or(principal.id, |actor| actor.id)
}

fn issue() -> Result<String, KeelError> {
    let mut bytes = [0u8; TICKET_LEN];
    SysRng.try_fill_bytes(&mut bytes).map_err(|error| {
        KeelError::internal(ERROR_ENTROPY).source(std::io::Error::other(error.to_string()))
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(super) fn is_ticket(offer: &str) -> bool {
    offer.len() == TICKET_LEN * 2 && offer.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn key_of(ticket: &str) -> TicketKey {
    Sha256::digest(ticket.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;
    use axum::http::header::AUTHORIZATION;
    use sea_orm::DatabaseConnection;

    use super::*;
    use crate::loader::Composition;

    #[test]
    fn a_ticket_out_of_time_claims_nothing_before_its_keeper_wakes_and_stays_unclaimed() {
        let frozen = Composition::new()
            .resolve()
            .expect("nothing to resolve")
            .init()
            .expect("nothing to register")
            .freeze()
            .expect("the registries freeze");
        let registry = frozen.registry().clone();
        let dispatcher = Dispatcher::new(registry, DatabaseConnection::Disconnected);
        let dispatcher = Arc::new(dispatcher.expect("a dispatcher"));
        let pipes = Arc::new(Pipes::new(Readiness::new(), PipeOptions::default()));
        let principal = auth::guest("en");
        let bearer = HeaderValue::from_static("Bearer probe");
        let headers = HeaderMap::from_iter([(AUTHORIZATION, bearer)]);
        let now = tokio::time::Instant::now();
        for (ticket, deadline) in [("late", now), ("early", now + Duration::from_secs(30))] {
            let place = pipes.reserve(&principal).expect("a place");
            let passage = Passage::probe(principal.clone());
            let parked = Parked {
                stream: ByteStream::new(tokio::io::empty()),
                journey: Journey::new(dispatcher.clone(), passage, place),
                holder: Holder::of(&headers, &principal).expect("a holder"),
                deadline,
            };
            pipes.state().parked.insert(key_of(ticket), parked);
        }

        assert!(pipes.claim("late").is_none());
        let late = pipes.take(&key_of("late")).expect("left to its keeper");
        assert_eq!(*late.journey.reason.lock().unwrap(), Reason::Unclaimed);
        let early = pipes.claim("early").expect("a ticket in time");
        assert_eq!(*early.journey.reason.lock().unwrap(), Reason::Failed);
        assert!(pipes.claim("early").is_none());
    }

    #[test]
    fn who_entered_other_sessions_has_the_places_of_one_and_each_client_of_a_neighbour_its_own() {
        let options = PipeOptions {
            per_principal: 1,
            ..PipeOptions::default()
        };
        let pipes = Arc::new(Pipes::new(Readiness::new(), options));
        let someone = || Principal {
            id: Id::generate(),
            ..auth::guest("en")
        };
        let (admin, first, second) = (someone(), someone(), someone());
        let through = |via: Via, principal: &Principal| Principal {
            actor: Some(Box::new(Principal {
                via,
                ..admin.clone()
            })),
            ..principal.clone()
        };
        let entered = |principal: &Principal| through(Via::Su, principal);
        let place = pipes.reserve(&entered(&first)).expect("a place");
        for over in [entered(&second), admin.clone()] {
            let refused = pipes.reserve(&over).err().expect("no second place");
            assert_eq!(refused.key(), ERROR_LIMIT);
        }
        assert!(pipes.reserve(&first).is_ok(), "the user keeps their own");
        drop(place);
        assert!(pipes.reserve(&entered(&second)).is_ok());

        let link = Id::generate();
        let asked = |principal: &Principal| through(Via::Peer(link), principal);
        let place = pipes.reserve(&asked(&first)).expect("a place");
        assert!(pipes.reserve(&asked(&second)).is_ok(), "another client");
        let refused = pipes.reserve(&asked(&first)).err();
        assert_eq!(refused.expect("no second place").key(), ERROR_LIMIT);
        drop(place);
        assert!(pipes.reserve(&asked(&first)).is_ok());
    }
}
