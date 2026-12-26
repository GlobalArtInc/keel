use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use futures::future::{AbortHandle, AbortRegistration, Abortable, Aborted};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tracing::Instrument;

pub(super) const PLACE_WAIT: Duration = Duration::from_secs(10);

const AT_ONCE: usize = 128;
const GUESTS_AT_ONCE: usize = 32;
const CUT_WAIT: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Errand {
    Outside,
    Reach,
    Inside,
    Hooks,
}

pub(super) struct Flights {
    board: watch::Sender<Board>,
    writes: Arc<Semaphore>,
    guests: Arc<Semaphore>,
    reaches: Arc<Semaphore>,
}

pub(super) struct Place {
    _taken: OwnedSemaphorePermit,
    _guest: Option<OwnedSemaphorePermit>,
}

#[derive(Default)]
struct Board {
    next: u64,
    closed: bool,
    flights: BTreeMap<u64, Flight>,
}

#[derive(Clone)]
struct Flight {
    errand: Errand,
    function: String,
    request_id: String,
    abort: AbortHandle,
}

struct Ticket {
    board: watch::Sender<Board>,
    id: u64,
}

impl Flights {
    pub(super) fn new() -> Self {
        Self {
            board: watch::Sender::new(Board::default()),
            writes: Arc::new(Semaphore::new(AT_ONCE)),
            guests: Arc::new(Semaphore::new(GUESTS_AT_ONCE)),
            reaches: Arc::new(Semaphore::new(AT_ONCE)),
        }
    }

    pub(super) async fn write_place(&self, guest: bool, wait: Duration) -> Option<Place> {
        let entered = async {
            let guest = if guest {
                Some(self.guests.clone().acquire_owned().await.ok()?)
            } else {
                None
            };
            let taken = self.writes.clone().acquire_owned().await.ok()?;
            Some(Place {
                _taken: taken,
                _guest: guest,
            })
        };
        timeout(wait, entered).await.ok().flatten()
    }

    pub(super) fn free_write_place(&self, guest: bool) -> Option<Place> {
        let guest = if guest {
            Some(self.guests.clone().try_acquire_owned().ok()?)
        } else {
            None
        };
        let taken = self.writes.clone().try_acquire_owned().ok()?;
        Some(Place {
            _taken: taken,
            _guest: guest,
        })
    }

    pub(super) fn free_reach_place(&self) -> Option<Place> {
        let taken = self.reaches.clone().try_acquire_owned().ok()?;
        Some(Place {
            _taken: taken,
            _guest: None,
        })
    }

    pub(super) fn spawn<F>(
        &self,
        errand: Errand,
        function: &str,
        request_id: &str,
        work: F,
    ) -> Option<JoinHandle<Result<F::Output, Aborted>>>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let (ticket, registration) = self.enter(errand, function, request_id)?;
        let flight = async move {
            let outcome = Abortable::new(work, registration).await;
            drop(ticket);
            outcome
        };
        Some(tokio::spawn(flight.in_current_span()))
    }

    fn enter(
        &self,
        errand: Errand,
        function: &str,
        request_id: &str,
    ) -> Option<(Ticket, AbortRegistration)> {
        let (abort, registration) = AbortHandle::new_pair();
        let flight = Flight {
            errand,
            function: function.to_owned(),
            request_id: request_id.to_owned(),
            abort,
        };
        let mut entered = None;
        self.board.send_if_modified(|board| {
            if board.closed {
                return false;
            }
            let id = board.next;
            board.next += 1;
            board.flights.insert(id, flight);
            entered = Some(id);
            true
        });
        let ticket = Ticket {
            board: self.board.clone(),
            id: entered?,
        };
        Some((ticket, registration))
    }

    pub(super) async fn drain(&self, grace: Duration) {
        let awaited = |errand: Errand| errand != Errand::Inside;
        if !self.landed(grace.saturating_sub(CUT_WAIT), awaited).await {
            self.cut(|errand| errand == Errand::Outside).await;
        }
    }

    pub(super) async fn close(&self, grace: Duration) {
        self.landed(grace.saturating_sub(CUT_WAIT), |_| true).await;
        self.board.send_modify(|board| board.closed = true);
        self.cut(|_| true).await;
    }

    async fn landed(&self, grace: Duration, awaited: fn(Errand) -> bool) -> bool {
        let mut board = self.board.subscribe();
        let landed = async {
            board
                .wait_for(|board| board.of(awaited).next().is_none())
                .await
                .is_ok()
        };
        timeout(grace, landed).await.unwrap_or(false)
    }

    async fn cut(&self, picked: fn(Errand) -> bool) {
        let left: Vec<Flight> = self.board.borrow().of(picked).cloned().collect();
        if left.is_empty() {
            return;
        }
        for flight in &left {
            tracing::warn!(
                function = flight.function,
                request_id = flight.request_id,
                errand = ?flight.errand,
                "still running after the grace of the stop; it is cut and what it had not committed is rolled back"
            );
            flight.abort.abort();
        }
        self.landed(CUT_WAIT, picked).await;
    }
}

impl Board {
    fn of(&self, picked: fn(Errand) -> bool) -> impl Iterator<Item = &Flight> {
        self.flights
            .values()
            .filter(move |flight| picked(flight.errand))
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.board.send_modify(|board| {
            board.flights.remove(&self.id);
        });
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use futures::poll;
    use tokio::sync::oneshot;

    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    #[tokio::test]
    async fn a_write_waits_for_a_free_place_no_longer_than_its_limit() {
        let flights = Flights::new();
        let mut taken = Vec::new();
        for _ in 0..AT_ONCE {
            taken.push(flights.write_place(false, LONG).await.expect("a place"));
        }
        assert!(flights.free_write_place(false).is_none());
        assert!(flights.write_place(false, Duration::ZERO).await.is_none());
        let mut waiting = Box::pin(flights.write_place(false, LONG));
        assert!(poll!(&mut waiting).is_pending());
        taken.pop();
        assert!(waiting.await.is_some());
    }

    #[tokio::test]
    async fn guests_hold_no_more_than_their_part_of_the_places() {
        let flights = Flights::new();
        let mut guests = Vec::new();
        for _ in 0..GUESTS_AT_ONCE {
            guests.push(flights.write_place(true, LONG).await.expect("a place"));
        }
        assert!(flights.free_write_place(true).is_none());
        assert!(flights.write_place(true, Duration::ZERO).await.is_none());
        assert!(flights.free_write_place(false).is_some());
    }

    #[tokio::test]
    async fn a_drain_waits_for_everything_but_the_calls_of_jobs() {
        let flights = Flights::new();
        let _nested = flights.spawn(Errand::Inside, "t.inside", "req-1", pending::<()>());
        let (answer, question) = oneshot::channel::<()>();
        let _reach = flights.spawn(Errand::Reach, "t.reach", "req-2", question);
        let mut drain = Box::pin(flights.drain(LONG));
        assert!(poll!(&mut drain).is_pending());
        answer.send(()).expect("the call waits");
        drain.await;
    }

    #[tokio::test]
    async fn a_drain_cuts_only_the_writes_from_outside_and_a_close_ends_the_rest() {
        let flights = Flights::new();
        let [inside, reach, outside] = [Errand::Inside, Errand::Reach, Errand::Outside]
            .map(|errand| flights.spawn(errand, "t.held", "req-1", pending::<()>()))
            .map(|flight| flight.expect("the board is open"));
        flights.drain(Duration::ZERO).await;
        assert_eq!(outside.await.expect("the task ends"), Err(Aborted));
        assert!(!inside.is_finished() && !reach.is_finished());

        flights.close(Duration::ZERO).await;
        assert_eq!(inside.await.expect("the task ends"), Err(Aborted));
        assert_eq!(reach.await.expect("the task ends"), Err(Aborted));
        let late = flights.spawn(Errand::Hooks, "t.late", "req-2", async {});
        assert!(late.is_none());
    }
}
