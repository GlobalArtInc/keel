use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::Hash;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keel_types::Id;

use crate::http::seats::place;

const ENTRIES: usize = 10_000;
const AT_ONCE: usize = 4;
const BUSY_SECONDS: u64 = 1;
const CALLS: Rate = Rate {
    every: Duration::from_secs(1),
    burst: 20,
};
const REFUSALS: Rate = Rate {
    every: Duration::from_secs(2),
    burst: 30,
};
const CHANGES_AT_ONCE: usize = 5;
const CHANGES_WITHIN: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug)]
struct Rate {
    every: Duration,
    burst: u32,
}

#[derive(Debug)]
struct Entry {
    spent_until: Instant,
    running: usize,
    touched: u64,
    changes: VecDeque<Instant>,
}

#[derive(Debug)]
struct Table<K> {
    rate: Rate,
    room: usize,
    clock: u64,
    entries: HashMap<K, Entry>,
    order: BTreeMap<u64, K>,
}

impl<K: Copy + Eq + Hash> Table<K> {
    fn new(rate: Rate, room: usize) -> Self {
        Self {
            rate,
            room,
            clock: 0,
            entries: HashMap::new(),
            order: BTreeMap::new(),
        }
    }

    fn touch(&mut self, key: K, now: Instant) -> &mut Entry {
        self.clock += 1;
        let touched = self.clock;
        match self.entries.get(&key) {
            Some(known) => {
                self.order.remove(&known.touched);
            }
            None if self.entries.len() >= self.room => self.evict(),
            None => {}
        }
        self.order.insert(touched, key);
        let entry = self.entries.entry(key).or_insert(Entry {
            spent_until: now,
            running: 0,
            touched,
            changes: VecDeque::new(),
        });
        entry.touched = touched;
        entry
    }

    fn evict(&mut self) {
        let idle = |key: &K| self.entries.get(key).is_none_or(|entry| entry.running == 0);
        let oldest = self
            .order
            .iter()
            .find(|entry| idle(entry.1))
            .map(|(touched, key)| (*touched, *key));
        if let Some((touched, key)) = oldest {
            self.order.remove(&touched);
            self.entries.remove(&key);
        }
    }

    fn take(&mut self, key: K, now: Instant) -> Result<(), u64> {
        let Rate { every, burst } = self.rate;
        let entry = self.touch(key, now);
        let start = entry.spent_until.max(now);
        let ahead = start.saturating_duration_since(now);
        let allowed = every * (burst - 1);
        if ahead > allowed {
            return Err(whole_seconds(ahead - allowed));
        }
        entry.spent_until = start + every;
        Ok(())
    }

    fn give_back(&mut self, key: K) {
        if let Some(entry) = self.entries.get_mut(&key)
            && let Some(earlier) = entry.spent_until.checked_sub(self.rate.every)
        {
            entry.spent_until = earlier;
        }
    }

    fn enter(&mut self, key: K, now: Instant) -> Result<(), u64> {
        self.take(key, now)?;
        let entry = self.touch(key, now);
        if entry.running >= AT_ONCE {
            return Err(BUSY_SECONDS);
        }
        entry.running += 1;
        Ok(())
    }

    fn change(&mut self, key: K, now: Instant) -> Result<(), u64> {
        let changes = &mut self.touch(key, now).changes;
        let age = |at: &Instant| now.saturating_duration_since(*at);
        while changes
            .front()
            .is_some_and(|first| age(first) >= CHANGES_WITHIN)
        {
            changes.pop_front();
        }
        if changes.len() >= CHANGES_AT_ONCE
            && let Some(first) = changes.front()
        {
            return Err(whole_seconds(CHANGES_WITHIN.saturating_sub(age(first))));
        }
        changes.push_back(now);
        Ok(())
    }

    fn leave(&mut self, key: K) {
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.running = entry.running.saturating_sub(1);
        }
    }
}

fn whole_seconds(wait: Duration) -> u64 {
    wait.as_secs() + u64::from(wait.subsec_nanos() > 0)
}

#[derive(Debug)]
pub(in crate::http) struct Pace {
    tokens: Mutex<Table<Id>>,
    addresses: Mutex<Table<IpAddr>>,
}

#[derive(Debug)]
pub(super) struct Turn {
    pace: Arc<Pace>,
    token: Id,
}

impl Pace {
    pub(in crate::http) fn new() -> Self {
        Self {
            tokens: Mutex::new(Table::new(CALLS, ENTRIES)),
            addresses: Mutex::new(Table::new(REFUSALS, ENTRIES)),
        }
    }

    pub(super) fn knock(&self, address: IpAddr, now: Instant) -> Result<(), u64> {
        locked(&self.addresses).take(place(address), now)
    }

    pub(super) fn known(&self, address: IpAddr) {
        locked(&self.addresses).give_back(place(address));
    }

    pub(super) fn turn(self: &Arc<Self>, token: Id, now: Instant) -> Result<Turn, u64> {
        locked(&self.tokens).enter(token, now)?;
        Ok(Turn {
            pace: self.clone(),
            token,
        })
    }
}

impl Turn {
    pub(super) fn change(&self, now: Instant) -> Result<(), u64> {
        locked(&self.pace.tokens).change(self.token, now)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        locked(&self.pace.tokens).leave(self.token);
    }
}

fn locked<K>(table: &Mutex<Table<K>>) -> MutexGuard<'_, Table<K>> {
    table.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    #[test]
    fn a_token_makes_twenty_calls_at_once_and_one_a_second_after_them() {
        let pace = Arc::new(Pace::new());
        let (token, now) = (Id::generate(), Instant::now());
        for call in 0..20 {
            assert!(pace.turn(token, now).is_ok(), "{call}");
        }
        assert_eq!(pace.turn(token, now).err(), Some(1));
        assert!(pace.turn(Id::generate(), now).is_ok());
        let later = now + Duration::from_secs(3);
        for call in 0..3 {
            assert!(pace.turn(token, later).is_ok(), "{call}");
        }
        assert_eq!(pace.turn(token, later).err(), Some(1));
    }

    #[test]
    fn four_calls_of_a_token_run_at_once_and_an_ended_one_frees_its_place() {
        let pace = Arc::new(Pace::new());
        let (token, now) = (Id::generate(), Instant::now());
        let mut held: Vec<Turn> = (0..4).filter_map(|_| pace.turn(token, now).ok()).collect();
        assert_eq!(held.len(), 4);
        assert_eq!(pace.turn(token, now).err(), Some(BUSY_SECONDS));
        held.pop();
        assert!(pace.turn(token, now).is_ok());
    }

    #[test]
    fn a_token_changes_five_things_in_half_a_minute_and_ten_in_a_minute() {
        let pace = Arc::new(Pace::new());
        let start = Instant::now();
        let change = |token: Id, after: u64| {
            let now = start + Duration::from_secs(after);
            pace.turn(token, now).expect("a turn").change(now)
        };
        let hasty = Id::generate();
        for (after, told) in [
            (0, [Ok(()); 5]),
            (0, [Err(30); 5]),
            (29, [Err(1); 5]),
            (30, [Ok(()); 5]),
            (59, [Err(1); 5]),
            (60, [Ok(()); 5]),
        ] {
            assert_eq!([(); 5].map(|()| change(hasty, after)), told, "{after}");
        }
        let steady = Id::generate();
        for after in (0..120).step_by(6) {
            assert_eq!(change(steady, after), Ok(()), "{after}");
        }
        assert_eq!(change(steady, 119), Err(1));
    }

    #[test]
    fn an_address_is_refused_after_thirty_wrong_tokens_and_a_good_one_costs_nothing() {
        let pace = Pace::new();
        let now = Instant::now();
        for _ in 0..100 {
            assert!(pace.knock(ip("2001:db8::1"), now).is_ok());
            pace.known(ip("2001:db8::1"));
        }
        for last in 0..30 {
            assert!(pace.knock(ip("2001:db8::1"), now).is_ok(), "{last}");
        }
        assert_eq!(pace.knock(ip("2001:db8::ffff:2"), now), Err(2));
        assert!(pace.knock(ip("2001:db8:0:1::1"), now).is_ok());
        let later = now + Duration::from_secs(2);
        assert!(pace.knock(ip("2001:db8::1"), later).is_ok());
        assert_eq!(pace.knock(ip("2001:db8::1"), later), Err(2));
    }

    #[test]
    fn a_full_table_forgets_the_oldest_entry_that_runs_nothing() {
        let now = Instant::now();
        let mut table = Table::new(CALLS, 3);
        for key in 1..=3 {
            assert!(table.enter(key, now).is_ok());
        }
        table.leave(2);
        table.leave(3);
        assert!(table.take(2, now).is_ok());
        assert!(table.take(4, now).is_ok());
        let mut kept: Vec<i32> = table.entries.keys().copied().collect();
        kept.sort_unstable();
        assert_eq!(kept, [1, 2, 4]);
        assert_eq!(table.order.len(), 3);
    }
}
