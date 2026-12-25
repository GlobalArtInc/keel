use std::collections::VecDeque;
use std::ptr;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

use crate::error::Error;
use crate::store::Store;

const POLL: Duration = Duration::from_millis(20);

#[derive(Debug, Default)]
pub(crate) struct Line {
    places: Mutex<Places>,
    moved: Condvar,
}

#[derive(Debug, Default)]
struct Places {
    next: u64,
    waiting: VecDeque<u64>,
}

#[derive(Debug)]
struct Turn<'a> {
    line: &'a Line,
    ticket: u64,
}

impl Line {
    fn join(&self, deadline: Instant) -> Option<Turn<'_>> {
        let mut places = self.places();
        let ticket = places.next;
        places.next += 1;
        places.waiting.push_back(ticket);
        while places.waiting.front() != Some(&ticket) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                places.leave(ticket);
                self.moved.notify_all();
                return None;
            }
            places = self
                .moved
                .wait_timeout(places, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        Some(Turn { line: self, ticket })
    }

    fn places(&self) -> MutexGuard<'_, Places> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Places {
    fn leave(&mut self, ticket: u64) {
        self.waiting.retain(|waiting| *waiting != ticket);
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.line.places().leave(self.ticket);
        self.line.moved.notify_all();
    }
}

#[derive(Debug)]
#[must_use = "the server is locked only while the guard lives"]
pub struct Guard<'a> {
    store: &'a Store,
    _turn: Turn<'a>,
}

impl<'a> Guard<'a> {
    pub(crate) fn store(&self) -> &'a Store {
        self.store
    }

    pub(crate) fn holds(&self, store: &Store) -> Result<(), Error> {
        if ptr::eq(self.store, store) {
            Ok(())
        } else {
            Err(Error::OtherStore)
        }
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        if let Err(error) = flock(&self.store.lock, FlockOperation::Unlock) {
            tracing::error!(%error, "the lock of the container state was not released");
        }
    }
}

impl Store {
    pub fn lock(&self, deadline: Instant) -> Result<Guard<'_>, Error> {
        let turn = self.line.join(deadline).ok_or(Error::Busy)?;
        let path = self.root.path_of(Self::LOCK)?;
        loop {
            match flock(&self.lock, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => break,
                Err(Errno::WOULDBLOCK | Errno::INTR) => {}
                Err(error) => return Err(Error::io(path, error)),
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Busy);
            }
            thread::sleep(left.min(POLL));
        }
        let guard = Guard {
            store: self,
            _turn: turn,
        };
        if self.root.still_holds(Self::LOCK, &self.lock)? {
            Ok(guard)
        } else {
            Err(Error::Replaced { path })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_moves_in_order_and_one_who_gave_up_does_not_hold_it() {
        let line = Line::default();
        let long = || Instant::now() + Duration::from_secs(30);
        let first = line.join(long()).unwrap();
        assert!(line.join(Instant::now()).is_none());
        thread::scope(|scope| {
            let second = scope.spawn(|| line.join(long()).map(|turn| turn.ticket));
            while line.places().waiting.len() < 2 {
                thread::yield_now();
            }
            let third = scope.spawn(|| line.join(long()).map(|turn| turn.ticket));
            while line.places().waiting.len() < 3 {
                thread::yield_now();
            }
            drop(first);
            assert_eq!(second.join().unwrap(), Some(2));
            assert_eq!(third.join().unwrap(), Some(3));
        });
        assert!(line.places().waiting.is_empty());
    }
}
