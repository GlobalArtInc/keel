use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use futures::future::{AbortHandle, AbortRegistration, Abortable, Aborted};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tracing::Instrument;

const AT_ONCE: usize = 128;
const CUT_WAIT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Errand {
    Outside,
    Reach,
    Inside,
    Hooks,
}

pub(super) struct Flights {
    board: watch::Sender<Board>,
    slots: Arc<Semaphore>,
    spares: Arc<Semaphore>,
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
            slots: Arc::new(Semaphore::new(AT_ONCE)),
            spares: Arc::new(Semaphore::new(AT_ONCE)),
        }
    }

    pub(super) async fn slot(&self, errand: Errand) -> Option<OwnedSemaphorePermit> {
        let slots = self.slots.clone();
        match errand {
            Errand::Outside => slots.acquire_owned().await.ok(),
            Errand::Reach | Errand::Inside | Errand::Hooks => slots.try_acquire_owned().ok(),
        }
    }

    pub(super) fn spare(&self) -> Option<OwnedSemaphorePermit> {
        self.spares.clone().try_acquire_owned().ok()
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
        let awaited = |errand: Errand| matches!(errand, Errand::Outside | Errand::Hooks);
        if !self.landed(grace, awaited).await {
            self.cut(|errand| errand == Errand::Outside).await;
        }
    }

    pub(super) async fn close(&self, grace: Duration) {
        self.landed(grace, |_| true).await;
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
    use futures::poll;
    use tokio::sync::oneshot;

    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    #[tokio::test]
    async fn a_call_from_outside_waits_for_a_free_slot_and_one_from_inside_never_does() {
        let flights = Flights::new();
        let mut taken = Vec::new();
        for _ in 0..AT_ONCE {
            taken.push(flights.slot(Errand::Outside).await.expect("a slot"));
        }
        assert!(flights.slot(Errand::Inside).await.is_none());
        let mut waiting = Box::pin(flights.slot(Errand::Outside));
        assert!(poll!(&mut waiting).is_pending());
        taken.pop();
        assert!(waiting.await.is_some());
        assert!(flights.slot(Errand::Inside).await.is_some());
    }

    #[tokio::test]
    async fn a_drain_leaves_jobs_and_reads_to_the_stop_of_the_modules_and_a_close_ends_them() {
        let flights = Flights::new();
        let (_held, inside) = oneshot::channel::<()>();
        let nested = flights
            .spawn(Errand::Inside, "t.inside", "req-1", inside)
            .expect("the board is open");
        let (_open, question) = oneshot::channel::<()>();
        let reach = flights
            .spawn(Errand::Reach, "t.reach", "req-4", question)
            .expect("the board is open");
        let (finish, outside) = oneshot::channel::<()>();
        let call = flights
            .spawn(Errand::Outside, "t.outside", "req-2", outside)
            .expect("the board is open");
        let mut drain = Box::pin(flights.drain(LONG));
        assert!(poll!(&mut drain).is_pending());
        finish.send(()).expect("the call waits");
        drain.await;
        assert_eq!(call.await.expect("the call ends"), Ok(Ok(())));
        assert!(!nested.is_finished() && !reach.is_finished());

        flights.close(Duration::ZERO).await;
        assert_eq!(nested.await.expect("the task ends"), Err(Aborted));
        assert_eq!(reach.await.expect("the task ends"), Err(Aborted));
        assert!(
            flights
                .spawn(Errand::Hooks, "t.late", "req-3", async {})
                .is_none()
        );
    }
}
