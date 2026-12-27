use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

const PIECE: usize = 32 * 1024;

pub(super) struct Backlog {
    limit: usize,
    held: Mutex<Held>,
    moved: Notify,
}

#[derive(Default)]
struct Held {
    waiting: VecDeque<u8>,
    untaken: usize,
    closed: bool,
}

impl Backlog {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit,
            held: Mutex::default(),
            moved: Notify::new(),
        }
    }

    pub(super) fn try_add(&self, bytes: &[u8]) -> bool {
        let mut held = self.held();
        let untaken = held.untaken.saturating_add(bytes.len());
        if untaken > self.limit {
            return false;
        }
        held.untaken = untaken;
        held.waiting.extend(bytes);
        drop(held);
        self.moved.notify_one();
        true
    }

    pub(super) fn close(&self) {
        self.held().closed = true;
        self.moved.notify_one();
    }

    pub(super) async fn piece(&self) -> Vec<u8> {
        loop {
            let (piece, closed) = self.held().piece();
            if closed || !piece.is_empty() {
                return piece;
            }
            self.moved.notified().await;
        }
    }

    pub(super) fn taken(&self, bytes: usize) {
        self.held().untaken -= bytes;
    }

    pub(super) fn untaken(&self) -> usize {
        self.held().untaken
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Held {
    fn piece(&mut self) -> (Vec<u8>, bool) {
        let length = self.waiting.len().min(PIECE);
        let piece = self.waiting.drain(..length).collect();
        if self.waiting.is_empty() {
            self.waiting = VecDeque::new();
        }
        (piece, self.closed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn input_waits_in_one_piece_within_the_limit_and_leaves_no_memory_behind() {
        let backlog = Backlog::new(6);
        for byte in b"abcde" {
            assert!(backlog.try_add(&[*byte]));
        }
        assert_eq!(backlog.piece().await, b"abcde");
        assert_eq!(backlog.held().waiting.capacity(), 0);

        assert!(backlog.try_add(b"f"));
        assert!(!backlog.try_add(b"g"), "a piece counts until it is taken");
        backlog.taken(5);
        assert!(backlog.try_add(b"g"));
        assert_eq!(backlog.untaken(), 2);
        backlog.close();
        assert_eq!(backlog.piece().await, b"fg");
        assert!(backlog.piece().await.is_empty());
    }
}
