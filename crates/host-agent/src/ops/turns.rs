use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Object {
    PostgresDatabase(String),
    MariadbDatabase(String),
    Directory(PathBuf),
}

#[derive(Default)]
pub(super) struct Turns {
    agent: Mutex<()>,
    taken: Mutex<BTreeSet<Object>>,
    freed: Condvar,
}

#[must_use]
pub(super) struct Turn<'t> {
    turns: &'t Turns,
    objects: BTreeSet<Object>,
}

impl Turns {
    pub(super) fn agent(&self) -> MutexGuard<'_, ()> {
        self.agent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn take(&self, objects: impl IntoIterator<Item = Object>) -> Turn<'_> {
        let objects = objects.into_iter().collect::<BTreeSet<_>>();
        let mut taken = self
            .freed
            .wait_while(self.taken(), |taken| !taken.is_disjoint(&objects))
            .unwrap_or_else(PoisonError::into_inner);
        taken.extend(objects.iter().cloned());
        Turn {
            turns: self,
            objects,
        }
    }

    pub(super) fn take_by(&self, object: Object, deadline: Instant) -> Option<Turn<'_>> {
        let (mut taken, _) = self
            .freed
            .wait_timeout_while(
                self.taken(),
                deadline.saturating_duration_since(Instant::now()),
                |taken| taken.contains(&object),
            )
            .unwrap_or_else(PoisonError::into_inner);
        taken.insert(object.clone()).then(|| Turn {
            turns: self,
            objects: BTreeSet::from([object]),
        })
    }

    fn taken(&self) -> MutexGuard<'_, BTreeSet<Object>> {
        self.taken.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.turns
            .taken()
            .retain(|object| !self.objects.contains(object));
        self.turns.freed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use super::*;

    fn postgres(name: &str) -> Object {
        Object::PostgresDatabase(name.to_owned())
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_millis(50)
    }

    #[test]
    fn a_turn_holds_back_its_own_object_and_no_other() {
        let turns = Turns::default();
        let shop = turns.take([postgres("shop")]);
        assert!(turns.take_by(postgres("shop"), soon()).is_none());
        assert!(turns.take_by(postgres("shop"), soon()).is_none());
        assert!(turns.take_by(postgres("blog"), soon()).is_some());
        let mariadb = Object::MariadbDatabase("shop".to_owned());
        assert!(turns.take_by(mariadb, soon()).is_some());
        drop(shop);
        assert!(turns.take_by(postgres("shop"), soon()).is_some());
    }

    #[test]
    fn a_turn_on_several_objects_holds_none_of_them_until_all_are_free() {
        let turns = Turns::default();
        let shop = turns.take([postgres("shop")]);
        thread::scope(|scope| {
            let both = scope.spawn(|| turns.take([postgres("blog"), postgres("shop")]));
            assert!(turns.take_by(postgres("blog"), soon()).is_some());
            thread::sleep(Duration::from_millis(50));
            assert!(turns.take_by(postgres("blog"), soon()).is_some());
            drop(shop);
            let both = both.join().unwrap();
            assert!(turns.take_by(postgres("blog"), soon()).is_none());
            assert!(turns.take_by(postgres("shop"), soon()).is_none());
            drop(both);
        });
        assert!(turns.take_by(postgres("blog"), soon()).is_some());
        assert!(turns.take_by(postgres("shop"), soon()).is_some());
    }
}
