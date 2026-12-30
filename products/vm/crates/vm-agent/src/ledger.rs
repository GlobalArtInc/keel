use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json::{self, Map};
use rand::TryRng;
use rand::rngs::SysRng;
use sha2::Sha256;

use crate::errors::{BUSY, DAMAGED, EXISTS, IO, UNAVAILABLE, passing};
use crate::files::{Content, Folder, file};
use crate::policy::NodePolicy;

const OPERATIONS: &str = "operations";
const KEY: &str = "key";
const KEY_LENGTH: usize = 32;
const VERSION: u32 = 1;
pub(crate) const KEPT_DAYS: u64 = 7;
const KEPT: Duration = Duration::from_secs(KEPT_DAYS * 24 * 60 * 60);
const CHECKED_APART: [&str; 2] = ["vm.image.", "vm.job."];
const SWEEP_LIMIT: usize = 16;

pub struct Ledger<'a> {
    entries: Folder,
    at_work: &'a AtWork,
}

#[derive(Clone, Default)]
pub struct AtWork(Arc<Shared>);

#[derive(Default)]
struct Shared {
    numbers: Mutex<BTreeSet<Id>>,
    key: Mutex<()>,
}

struct Turn<'a> {
    at_work: &'a AtWork,
    number: Id,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Unfinished {
    pub(crate) until: BTreeMap<Id, DateTime<Utc>>,
    pub(crate) unread: BTreeSet<Id>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
struct Entry {
    version: u32,
    op: String,
    digest: String,
    outcome: Outcome,
    at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
enum Outcome {
    Started,
    Done(Value),
    Refused { key: String, detail: String },
}

impl<'a> Ledger<'a> {
    pub fn of(policy: &NodePolicy, at_work: &'a AtWork) -> Self {
        Self {
            entries: Folder::of(policy, OPERATIONS),
            at_work,
        }
    }

    pub fn once<A, R>(
        &self,
        number: Id,
        op: &str,
        args: &A,
        act: impl FnOnce() -> Result<R, AgentOpError>,
    ) -> Result<R, AgentOpError>
    where
        A: Serialize,
        R: Serialize + DeserializeOwned,
    {
        let _turn = self.at_work.turn(number)?;
        let digest = self.digest(number, op, args)?;
        match self.entry(number)? {
            Some(entry) if entry.op != op || entry.digest != digest => {
                return Err(AgentOpError::new(
                    EXISTS,
                    format!("the number {number} belongs to another call"),
                ));
            }
            Some(Entry { outcome, .. }) => match outcome {
                Outcome::Started => {}
                Outcome::Done(result) => match serde_json::from_value(result) {
                    Ok(result) => return Ok(result),
                    Err(_) => {
                        tracing::warn!(%number, op, "the recorded answer is not one of this operation, it is done again");
                    }
                },
                Outcome::Refused { key, detail } => return Err(AgentOpError::new(&key, detail)),
            },
            None => {
                self.sweep();
                self.write(number, op, &digest, Outcome::Started)?;
            }
        }
        let answer = act();
        let outcome = match &answer {
            Ok(result) => serde_json::to_value(result)
                .map(Outcome::Done)
                .map_err(|error| AgentOpError::new(IO, error.to_string()))?,
            Err(error) if !for_good(error.key()) => return answer,
            Err(error) => Outcome::of(error),
        };
        if let Err(error) = self.write(number, op, &digest, outcome) {
            tracing::error!(%number, op, %error, "the end of an operation is not recorded, a repeat does it again");
        }
        answer
    }

    pub(crate) fn close(
        &self,
        number: Id,
        op: &str,
        refusal: &AgentOpError,
    ) -> Result<(), AgentOpError> {
        match self.entry(number)? {
            Some(entry) if entry.op == op && !matches!(entry.outcome, Outcome::Refused { .. }) => {
                self.write(number, op, &entry.digest, Outcome::of(refusal))
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn unfinished(&self) -> Result<Unfinished, AgentOpError> {
        let now = Utc::now();
        let mut unfinished = Unfinished::default();
        for number in self.entries.ids()? {
            let Some(entry) = self.entry(number)? else {
                unfinished.unread.insert(number);
                continue;
            };
            if !entry.is_waited_for() {
                continue;
            }
            match entry.kept_until() {
                Some(until) if until < now => {}
                Some(until) => {
                    unfinished.until.insert(number, until);
                }
                None => {
                    unfinished.unread.insert(number);
                }
            }
        }
        Ok(unfinished)
    }

    fn entry(&self, number: Id) -> Result<Option<Entry>, AgentOpError> {
        let read = match self.entries.read(&file(number))? {
            Content::Absent => return Ok(None),
            Content::Whole(bytes) => serde_json::from_slice::<Entry>(&bytes)
                .map_err(|error| error.to_string())
                .and_then(|entry| {
                    if entry.version == VERSION {
                        Ok(entry)
                    } else {
                        Err(format!("the version {} is not known", entry.version))
                    }
                }),
            Content::Damaged(reason) => Err(reason),
        };
        match read {
            Ok(entry) => Ok(Some(entry)),
            Err(reason) => {
                tracing::warn!(%number, reason, "the entry of an operation cannot be read, it counts as begun");
                Ok(None)
            }
        }
    }

    fn write(
        &self,
        number: Id,
        op: &str,
        digest: &str,
        outcome: Outcome,
    ) -> Result<(), AgentOpError> {
        let entry = Entry {
            version: VERSION,
            op: op.to_owned(),
            digest: digest.to_owned(),
            outcome,
            at: Utc::now(),
        };
        let bytes =
            serde_json::to_vec(&entry).map_err(|error| AgentOpError::new(IO, error.to_string()))?;
        self.entries.write(&file(number), &bytes)
    }

    fn sweep(&self) {
        if let Err(error) = self.entries.sweep(KEPT, SWEEP_LIMIT) {
            tracing::warn!(%error, "the old entries of the operations stay");
        }
    }

    fn digest(&self, number: Id, op: &str, args: &impl Serialize) -> Result<String, AgentOpError> {
        let failed = || AgentOpError::new(IO, "the arguments of the operation have no digest");
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key()?).map_err(|_| failed())?;
        let args = serde_json::to_value(args).map_err(|_| failed())?;
        mac.update(format!("{number} {op} {}", plain(args)).as_bytes());
        let digest = mac.finalize().into_bytes();
        Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    fn key(&self) -> Result<[u8; KEY_LENGTH], AgentOpError> {
        let _alone = held(&self.at_work.0.key);
        let damaged = || {
            AgentOpError::new(
                IO,
                "the state of the node, operations: the key of the digests is damaged",
            )
        };
        match self.entries.read(KEY)? {
            Content::Whole(bytes) => bytes.try_into().map_err(|_| damaged()),
            Content::Damaged(_) => Err(damaged()),
            Content::Absent => {
                let mut key = [0_u8; KEY_LENGTH];
                SysRng
                    .try_fill_bytes(&mut key)
                    .map_err(|error| AgentOpError::new(IO, error.to_string()))?;
                self.entries.write(KEY, &key)?;
                Ok(key)
            }
        }
    }
}

impl Outcome {
    fn of(refusal: &AgentOpError) -> Self {
        Self::Refused {
            key: refusal.key().to_owned(),
            detail: refusal.detail().to_owned(),
        }
    }
}

impl Entry {
    fn is_waited_for(&self) -> bool {
        matches!(self.outcome, Outcome::Started)
            && !CHECKED_APART.iter().any(|kind| self.op.starts_with(kind))
    }

    fn kept_until(&self) -> Option<DateTime<Utc>> {
        let kept = TimeDelta::from_std(KEPT).ok()?;
        self.at.checked_add_signed(kept)
    }
}

impl AtWork {
    fn turn(&self, number: Id) -> Result<Turn<'_>, AgentOpError> {
        if held(&self.0.numbers).insert(number) {
            Ok(Turn {
                at_work: self,
                number,
            })
        } else {
            Err(AgentOpError::new(
                BUSY,
                format!("a call with the number {number} is at work"),
            ))
        }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        held(&self.at_work.0.numbers).remove(&self.number);
    }
}

fn for_good(key: &str) -> bool {
    !passing(key) && !matches!(key, IO | DAMAGED | UNAVAILABLE)
}

fn plain(value: Value) -> Value {
    match value {
        Value::Object(fields) => {
            let mut fields: Vec<(String, Value)> = fields
                .into_iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(name, value)| (name, plain(value)))
                .collect();
            fields.sort_unstable_by(|(one, _), (other, _)| one.cmp(other));
            Value::Object(Map::from_iter(fields))
        }
        Value::Array(items) => Value::Array(items.into_iter().map(plain).collect()),
        other => other,
    }
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::cell::Cell;
    use std::fs::{self, File};
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::time::SystemTime;

    use super::*;
    use crate::files::power;
    use crate::scope::Site;

    const OP: &str = "vm.test.do";
    const SECRET: &str = "hunter2-hunter2";

    #[derive(Default)]
    struct Node {
        at_work: AtWork,
        runs: Cell<usize>,
    }

    impl Node {
        fn call(
            &self,
            site: &Site,
            number: Id,
            args: Value,
            answer: Result<u32, AgentOpError>,
        ) -> Result<u32, AgentOpError> {
            Ledger::of(&site.policy(), &self.at_work).once(number, OP, &args, || {
                self.runs.set(self.runs.get() + 1);
                answer
            })
        }
    }

    fn entry(site: &Site, number: Id) -> PathBuf {
        site.path("agent/vm/operations").join(file(number))
    }

    fn refused(key: &str) -> Result<u32, AgentOpError> {
        Err(AgentOpError::new(key, "no"))
    }

    #[test]
    fn a_success_and_a_final_refusal_are_answered_again_without_being_done_again() {
        let site = Site::new();
        let node = Node::default();
        for answer in [Ok(7), refused("host.error.policy")] {
            let number = Id::generate();
            node.runs.set(0);
            assert_eq!(node.call(&site, number, json!({}), answer.clone()), answer);
            let written = site.files("operations");
            for again in [Ok(8), refused("host.error.busy")] {
                assert_eq!(node.call(&site, number, json!({}), again), answer);
            }
            assert_eq!(node.runs.get(), 1);
            assert_eq!(site.files("operations"), written);
        }
    }

    #[test]
    fn an_error_that_passes_or_that_a_human_mends_is_not_kept_and_the_number_is_done_again() {
        let site = Site::new();
        let node = Node::default();
        let number = Id::generate();
        for key in [
            "host.error.unreachable",
            "host.error.timeout",
            "host.error.busy",
            "host.error.frame",
            "host.error.io",
            "host.error.unavailable",
            "vm.machine.error.damaged",
        ] {
            let answer = node.call(&site, number, json!({}), refused(key));
            assert_eq!(answer, refused(key));
        }
        assert_eq!(node.call(&site, number, json!({}), Ok(7)), Ok(7));
        assert_eq!(node.runs.get(), 8);
    }

    #[test]
    fn a_closed_call_is_refused_unless_it_was_before_and_one_of_another_kind_is_left_alone() {
        let site = Site::new();
        let policy = site.policy();
        let at_work = AtWork::default();
        let ledger = Ledger::of(&policy, &at_work);
        let gone = AgentOpError::new("vm.set.error.gone", "it was dropped");
        for (op, answer, expected) in [
            (OP, refused("host.error.busy"), Err(gone.clone())),
            (OP, Ok(7), Err(gone.clone())),
            (
                OP,
                refused("host.error.policy"),
                refused("host.error.policy"),
            ),
            ("vm.test.other", Ok(7), Ok(7)),
        ] {
            let number = Id::generate();
            let first = ledger.once(number, op, &json!({}), || answer.clone());
            assert_eq!(first, answer);
            ledger.close(number, OP, &gone).unwrap();
            let again = ledger.once(number, op, &json!({}), || Ok(8));
            assert_eq!(again, expected);
        }
        assert_eq!(ledger.unfinished(), Ok(Unfinished::default()));
        let written = site.files("operations");
        ledger.close(Id::generate(), OP, &gone).unwrap();
        assert_eq!(site.files("operations"), written);
    }

    #[test]
    fn a_number_belongs_to_one_call_and_an_absent_field_equals_an_empty_one() {
        let site = Site::new();
        let node = Node::default();
        let number = Id::generate();
        let args = json!({ "a": 1, "list": [{ "b": null, "c": 2 }] });
        node.call(&site, number, args, Ok(7)).unwrap();
        let same = json!({ "later": null, "list": [{ "c": 2 }], "a": 1 });
        assert_eq!(node.call(&site, number, same.clone(), Ok(8)), Ok(7));
        let other = node.call(&site, number, json!({ "a": 2 }), Ok(8));
        assert_eq!(other.unwrap_err().key(), "host.error.exists");
        let ledger = Ledger::of(&site.policy(), &node.at_work);
        let other = ledger.once(number, "vm.test.other", &same, || Ok(8));
        assert_eq!(other.unwrap_err().key(), "host.error.exists");
        assert_eq!(node.runs.get(), 1);
    }

    #[test]
    fn a_power_cut_at_any_step_leaves_a_number_that_can_be_repeated() {
        for steps in 0.. {
            let site = Site::new();
            let number = Id::generate();
            let node = Node::default();
            power::cut_after(steps);
            let first = node.call(&site, number, json!({}), Ok(7));
            let (cut, _) = power::restored();
            assert_eq!(first.is_ok(), node.runs.get() == 1, "{steps}");
            let restarted = Node::default();
            assert_eq!(restarted.call(&site, number, json!({}), Ok(7)), Ok(7));
            assert_eq!(restarted.call(&site, number, json!({}), Ok(8)), Ok(7));
            assert!(restarted.runs.get() <= 1, "{steps}");
            assert_eq!(site.files("operations").len(), 2, "{steps}");
            if !cut {
                assert!(steps > 18, "{steps}");
                assert_eq!(restarted.runs.get(), 0);
                break;
            }
        }
    }

    #[test]
    fn an_entry_that_cannot_be_read_counts_as_begun_and_not_as_done() {
        let site = Site::new();
        let node = Node::default();
        let number = Id::generate();
        node.call(&site, number, json!({}), Ok(7)).unwrap();
        let path = entry(&site, number);
        let whole = fs::read(&path).unwrap();
        for length in 0..whole.len() {
            fs::write(&path, &whole[..length]).unwrap();
            node.runs.set(0);
            assert_eq!(node.call(&site, number, json!({}), Ok(8)), Ok(8));
            assert_eq!(node.runs.get(), 1, "{length}");
        }
        let elsewhere = site.path("elsewhere");
        fs::write(&elsewhere, &whole).unwrap();
        fs::remove_file(&path).unwrap();
        symlink(&elsewhere, &path).unwrap();
        assert_eq!(node.call(&site, number, json!({}), Ok(9)), Ok(9));
        assert!(!path.is_symlink());
        assert_eq!(fs::read(&elsewhere).unwrap(), whole);
    }

    #[test]
    fn an_entry_goes_after_seven_days_and_at_most_sixteen_go_at_once() {
        let site = Site::new();
        let node = Node::default();
        let day = Duration::from_secs(24 * 60 * 60);
        let aged = |path: PathBuf, days: u32| {
            let then = SystemTime::now() - day * days - Duration::from_secs(60);
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(then)
                .unwrap();
        };
        let numbers: Vec<Id> = (0..18).map(|_| Id::generate()).collect();
        for number in &numbers {
            node.call(&site, *number, json!({}), Ok(7)).unwrap();
        }
        let left = site
            .path("agent/vm/operations")
            .join(format!(".{}.tmp", file(Id::generate())));
        fs::write(&left, "{").unwrap();
        for path in numbers[1..].iter().map(|number| entry(&site, *number)) {
            aged(path, 7);
        }
        aged(left, 7);
        aged(entry(&site, numbers[0]), 6);
        aged(site.path("agent/vm/operations/key"), 400);
        node.call(&site, Id::generate(), json!({}), Ok(7)).unwrap();
        assert_eq!(site.files("operations").len(), 18 + 2 + 1 - 16);
        node.call(&site, Id::generate(), json!({}), Ok(7)).unwrap();
        assert_eq!(site.files("operations").len(), 4);
        node.runs.set(0);
        assert_eq!(node.call(&site, numbers[0], json!({}), Ok(8)), Ok(7));
        assert_eq!(node.call(&site, numbers[1], json!({}), Ok(8)), Ok(8));
        assert_eq!(node.runs.get(), 1);
    }

    #[test]
    fn an_operation_is_waited_for_until_it_ends_or_is_seven_days_old_and_one_on_images_never() {
        let site = Site::new();
        let at_work = AtWork::default();
        let policy = site.policy();
        let ledger = Ledger::of(&policy, &at_work);
        let begun = |op: &str, age: TimeDelta| {
            let number = Id::generate();
            let left = ledger.once(number, op, &json!({}), || refused("host.error.busy"));
            assert_eq!(left, refused("host.error.busy"));
            let path = entry(&site, number);
            let mut written: Entry = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            written.at = Utc::now() - age;
            fs::write(&path, serde_json::to_vec(&written).unwrap()).unwrap();
            (number, written.at + TimeDelta::days(7))
        };
        let week = TimeDelta::days(7);
        let waited = begun("vm.machine.put", week - TimeDelta::minutes(1));
        begun("vm.machine.put", week + TimeDelta::minutes(1));
        begun("vm.image.publish", TimeDelta::zero());
        begun("vm.job.start", TimeDelta::zero());
        let unread = begun("vm.job.start", week * 2).0;
        fs::write(entry(&site, unread), "{").unwrap();
        let expected = Unfinished {
            until: BTreeMap::from([waited]),
            unread: BTreeSet::from([unread]),
        };
        assert_eq!(ledger.unfinished(), Ok(expected));
    }

    #[test]
    fn a_journal_holds_no_argument_and_a_digest_nobody_can_guess_without_the_key_of_the_node() {
        let site = Site::new();
        let node = Node::default();
        let args = json!({ "password": SECRET });
        let digest = |site: &Site, number| {
            let ledger = Ledger::of(&site.policy(), &node.at_work);
            ledger.digest(number, OP, &args).unwrap()
        };
        let number = Id::generate();
        for answer in [Ok(7), refused("host.error.policy")] {
            drop(node.call(&site, Id::generate(), args.clone(), answer));
        }
        for (name, bytes) in site.files("operations") {
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains(SECRET), "{name}: {text}");
        }
        assert_eq!(digest(&site, number), digest(&site, number));
        assert_ne!(digest(&site, number), digest(&site, Id::generate()));
        assert_ne!(digest(&site, number), digest(&Site::new(), number));
        let key = site.path("agent/vm/operations/key");
        fs::write(&key, "short").unwrap();
        let refused = node.call(&site, number, args.clone(), Ok(7)).unwrap_err();
        assert_eq!(refused.key(), "host.error.io");
        assert_eq!(fs::read(&key).unwrap(), b"short");
    }

    #[test]
    fn a_number_at_work_is_busy_and_free_again_whatever_became_of_the_work() {
        let site = Site::new();
        let node = Node::default();
        let number = Id::generate();
        let ledger = Ledger::of(&site.policy(), &node.at_work);
        let within = ledger.once(number, OP, &json!({}), || {
            node.call(&site, number, json!({}), Ok(8))
        });
        assert_eq!(within.unwrap_err().key(), "host.error.busy");
        let fallen = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            ledger.once(number, OP, &json!({}), || -> Result<u32, AgentOpError> {
                panic!("the work fell")
            })
        }));
        assert!(fallen.is_err());
        assert_eq!(node.call(&site, number, json!({}), Ok(7)), Ok(7));
    }
}
