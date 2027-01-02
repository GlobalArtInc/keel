use std::collections::{BTreeMap, BTreeSet};
use std::future::{Future, pending};
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::{
    Mutex as Lock, OwnedMutexGuard, OwnedRwLockReadGuard, OwnedRwLockWriteGuard,
    OwnedSemaphorePermit, RwLock, RwLockReadGuard, Semaphore,
};

use super::turns::{Object, Turn, Turns};
use crate::protocol::{ERROR_BUSY, ERROR_IO, Failure};

const READS: usize = 8;
const CHANGES: usize = 64;

pub(super) struct Locks {
    turns: Arc<Turns>,
    changes: Arc<Semaphore>,
    host: Arc<Lock<()>>,
    accounts: Arc<RwLock<u64>>,
    reads: Mutex<BTreeMap<String, Arc<Semaphore>>>,
}

#[derive(Default)]
pub(super) struct AccountsSeen {
    lock: Arc<RwLock<u64>>,
    turns: Option<u64>,
}

pub(crate) struct Claim {
    steps: Vec<Step>,
    patience: Option<Patience>,
}

struct Patience {
    limit: Duration,
    refusal: String,
}

pub(super) struct Step {
    gate: Gate,
    name: String,
    brief: bool,
}

enum Gate {
    Turn(Arc<Turns>, BTreeSet<Object>),
    Place(Arc<Semaphore>),
    Host(Arc<Lock<()>>),
    Shared(Arc<RwLock<u64>>),
    Alone(Arc<RwLock<u64>>),
}

pub(crate) struct Held {
    since: Instant,
    guards: Vec<Guard>,
}

enum Guard {
    Turn(Turn),
    Place { _permit: OwnedSemaphorePermit },
    Host { _guard: OwnedMutexGuard<()> },
    Shared { _guard: OwnedRwLockReadGuard<u64> },
    Alone { _guard: Alone },
}

struct Alone(OwnedRwLockWriteGuard<u64>);

impl Drop for Alone {
    fn drop(&mut self) {
        *self.0 = self.0.wrapping_add(1);
    }
}

impl Default for Locks {
    fn default() -> Self {
        Self {
            turns: Arc::default(),
            changes: Arc::new(Semaphore::new(CHANGES)),
            host: Arc::default(),
            accounts: Arc::default(),
            reads: Mutex::default(),
        }
    }
}

impl Locks {
    pub(super) fn read(&self, op: &str) -> Claim {
        Claim::of([self.reading(op)])
    }

    pub(super) fn read_of(&self, op: &str, object: Object) -> Claim {
        Claim::of([self.turn([object]), self.reading(op)])
    }

    fn reading(&self, op: &str) -> Step {
        let places = Arc::clone(
            self.reads
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(op.to_owned())
                .or_insert_with(|| Arc::new(Semaphore::new(READS))),
        );
        Step::new(
            Gate::Place(places),
            format!("one of the {READS} places of {op}"),
        )
    }

    pub(super) fn host(&self) -> Claim {
        Claim::of([self.whole_host()])
    }

    pub(super) fn host_and(&self, objects: impl IntoIterator<Item = Object>) -> Claim {
        Claim::of([self.turn(objects), self.whole_host()])
    }

    pub(super) fn objects(&self, objects: impl IntoIterator<Item = Object>) -> Claim {
        Claim::of([self.turn(objects), self.place()])
    }

    pub(super) fn copy(&self, object: Object) -> Claim {
        let check = Step {
            brief: true,
            ..self.whole_host()
        };
        Claim::of([self.turn([object]), self.place(), check])
    }

    pub(super) fn shared_accounts(&self) -> Step {
        Step::new(
            Gate::Shared(Arc::clone(&self.accounts)),
            "the lock of the accounts",
        )
    }

    pub(super) fn accounts_alone(&self) -> Step {
        Step::new(
            Gate::Alone(Arc::clone(&self.accounts)),
            "the lock of the accounts",
        )
    }

    pub(super) fn accounts_seen(&self) -> AccountsSeen {
        AccountsSeen {
            lock: Arc::clone(&self.accounts),
            turns: self.accounts.try_read().ok().map(|turns| *turns),
        }
    }

    fn turn(&self, objects: impl IntoIterator<Item = Object>) -> Step {
        let objects: BTreeSet<Object> = objects.into_iter().collect();
        let mut names = objects.iter().map(ToString::to_string);
        let first = names.next().unwrap_or_default();
        let name = match names.len() {
            0 => format!("the lock of {first}"),
            more => format!("the locks of {first} and {more} more"),
        };
        Step::new(Gate::Turn(Arc::clone(&self.turns), objects), name)
    }

    fn place(&self) -> Step {
        Step::new(
            Gate::Place(Arc::clone(&self.changes)),
            format!("one of the {CHANGES} places of the changes of objects"),
        )
    }

    fn whole_host(&self) -> Step {
        Step::new(Gate::Host(Arc::clone(&self.host)), "the lock of the host")
    }

    #[cfg(test)]
    pub(super) fn entries(&self) -> (usize, usize) {
        let reads = self.reads.lock().unwrap();
        (self.turns.count(), reads.len())
    }
}

impl AccountsSeen {
    pub(super) fn unchanged(&self) -> Result<RwLockReadGuard<'_, u64>, Failure> {
        self.lock
            .try_read()
            .ok()
            .filter(|turns| self.turns == Some(**turns))
            .ok_or_else(|| {
                Failure::new(
                    ERROR_BUSY,
                    "an account is being deleted, waits for its deletion or was deleted since the operation began, so nothing starts as an account; ask again",
                )
            })
    }
}

impl Claim {
    fn of<const N: usize>(steps: [Step; N]) -> Self {
        Self {
            steps: steps.into(),
            patience: None,
        }
    }

    pub(super) fn then(mut self, accounts: Step) -> Self {
        self.steps.push(accounts);
        self
    }

    pub(super) fn within(mut self, limit: Duration, refusal: String) -> Self {
        self.patience = Some(Patience { limit, refusal });
        self
    }

    pub(crate) fn names(&self) -> String {
        let names: Vec<&str> = self
            .steps
            .iter()
            .filter(|step| !step.brief)
            .map(|step| step.name.as_str())
            .collect();
        names.join(" and ")
    }

    pub(crate) async fn hold(
        &self,
        limit: Duration,
        mut expired: Pin<&mut impl Future<Output = ()>>,
    ) -> Result<Held, Failure> {
        let mut held = Held {
            since: Instant::now(),
            guards: Vec::with_capacity(self.steps.len()),
        };
        let mut impatient = pin!(async {
            match &self.patience {
                Some(patience) => tokio::time::sleep(patience.limit).await,
                None => pending().await,
            }
        });
        for step in &self.steps {
            tokio::select! {
                biased;
                () = &mut expired => return Err(step.late(limit)),
                () = &mut impatient => return Err(self.impatient(step, limit)),
                guard = step.take() => held.guards.push(guard?),
            }
        }
        Ok(held)
    }

    fn impatient(&self, step: &Step, limit: Duration) -> Failure {
        match (&self.patience, &step.gate) {
            (Some(patience), Gate::Turn(..)) => Failure::new(ERROR_BUSY, patience.refusal.clone()),
            (Some(patience), _) => step.late(patience.limit),
            (None, _) => step.late(limit),
        }
    }
}

impl Step {
    fn new(gate: Gate, name: impl Into<String>) -> Self {
        Self {
            gate,
            name: name.into(),
            brief: false,
        }
    }

    fn late(&self, limit: Duration) -> Failure {
        Failure::new(
            ERROR_BUSY,
            format!(
                "the operation did not start within {limit:?}: it was waiting for {}",
                self.name
            ),
        )
    }

    async fn take(&self) -> Result<Guard, Failure> {
        Ok(match &self.gate {
            Gate::Turn(turns, objects) => Guard::Turn(turns.take(objects).await),
            Gate::Place(places) => Guard::Place {
                _permit: Arc::clone(places)
                    .acquire_owned()
                    .await
                    .map_err(|error| Failure::new(ERROR_IO, format!("{}: {error}", self.name)))?,
            },
            Gate::Host(lock) => Guard::Host {
                _guard: Arc::clone(lock).lock_owned().await,
            },
            Gate::Shared(lock) => Guard::Shared {
                _guard: Arc::clone(lock).read_owned().await,
            },
            Gate::Alone(lock) => Guard::Alone {
                _guard: Alone(Arc::clone(lock).write_owned().await),
            },
        })
    }
}

impl Held {
    pub(super) fn since(&self) -> Instant {
        self.since
    }

    pub(super) fn covers(&self, object: &Object) -> bool {
        self.guards
            .iter()
            .any(|guard| matches!(guard, Guard::Turn(turn) if turn.covers(object)))
    }

    pub(super) fn release_host(&mut self) {
        self.guards
            .retain(|guard| !matches!(guard, Guard::Host { .. }));
    }
}

#[cfg(test)]
pub(super) fn held(claim: &Claim, limit: Duration) -> Result<Held, Failure> {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async { claim.hold(limit, pin!(tokio::time::sleep(limit))).await })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::task::{self, Poll, Waker};

    use serde_json::json;

    use super::*;
    use crate::ops::Context;
    use crate::policy::Policy;
    use crate::stub::write_tool;

    type Call = Pin<Box<dyn Future<Output = Result<Held, Failure>>>>;

    fn call(claim: Claim) -> Call {
        Box::pin(async move { claim.hold(Duration::ZERO, pin!(pending())).await })
    }

    fn poll(call: &mut Call) -> Option<Held> {
        match call
            .as_mut()
            .poll(&mut task::Context::from_waker(Waker::noop()))
        {
            Poll::Ready(held) => Some(held.unwrap()),
            Poll::Pending => None,
        }
    }

    fn object(class: &str, key: &str) -> [Object; 1] {
        [Object::Named {
            class: class.to_owned(),
            key: key.to_owned(),
        }]
    }

    #[test]
    fn an_object_is_listed_while_a_call_holds_it_and_leaves_nothing_behind() {
        let locks = Locks::default();
        let held = poll(&mut call(locks.objects(object("vm", "held")))).unwrap();
        let before = poll(&mut call(locks.objects(object("vm", "awaited")))).unwrap();
        let mut waiting = call(locks.objects(object("vm", "awaited")));
        assert!(poll(&mut waiting).is_none());
        drop(before);
        for number in 0..100 {
            let next = locks.objects(object("vm", &number.to_string()));
            assert!(poll(&mut call(next)).is_some());
        }
        assert_eq!(locks.entries(), (1, 0));
        assert!(poll(&mut call(locks.objects(object("vm", "held")))).is_none());
        let awaited = poll(&mut waiting).unwrap();
        assert!(poll(&mut call(locks.objects(object("vm", "awaited")))).is_none());
        drop((held, awaited));
        assert_eq!(locks.entries(), (0, 0));
    }

    #[test]
    fn one_key_under_two_classes_names_two_objects() {
        let locks = Locks::default();
        let _held = poll(&mut call(locks.objects(object("vm", "a")))).unwrap();
        assert!(poll(&mut call(locks.objects(object("vm", "a")))).is_none());
        assert!(poll(&mut call(locks.objects(object("backup", "a")))).is_some());
    }

    #[test]
    fn a_start_as_an_account_never_waits_and_is_refused_until_an_operation_begins_after_the_deletion()
     {
        let locks = Locks::default();
        let before = locks.accounts_seen();
        let starting = before.unchanged().unwrap();
        let mut deletion = call(locks.host().then(locks.accounts_alone()));
        assert!(poll(&mut deletion).is_none());
        assert_eq!(before.unchanged().unwrap_err().key, ERROR_BUSY);
        drop(starting);
        let deleting = poll(&mut deletion).unwrap();
        let during = locks.accounts_seen();
        assert_eq!(during.unchanged().unwrap_err().key, ERROR_BUSY);
        drop(deleting);
        for seen in [&before, &during] {
            assert_eq!(seen.unchanged().unwrap_err().key, ERROR_BUSY);
        }
        assert!(locks.accounts_seen().unchanged().is_ok());
    }

    #[test]
    fn a_copy_gives_the_lock_of_the_host_back_and_keeps_its_object() {
        let locks = Locks::default();
        let shop = || Object::MariadbDatabase("shop".to_owned());
        let claim = locks.copy(shop());
        assert_eq!(
            claim.names(),
            "the lock of the MariaDB database shop and one of the 64 places of the changes of objects"
        );
        let mut copying = poll(&mut call(claim)).unwrap();
        assert!(poll(&mut call(locks.host())).is_none());
        copying.release_host();
        assert!(copying.covers(&shop()));
        assert!(poll(&mut call(locks.host())).is_some());
        assert!(poll(&mut call(locks.host_and([shop()]))).is_none());
        assert!(poll(&mut call(locks.host())).is_some());
        drop(copying);
        assert!(poll(&mut call(locks.host_and([shop()]))).is_some());
    }

    #[test]
    fn a_wait_of_several_objects_names_one_and_counts_the_rest() {
        let locks = Locks::default();
        let directories =
            ["/home/a", "/mail/1", "/mail/2"].map(|path| Object::Directory(path.into()));
        assert!(
            locks
                .objects(directories)
                .names()
                .starts_with("the locks of the directory /home/a and 2 more and "),
        );
    }

    #[test]
    fn a_copy_of_a_file_holds_back_its_own_account_alone_and_never_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let getent = dir.path().join("getent");
        write_tool(
            &getent,
            &format!(
                "#!/bin/sh\n[ \"$3\" = kd_alice ] || exit 2\necho kd_alice:x:100000:100000::{}/alice:/bin/sh\n",
                dir.path().display()
            ),
        );
        let policy = Policy::parse(&format!(
            "policy:\n  uid_range: {{ from: 100000, to: 100009 }}\n  products:\n    demo: {{ user_prefix: kd_ }}\n  tools: {{ getent: {} }}\n",
            getent.display()
        ))
        .unwrap();
        let context = Context::new(policy, 0, PathBuf::new());
        let begin = |op: &str, args: serde_json::Value| {
            let request = json!({
                "id": 1,
                "op": op,
                "actor": { "login": "alice", "level": "user" },
                "request_id": "r",
                "product": "demo",
                "args": args,
            });
            let request = serde_json::from_value(request).unwrap();
            call(context.claim(&request).unwrap())
        };
        let staged = json!({ "root": "transfer", "name": "keel-demo-1" });
        let read = |user: &str| {
            let args = json!({ "user": user, "path": "big", "dest": staged });
            begin("host.home.read", args)
        };
        let write = |user: &str| {
            let args = json!({ "user": user, "path": "big", "source": staged });
            begin("host.home.write", args)
        };
        let delete = || begin("host.user.delete", json!({ "name": "kd_alice" }));
        for copy in [&read as &dyn Fn(&str) -> Call, &write] {
            let copying = poll(&mut copy("kd_alice")).unwrap();
            assert!(poll(&mut read("kd_alice")).is_none());
            assert!(poll(&mut write("kd_alice")).is_none());
            assert!(poll(&mut copy("kd_bob")).is_some());
            assert!(poll(&mut begin("host.home.list", json!({}))).is_some());
            let mut deletion = delete();
            assert!(poll(&mut deletion).is_none());
            assert!(poll(&mut begin("host.user.modify", json!({}))).is_some());
            drop(copying);
            let deleting = poll(&mut deletion).unwrap();
            assert!(poll(&mut copy("kd_alice")).is_none());
            drop(deleting);
            assert!(poll(&mut copy("kd_alice")).is_some());
        }
    }

    #[test]
    fn a_deletion_of_an_account_waits_for_a_running_list_of_a_home_and_the_next_list_waits_behind_it()
     {
        let dir = tempfile::tempdir().unwrap();
        let getent = dir.path().join("getent");
        write_tool(&getent, "#!/bin/sh\nexit 2\n");
        let policy = Policy::parse(&format!(
            "policy:\n  uid_range: {{ from: 100000, to: 100009 }}\n  products:\n    demo: {{ user_prefix: kd_ }}\n  tools: {{ getent: {} }}\n",
            getent.display()
        ))
        .unwrap();
        let context = Context::new(policy, 0, PathBuf::new());
        let begin = |op: &str| {
            let request = json!({
                "id": 1,
                "op": op,
                "actor": { "login": "alice", "level": "user" },
                "request_id": "r",
                "product": "demo",
                "args": { "name": "kd_alice" },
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
