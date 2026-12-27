use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Object {
    PostgresDatabase(String),
    MariadbDatabase(String),
    Directory(PathBuf),
    Named { class: String, key: String },
}

#[derive(Default)]
pub(super) struct Turns {
    taken: Mutex<BTreeSet<Object>>,
    freed: Notify,
}

#[must_use]
pub(super) struct Turn {
    turns: Arc<Turns>,
    objects: BTreeSet<Object>,
}

impl fmt::Display for Object {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PostgresDatabase(name) => write!(f, "the PostgreSQL database {name}"),
            Self::MariadbDatabase(name) => write!(f, "the MariaDB database {name}"),
            Self::Directory(path) => write!(f, "the directory {}", path.display()),
            Self::Named { class, key } => write!(f, "{class} {key}"),
        }
    }
}

impl Turns {
    pub(super) async fn take(self: &Arc<Self>, objects: &BTreeSet<Object>) -> Turn {
        let mut freed = pin!(self.freed.notified());
        loop {
            freed.as_mut().enable();
            if let Some(turn) = self.attempt(objects) {
                return turn;
            }
            freed.as_mut().await;
            freed.set(self.freed.notified());
        }
    }

    fn attempt(self: &Arc<Self>, objects: &BTreeSet<Object>) -> Option<Turn> {
        let mut taken = self.taken();
        if !taken.is_disjoint(objects) {
            return None;
        }
        taken.extend(objects.iter().cloned());
        Some(Turn {
            turns: Arc::clone(self),
            objects: objects.clone(),
        })
    }

    #[cfg(test)]
    pub(super) fn count(&self) -> usize {
        self.taken().len()
    }

    fn taken(&self) -> MutexGuard<'_, BTreeSet<Object>> {
        self.taken.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Turn {
    pub(super) fn covers(&self, object: &Object) -> bool {
        self.objects.contains(object)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.turns
            .taken()
            .retain(|object| !self.objects.contains(object));
        self.turns.freed.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::task::JoinHandle;
    use tokio::time::{sleep, timeout};

    use super::*;

    const SOON: Duration = Duration::from_millis(50);
    const PATIENCE: Duration = Duration::from_secs(30);
    const ROUNDS: usize = 500;

    fn postgres<const N: usize>(names: [&str; N]) -> BTreeSet<Object> {
        names
            .into_iter()
            .map(|name| Object::PostgresDatabase(name.to_owned()))
            .collect()
    }

    fn waiter<const N: usize>(turns: &Arc<Turns>, names: [&str; N]) -> JoinHandle<()> {
        let turns = Arc::clone(turns);
        let objects = postgres(names);
        tokio::spawn(async move { drop(turns.take(&objects).await) })
    }

    #[test]
    fn a_turn_holds_back_its_own_object_and_no_other() {
        let turns = Arc::new(Turns::default());
        let shop = turns.attempt(&postgres(["shop"])).unwrap();
        assert!(turns.attempt(&postgres(["shop"])).is_none());
        assert!(turns.attempt(&postgres(["shop"])).is_none());
        assert!(turns.attempt(&postgres(["blog"])).is_some());
        let mariadb = BTreeSet::from([Object::MariadbDatabase("shop".to_owned())]);
        assert!(turns.attempt(&mariadb).is_some());
        drop(shop);
        assert!(turns.attempt(&postgres(["shop"])).is_some());
    }

    #[tokio::test]
    async fn a_turn_on_several_objects_holds_none_of_them_until_all_are_free() {
        let turns = Arc::new(Turns::default());
        let shop = turns.attempt(&postgres(["shop"])).unwrap();
        let objects = postgres(["blog", "shop"]);
        let mut both = pin!(turns.take(&objects));
        for _ in 0..2 {
            assert!(timeout(SOON, both.as_mut()).await.is_err());
            assert!(turns.attempt(&postgres(["blog"])).is_some());
        }
        drop(shop);
        let both = timeout(PATIENCE, both).await.unwrap();
        assert!(turns.attempt(&postgres(["blog"])).is_none());
        assert!(turns.attempt(&postgres(["shop"])).is_none());
        drop(both);
        assert_eq!(turns.count(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn every_waiter_of_one_object_gets_it_however_its_wait_meets_the_release() {
        let turns = Arc::new(Turns::default());
        for round in 0..ROUNDS {
            let held = turns.attempt(&postgres(["shop"])).unwrap();
            let waiters = [waiter(&turns, ["shop"]), waiter(&turns, ["shop"])];
            if round % 2 == 0 {
                tokio::task::yield_now().await;
            }
            drop(held);
            for waiter in waiters {
                timeout(PATIENCE, waiter).await.unwrap().unwrap();
            }
        }
        assert_eq!(turns.count(), 0);
    }

    #[tokio::test]
    async fn a_wait_that_is_cancelled_holds_nothing_and_keeps_nobody_back() {
        let turns = Arc::new(Turns::default());
        let shop = turns.attempt(&postgres(["shop"])).unwrap();
        let cancelled = waiter(&turns, ["blog", "shop"]);
        let next = waiter(&turns, ["shop"]);
        sleep(SOON).await;
        cancelled.abort();
        assert!(cancelled.await.unwrap_err().is_cancelled());
        assert_eq!(turns.count(), 1);
        assert!(turns.attempt(&postgres(["blog"])).is_some());
        drop(shop);
        timeout(PATIENCE, next).await.unwrap().unwrap();
        assert_eq!(turns.count(), 0);
    }
}
