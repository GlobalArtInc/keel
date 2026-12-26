use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError, Weak};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::tokio::sync;
use keel::types::ErrorCode;
use keel_host::api::User;

pub(crate) const STALE: TimeDelta = TimeDelta::minutes(1);
const RETRIES: u32 = 5;

type Turn = sync::Mutex<()>;

#[derive(Clone)]
pub(crate) enum Told {
    Made(User),
    Lost(ErrorCode, String),
    Unsure,
}

#[derive(Default)]
struct Left {
    tries: u32,
    due: Option<DateTime<Utc>>,
    told: Option<Told>,
    gone: bool,
}

#[derive(Default)]
pub(crate) struct Making {
    turns: Mutex<HashMap<String, Weak<Turn>>>,
    left: Mutex<BTreeMap<String, Left>>,
}

impl Making {
    fn turns(&self) -> MutexGuard<'_, HashMap<String, Weak<Turn>>> {
        self.turns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn left(&self) -> MutexGuard<'_, BTreeMap<String, Left>> {
        self.left.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn turn(&self, id: &str) -> Arc<Turn> {
        let mut turns = self.turns();
        turns.retain(|_, turn| turn.strong_count() > 0);
        if let Some(turn) = turns.get(id).and_then(Weak::upgrade) {
            return turn;
        }
        let turn = Arc::new(Turn::default());
        turns.insert(id.to_owned(), Arc::downgrade(&turn));
        turn
    }

    pub(crate) fn taken(&self, id: &str) -> bool {
        self.turns()
            .get(id)
            .and_then(Weak::upgrade)
            .is_some_and(|turn| turn.try_lock().is_err())
    }

    pub(crate) fn made(&self, id: &str) -> Option<User> {
        match self.told(id) {
            Some(Told::Made(made)) => Some(made),
            Some(Told::Lost(..) | Told::Unsure) | None => None,
        }
    }

    pub(crate) fn told(&self, id: &str) -> Option<Told> {
        self.left().get(id).and_then(|left| left.told.clone())
    }

    pub(crate) fn tell(&self, id: &str, told: Told) {
        self.left().entry(id.to_owned()).or_default().told = Some(told);
    }

    pub(crate) fn refute(&self, id: &str) {
        if let Some(left) = self.left().get_mut(id) {
            left.told = None;
        }
    }

    pub(crate) fn ask_again(&self, id: &str) {
        if let Some(left) = self.left().get_mut(id)
            && matches!(left.told, Some(Told::Lost(..)))
        {
            left.told = Some(Told::Unsure);
        }
    }

    pub(crate) fn lose_row(&self, id: &str) {
        self.left().entry(id.to_owned()).or_default().gone = true;
    }

    pub(crate) fn gone(&self, id: &str) -> bool {
        self.left().get(id).is_some_and(|left| left.gone)
    }

    pub(crate) fn rest(&self, id: &str) {
        let mut rows = self.left();
        match rows.get_mut(id) {
            Some(left) if matches!(left.told, Some(Told::Made(_))) => left.due = None,
            _ => {
                rows.remove(id);
            }
        }
    }

    pub(crate) fn forget(&self, id: &str) {
        self.left().remove(id);
    }

    pub(crate) fn leave(&self, id: &str, now: DateTime<Utc>) {
        let mut rows = self.left();
        let left = rows.entry(id.to_owned()).or_default();
        left.tries = 0;
        left.due = Some(now + STALE);
    }

    pub(crate) fn again(&self, id: &str, now: DateTime<Utc>) {
        let mut rows = self.left();
        let left = rows.entry(id.to_owned()).or_default();
        left.tries = left.tries.saturating_add(1);
        left.due = Some(now + pause(left.tries));
    }

    pub(crate) fn spent(&self, id: &str) -> bool {
        self.left()
            .get(id)
            .is_some_and(|left| left.tries >= RETRIES)
    }

    pub(crate) fn due(&self, now: DateTime<Utc>) -> Vec<String> {
        self.left()
            .iter()
            .filter(|(_, left)| left.due.is_some_and(|due| due <= now))
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(crate) fn known(&self, id: &str) -> bool {
        self.left().get(id).is_some_and(|left| left.due.is_some())
    }
}

fn pause(tries: u32) -> TimeDelta {
    if tries < RETRIES {
        STALE * 2_i32.pow(tries)
    } else {
        STALE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_left_behind_waits_longer_after_every_retry_and_is_spent_after_five() {
        let making = Making::default();
        let mut now: DateTime<Utc> = "2026-12-26T12:00:00Z".parse().expect("a valid instant");
        making.leave("row", now);
        for minutes in [1, 2, 4, 8, 16] {
            assert!(!making.spent("row"));
            now += TimeDelta::minutes(minutes);
            assert!(making.due(now - TimeDelta::seconds(1)).is_empty());
            assert_eq!(making.due(now), ["row"]);
            making.again("row", now);
        }
        assert!(making.spent("row"));
        making.leave("row", now);
        assert!(
            !making.spent("row"),
            "a new attempt of a person starts over"
        );
    }

    #[test]
    fn a_row_has_one_turn_at_a_time() {
        let making = Making::default();
        let held = making.turn("row").try_lock_owned().expect("a free turn");
        assert!(making.taken("row"));
        assert!(making.turn("row").try_lock_owned().is_err());
        assert!(making.turn("other").try_lock_owned().is_ok());
        drop(held);
        assert!(!making.taken("row"));
        assert!(making.turn("row").try_lock_owned().is_ok());
    }

    #[test]
    fn a_refuted_account_is_forgotten_and_the_retries_spent_on_its_row_are_not() {
        let making = Making::default();
        let now = DateTime::UNIX_EPOCH;
        let made = User {
            name: "hp_row".to_owned(),
            uid: 100_000,
            gid: 100_000,
            home: "/var/www/keel-panel-row".to_owned(),
            shell: "/usr/sbin/nologin".to_owned(),
        };
        making.tell("row", Told::Made(made.clone()));
        making.rest("row");
        assert_eq!(making.made("row"), Some(made));
        for _ in 0..RETRIES {
            making.again("row", now);
        }
        making.refute("row");
        assert_eq!(making.made("row"), None);
        assert!(making.spent("row"));
    }

    #[test]
    fn a_person_who_retries_has_the_agent_asked_again_after_a_lost_answer() {
        let making = Making::default();
        making.tell(
            "row",
            Told::Lost(ErrorCode::Internal, "host.error.timeout".to_owned()),
        );
        making.ask_again("row");
        assert!(matches!(making.told("row"), Some(Told::Unsure)));
    }
}
