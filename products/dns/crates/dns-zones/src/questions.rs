use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::tokio;
use keel::sdk::tokio::sync::{oneshot, watch};
use keel::sdk::tokio::time::{Instant, sleep, sleep_until};

pub(crate) const GATHER: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(crate) struct Questions {
    changes: watch::Sender<u64>,
    closed: watch::Sender<bool>,
    waiting: Mutex<Waiting>,
}

#[derive(Default)]
struct Waiting {
    turns: u64,
    links: HashMap<Id, (u64, oneshot::Sender<()>)>,
}

pub(crate) struct Question<'a> {
    questions: &'a Questions,
    link: Id,
    turn: u64,
    replaced: oneshot::Receiver<()>,
    closed: watch::Receiver<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Woken {
    Changed,
    Elapsed,
    Released,
}

impl Questions {
    pub(crate) fn changed(&self) {
        self.changes
            .send_modify(|changes| *changes = changes.wrapping_add(1));
    }

    pub(crate) fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    pub(crate) fn close(&self) {
        self.closed.send_replace(true);
    }

    pub(crate) fn enter(&self, link: Id) -> Question<'_> {
        let (sender, replaced) = oneshot::channel();
        let mut waiting = self.waiting();
        waiting.turns += 1;
        let turn = waiting.turns;
        waiting.links.insert(link, (turn, sender));
        drop(waiting);
        Question {
            questions: self,
            link,
            turn,
            replaced,
            closed: self.closed.subscribe(),
        }
    }

    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Question<'_> {
    pub(crate) async fn woken(
        &mut self,
        changes: &mut watch::Receiver<u64>,
        until: Instant,
    ) -> Woken {
        let released = async {
            tokio::select! {
                _ = &mut self.replaced => {}
                _ = self.closed.wait_for(|closed| *closed) => {}
            }
        };
        let gathered = async {
            let changed = tokio::select! {
                biased;
                () = sleep_until(until) => false,
                changed = changes.changed() => changed.is_ok(),
            };
            if !changed {
                return Woken::Elapsed;
            }
            sleep(GATHER).await;
            changes.mark_unchanged();
            Woken::Changed
        };
        tokio::select! {
            biased;
            () = released => Woken::Released,
            woken = gathered => woken,
        }
    }
}

impl Drop for Question<'_> {
    fn drop(&mut self) {
        let mut waiting = self.questions.waiting();
        if waiting
            .links
            .get(&self.link)
            .is_some_and(|(turn, _)| *turn == self.turn)
        {
            waiting.links.remove(&self.link);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Duration = Duration::from_millis(50);
    const LONG: Duration = Duration::from_secs(60);

    fn after(wait: Duration) -> Instant {
        Instant::now() + wait
    }

    #[tokio::test]
    async fn a_question_nothing_answers_ends_with_its_time_and_leaves_nothing_behind() {
        let questions = Questions::default();
        let mut changes = questions.changes();
        let mut question = questions.enter(Id::generate());
        let started = Instant::now();
        assert_eq!(
            question.woken(&mut changes, after(SHORT)).await,
            Woken::Elapsed
        );
        assert!(started.elapsed() >= SHORT);
        assert_eq!(questions.waiting().links.len(), 1);
        drop(question);
        assert!(questions.waiting().links.is_empty());
    }

    #[tokio::test]
    async fn a_change_after_the_state_was_taken_and_before_the_wait_is_seen_and_a_burst_is_one() {
        let questions = Questions::default();
        questions.changed();
        let mut changes = questions.changes();
        for _ in 0..1_000 {
            questions.changed();
        }
        let mut question = questions.enter(Id::generate());
        let started = Instant::now();
        assert_eq!(
            question.woken(&mut changes, after(LONG)).await,
            Woken::Changed
        );
        assert!(started.elapsed() >= GATHER);
        assert_eq!(
            question.woken(&mut changes, after(SHORT)).await,
            Woken::Elapsed
        );
    }

    #[tokio::test]
    async fn the_second_question_of_a_link_releases_the_first_and_no_other() {
        let questions = Questions::default();
        let link = Id::generate();
        let mut changes = questions.changes();
        let mut first = questions.enter(link);
        let mut other = questions.enter(Id::generate());
        let mut second = questions.enter(link);
        assert_eq!(
            first.woken(&mut changes, after(LONG)).await,
            Woken::Released
        );
        drop(first);
        assert_eq!(questions.waiting().links.len(), 2);
        for question in [&mut other, &mut second] {
            assert_eq!(
                question.woken(&mut changes, after(SHORT)).await,
                Woken::Elapsed
            );
        }
    }

    #[tokio::test]
    async fn closing_releases_the_questions_that_wait_and_those_that_come_later() {
        let questions = Questions::default();
        let mut changes = questions.changes();
        let mut waiting = questions.enter(Id::generate());
        let (woken, ()) = tokio::join!(waiting.woken(&mut changes, after(LONG)), async {
            sleep(SHORT).await;
            questions.close();
        });
        assert_eq!(woken, Woken::Released);
        let mut later = questions.enter(Id::generate());
        assert_eq!(
            later.woken(&mut changes, after(LONG)).await,
            Woken::Released
        );
    }
}
