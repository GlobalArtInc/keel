use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use tokio::sync::{
    Mutex as Lock, OwnedMutexGuard, OwnedRwLockReadGuard, OwnedRwLockWriteGuard,
    OwnedSemaphorePermit, RwLock, Semaphore,
};

use crate::protocol::{ERROR_BUSY, ERROR_IO, Failure};

const READS: usize = 8;
const CHANGES: usize = 64;

type Object = (String, String);

pub(super) struct Locks {
    host: Arc<Lock<()>>,
    accounts: Arc<RwLock<()>>,
    objects: Mutex<BTreeMap<Object, Weak<Lock<()>>>>,
    changes: Arc<Semaphore>,
    reads: Mutex<BTreeMap<String, Arc<Semaphore>>>,
}

pub(crate) struct Claim {
    steps: Vec<Step>,
}

pub(super) struct Step {
    gate: Gate,
    name: String,
}

enum Gate {
    Lock(Arc<Lock<()>>),
    Place(Arc<Semaphore>),
    Shared(Arc<RwLock<()>>),
    Alone(Arc<RwLock<()>>),
}

pub(crate) enum Held {
    Lock { _guard: OwnedMutexGuard<()> },
    Place { _permit: OwnedSemaphorePermit },
    Shared { _guard: OwnedRwLockReadGuard<()> },
    Alone { _guard: OwnedRwLockWriteGuard<()> },
}

impl Default for Locks {
    fn default() -> Self {
        Self {
            host: Arc::default(),
            accounts: Arc::default(),
            objects: Mutex::default(),
            changes: Arc::new(Semaphore::new(CHANGES)),
            reads: Mutex::default(),
        }
    }
}

impl Locks {
    pub(super) fn host(&self) -> Claim {
        Claim::of(Gate::Lock(Arc::clone(&self.host)), "the lock of the host")
    }

    pub(super) fn object(&self, class: &str, key: &str) -> Claim {
        let object = (class.to_owned(), key.to_owned());
        let mut objects = locked(&self.objects);
        let lock = match objects.get(&object).and_then(Weak::upgrade) {
            Some(lock) => lock,
            None => {
                objects.retain(|_, lock| lock.strong_count() > 0);
                let lock = Arc::default();
                objects.insert(object, Arc::downgrade(&lock));
                lock
            }
        };
        Claim::of(Gate::Lock(lock), format!("the lock of {class} {key}")).then(Step {
            gate: Gate::Place(Arc::clone(&self.changes)),
            name: format!("one of the {CHANGES} places of the changes of objects"),
        })
    }

    pub(super) fn read(&self, op: &str) -> Claim {
        let places = Arc::clone(
            locked(&self.reads)
                .entry(op.to_owned())
                .or_insert_with(|| Arc::new(Semaphore::new(READS))),
        );
        Claim::of(
            Gate::Place(places),
            format!("one of the {READS} places of {op}"),
        )
    }

    pub(super) fn shared_accounts(&self) -> Step {
        Step {
            gate: Gate::Shared(Arc::clone(&self.accounts)),
            name: "the lock of the accounts".to_owned(),
        }
    }

    pub(super) fn accounts_alone(&self) -> Step {
        Step {
            gate: Gate::Alone(Arc::clone(&self.accounts)),
            name: "the lock of the accounts".to_owned(),
        }
    }

    #[cfg(test)]
    pub(super) fn entries(&self) -> (usize, usize) {
        (locked(&self.objects).len(), locked(&self.reads).len())
    }
}

impl Claim {
    fn of(gate: Gate, name: impl Into<String>) -> Self {
        Self {
            steps: vec![Step {
                gate,
                name: name.into(),
            }],
        }
    }

    pub(super) fn then(mut self, step: Step) -> Self {
        self.steps.push(step);
        self
    }

    pub(crate) fn names(&self) -> String {
        let names: Vec<&str> = self.steps.iter().map(|step| step.name.as_str()).collect();
        names.join(" and ")
    }

    pub(crate) async fn hold(
        &self,
        limit: Duration,
        mut expired: Pin<&mut impl Future<Output = ()>>,
    ) -> Result<Vec<Held>, Failure> {
        let mut held = Vec::with_capacity(self.steps.len());
        for step in &self.steps {
            tokio::select! {
                biased;
                () = &mut expired => {
                    return Err(Failure::new(
                        ERROR_BUSY,
                        format!(
                            "the operation did not start within {limit:?}: it was waiting for {}",
                            step.name
                        ),
                    ));
                }
                taken = step.take() => held.push(taken?),
            }
        }
        Ok(held)
    }
}

impl Step {
    async fn take(&self) -> Result<Held, Failure> {
        Ok(match &self.gate {
            Gate::Lock(lock) => Held::Lock {
                _guard: Arc::clone(lock).lock_owned().await,
            },
            Gate::Place(places) => Held::Place {
                _permit: Arc::clone(places)
                    .acquire_owned()
                    .await
                    .map_err(|error| Failure::new(ERROR_IO, format!("{}: {error}", self.name)))?,
            },
            Gate::Shared(lock) => Held::Shared {
                _guard: Arc::clone(lock).read_owned().await,
            },
            Gate::Alone(lock) => Held::Alone {
                _guard: Arc::clone(lock).write_owned().await,
            },
        })
    }
}

fn locked<T>(table: &Mutex<T>) -> MutexGuard<'_, T> {
    table.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::path::PathBuf;
    use std::pin::pin;
    use std::task::{self, Poll, Waker};

    use serde_json::json;

    use super::*;
    use crate::ops::Context;
    use crate::policy::Policy;

    type Call = Pin<Box<dyn Future<Output = Result<Vec<Held>, Failure>>>>;

    fn call(claim: Claim) -> Call {
        Box::pin(async move { claim.hold(Duration::ZERO, pin!(pending())).await })
    }

    fn poll(call: &mut Call) -> Option<Vec<Held>> {
        match call
            .as_mut()
            .poll(&mut task::Context::from_waker(Waker::noop()))
        {
            Poll::Ready(held) => Some(held.unwrap()),
            Poll::Pending => None,
        }
    }

    #[test]
    fn a_new_object_sweeps_the_dead_locks_and_leaves_those_a_call_holds_or_awaits() {
        let locks = Locks::default();
        let _held = poll(&mut call(locks.object("vm", "held"))).unwrap();
        let before = poll(&mut call(locks.object("vm", "awaited"))).unwrap();
        let mut waiting = call(locks.object("vm", "awaited"));
        assert!(poll(&mut waiting).is_none());
        drop(before);
        for number in 0..100 {
            assert!(poll(&mut call(locks.object("vm", &number.to_string()))).is_some());
        }
        let _new = locks.object("vm", "new");
        assert_eq!(locks.entries(), (3, 0));
        assert!(poll(&mut call(locks.object("vm", "held"))).is_none());
        assert!(poll(&mut call(locks.object("vm", "awaited"))).is_none());
        assert!(poll(&mut waiting).is_some());
    }

    #[test]
    fn one_key_under_two_classes_names_two_objects() {
        let locks = Locks::default();
        let _held = poll(&mut call(locks.object("vm", "a"))).unwrap();
        assert!(poll(&mut call(locks.object("vm", "a"))).is_none());
        assert!(poll(&mut call(locks.object("backup", "a"))).is_some());
    }

    #[test]
    fn a_deletion_of_an_account_waits_for_a_running_list_of_a_home_and_the_next_list_waits_behind_it()
     {
        let policy = Policy::parse("policy:\n  products:\n    demo: {}\n").unwrap();
        let context = Context::new(policy, 0, PathBuf::new());
        let begin = |op: &str| {
            let request = json!({
                "id": 1,
                "op": op,
                "actor": { "login": "alice", "level": "user" },
                "request_id": "r",
                "product": "demo",
            });
            call(
                context
                    .claim(&serde_json::from_value(request).unwrap())
                    .unwrap(),
            )
        };
        let listing = poll(&mut begin("host.home.list")).unwrap();
        let mut deletion = begin("host.user.delete");
        assert!(poll(&mut deletion).is_none());
        let mut next = begin("host.home.list");
        assert!(poll(&mut next).is_none());
        assert!(poll(&mut begin("host.user.list")).is_some());
        drop(listing);
        assert!(poll(&mut next).is_none());
        let deleting = poll(&mut deletion).unwrap();
        assert!(poll(&mut next).is_none());
        drop(deleting);
        assert!(poll(&mut next).is_some());
    }
}
