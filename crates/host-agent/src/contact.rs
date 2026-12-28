use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use chrono::serde::ts_milliseconds_option;
use chrono::{DateTime, Utc};
use rustix::fs::fsync;
use serde::{Deserialize, Serialize};

use crate::ops;
use crate::protocol::{ERROR_IO, Failure};
use crate::state;

const FILE: &str = "contact.json";
const VERSION: u32 = 1;
const WRITTEN_EVERY: Duration = Duration::from_secs(60);
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";
const UPTIME: &str = "/proc/uptime";

pub(crate) struct Moment {
    pub(crate) boot: Option<String>,
    pub(crate) uptime: Option<Duration>,
    at: DateTime<Utc>,
    instant: Instant,
}

impl Moment {
    pub(crate) fn now() -> Self {
        let read = |path: &str| fs::read_to_string(path).ok();
        Self {
            boot: read(BOOT_ID)
                .map(|id| id.trim().to_owned())
                .filter(|id| !id.is_empty()),
            uptime: read(UPTIME).as_deref().and_then(uptime),
            at: Utc::now(),
            instant: Instant::now(),
        }
    }

    pub(crate) fn uptime_ms(&self) -> Option<u64> {
        self.uptime
            .and_then(|uptime| u64::try_from(uptime.as_millis()).ok())
    }
}

fn uptime(text: &str) -> Option<Duration> {
    let seconds = text.split_whitespace().next()?.parse::<f64>().ok()?;
    Duration::try_from_secs_f64(seconds).ok()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contact {
    pub recorded_at: Option<DateTime<Utc>>,
    pub age: Option<Duration>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub this_boot: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Seen {
    #[serde(default)]
    recorded_at: Option<i64>,
    #[serde(default)]
    term: Option<i64>,
    #[serde(default)]
    revoked: bool,
}

enum Told {
    Recorded { at: DateTime<Utc>, term: i64 },
    Revoked,
}

impl Seen {
    fn told(&self) -> Result<Told, Failure> {
        match (self.revoked, self.recorded_at, self.term) {
            (true, None, None) => Ok(Told::Revoked),
            (false, Some(at), Some(term)) if at >= 0 && term >= 0 => {
                DateTime::from_timestamp_millis(at)
                    .map(|at| Told::Recorded { at, term })
                    .ok_or_else(|| Failure::args("recordedAt is not a time in milliseconds"))
            }
            (false, Some(_), Some(_)) => Err(Failure::args("recordedAt or term is negative")),
            _ => Err(Failure::args(
                "the panel tells either recordedAt and term or that the node is revoked",
            )),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    version: u32,
    #[serde(with = "ts_milliseconds_option")]
    recorded_at: Option<DateTime<Utc>>,
    boot_id: Option<String>,
    uptime_ms: Option<u64>,
    term: Option<i64>,
    #[serde(with = "ts_milliseconds_option")]
    revoked_at: Option<DateTime<Utc>>,
}

impl Record {
    fn after(last: Option<&Self>, told: &Told, now: &Moment) -> Self {
        match told {
            Told::Recorded { at, term } => Self {
                version: VERSION,
                recorded_at: Some(*at),
                boot_id: now.boot.clone(),
                uptime_ms: now.uptime_ms(),
                term: Some(*term),
                revoked_at: None,
            },
            Told::Revoked => {
                let last = last.cloned().unwrap_or_default();
                Self {
                    version: VERSION,
                    revoked_at: last.revoked_at.or(Some(now.at)),
                    ..last
                }
            }
        }
    }

    fn contact(&self, now: &Moment) -> Contact {
        let this_boot = self.boot_id.is_some() && self.boot_id == now.boot;
        let age = if this_boot {
            now.uptime_ms()
                .zip(self.uptime_ms)
                .and_then(|(now, then)| now.checked_sub(then))
                .map(Duration::from_millis)
        } else {
            self.recorded_at
                .and_then(|then| now.at.signed_duration_since(then).to_std().ok())
        };
        Contact {
            recorded_at: self.recorded_at,
            age,
            revoked_at: self.revoked_at,
            this_boot,
        }
    }

    fn read(path: &Path) -> Result<Option<Self>, Failure> {
        let Some(content) = ops::kept(path)? else {
            return Ok(None);
        };
        let invalid =
            |detail: String| Failure::new(ERROR_IO, format!("{}: {detail}", path.display()));
        let record: Self =
            serde_json::from_slice(&content).map_err(|error| invalid(error.to_string()))?;
        if record.version == VERSION {
            Ok(Some(record))
        } else {
            Err(invalid(format!(
                "the version {} is not known",
                record.version
            )))
        }
    }
}

#[derive(Default)]
struct Written {
    at: Option<Instant>,
    revoked: bool,
}

pub(crate) struct Contacts {
    state: PathBuf,
    last: Mutex<Option<Record>>,
    written: Mutex<Written>,
    is_lifting_untold: AtomicBool,
}

impl Contacts {
    pub(crate) fn of(state: &Path) -> Self {
        Self {
            state: state.to_owned(),
            last: Mutex::default(),
            written: Mutex::default(),
            is_lifting_untold: AtomicBool::new(false),
        }
    }

    pub(crate) fn state(&self) -> &Path {
        &self.state
    }

    pub(crate) fn recall(&self) {
        let kept = state::opened(&self.state).and_then(|dir| match dir {
            Some(_) => Record::read(&self.state.join(FILE)),
            None => Ok(None),
        });
        match kept {
            Ok(record) => *locked(&self.last) = record,
            Err(failure) => tracing::error!(
                detail = %failure.detail,
                "the last contact with the panel cannot be read; the agent goes on as if there had been none"
            ),
        }
    }

    pub(crate) fn last(&self, now: impl FnOnce() -> Moment) -> Option<Contact> {
        locked(&self.last)
            .as_ref()
            .map(|record| record.contact(&now()))
    }

    pub(crate) fn seen(&self, seen: &Seen, now: &Moment) -> Result<bool, Failure> {
        let told = seen.told()?;
        {
            let mut last = locked(&self.last);
            let record = Record::after(last.as_ref(), &told, now);
            if record.revoked_at.is_none()
                && last.as_ref().is_some_and(|last| last.revoked_at.is_some())
            {
                self.is_lifting_untold.store(true, Ordering::SeqCst);
            }
            *last = Some(record);
        }
        self.kept(now)?;
        let is_recorded = matches!(told, Told::Recorded { .. });
        Ok(is_recorded && self.is_lifting_untold.swap(false, Ordering::SeqCst))
    }

    fn kept(&self, now: &Moment) -> Result<(), Failure> {
        let mut written = locked(&self.written);
        let Some(record) = locked(&self.last).clone() else {
            return Ok(());
        };
        let revoked = record.revoked_at.is_some();
        let fresh = written
            .at
            .is_some_and(|at| now.instant.saturating_duration_since(at) < WRITTEN_EVERY);
        if fresh && written.revoked == revoked {
            return Ok(());
        }
        self.write(&record)?;
        *written = Written {
            at: Some(now.instant),
            revoked,
        };
        Ok(())
    }

    fn write(&self, record: &Record) -> Result<(), Failure> {
        let dir = state::made(&self.state)?;
        let content = serde_json::to_vec(record)
            .map_err(|error| Failure::new(ERROR_IO, format!("{FILE}: {error}")))?;
        ops::keep(&self.state.join(FILE), &content)?;
        fsync(&dir).map_err(|errno| Failure::io(self.state.display(), &io::Error::from(errno)))
    }
}

pub fn last_contact(state: &Path) -> Result<Option<Contact>, Failure> {
    let record = Record::read(&state.join(FILE))?;
    Ok(record.map(|record| record.contact(&Moment::now())))
}

fn locked<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use serde_json::{Value, json};

    use super::*;
    use crate::protocol::{ERROR_ARGS, ERROR_POLICY};

    const RECORDED: i64 = 1_800_000_000_000;

    fn moment(boot: &str, uptime: u64, clock: i64, instant: Instant) -> Moment {
        Moment {
            boot: (!boot.is_empty()).then(|| boot.to_owned()),
            uptime: Some(Duration::from_secs(uptime)),
            at: DateTime::from_timestamp_millis(RECORDED + clock * 1000).unwrap(),
            instant,
        }
    }

    fn at(uptime: u64, start: Instant) -> Moment {
        moment("a", uptime, 0, start + Duration::from_secs(uptime))
    }

    fn seen(told: Value) -> Seen {
        serde_json::from_value(told).unwrap()
    }

    fn recorded(at: i64) -> Seen {
        seen(json!({ "recordedAt": at, "term": 3, "later": 1 }))
    }

    fn file(state: &Path) -> Value {
        serde_json::from_slice(&fs::read(state.join(FILE)).unwrap()).unwrap()
    }

    #[test]
    fn the_age_of_a_contact_is_read_from_the_uptime_of_one_boot_and_from_the_clock_across_two() {
        let dir = tempfile::tempdir().unwrap();
        let start = Instant::now();
        for (then, now, age, this_boot) in [
            (("a", 100, 0), ("a", 142, -900), Some(42), true),
            (("a", 100, 0), ("a", 99, 900), None, true),
            (("a", 100, 0), ("b", 5, 900), Some(900), false),
            (("a", 100, 0), ("b", 5, -900), None, false),
            (("", 100, 0), ("", 142, 900), Some(900), false),
        ] {
            let contacts = Contacts::of(dir.path());
            let of = |(boot, uptime, clock)| moment(boot, uptime, clock, start);
            contacts.seen(&recorded(RECORDED), &of(then)).unwrap();
            let expected = Contact {
                recorded_at: DateTime::from_timestamp_millis(RECORDED),
                age: age.map(Duration::from_secs),
                revoked_at: None,
                this_boot,
            };
            assert_eq!(
                contacts.last(|| of(now)),
                Some(expected),
                "{then:?} {now:?}"
            );
        }
    }

    #[test]
    fn a_revocation_keeps_its_first_time_until_the_panel_records_the_node_again() {
        let dir = tempfile::tempdir().unwrap();
        let start = Instant::now();
        let contacts = Contacts::of(dir.path());
        let revoked = seen(json!({ "revoked": true }));
        let revoked_at = |clock| {
            contacts
                .last(|| moment("a", 1, clock, start))
                .unwrap()
                .revoked_at
                .map(|at| at.timestamp_millis() - RECORDED)
        };
        contacts.seen(&revoked, &moment("a", 1, 7, start)).unwrap();
        contacts.seen(&revoked, &moment("a", 1, 9, start)).unwrap();
        assert_eq!(revoked_at(9), Some(7000));
        contacts
            .seen(&recorded(RECORDED), &moment("a", 1, 10, start))
            .unwrap();
        assert_eq!(revoked_at(10), None);
        assert_eq!(file(dir.path())["revokedAt"], Value::Null);
    }

    #[test]
    fn a_contact_reaches_the_disk_once_a_minute_and_a_revocation_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let start = Instant::now();
        let contacts = Contacts::of(&state);
        contacts.recall();
        assert_eq!(contacts.last(|| at(0, start)), None);
        for (uptime, told, on_disk) in [
            (100, recorded(RECORDED), RECORDED),
            (159, recorded(RECORDED + 59_000), RECORDED),
            (160, recorded(RECORDED + 60_000), RECORDED + 60_000),
            (170, recorded(RECORDED + 70_000), RECORDED + 60_000),
            (171, seen(json!({ "revoked": true })), RECORDED + 70_000),
            (172, recorded(RECORDED + 72_000), RECORDED + 72_000),
        ] {
            contacts.seen(&told, &at(uptime, start)).unwrap();
            assert_eq!(file(&state)["recordedAt"], on_disk, "{uptime}");
        }
        assert_eq!(
            file(&state),
            json!({
                "version": 1,
                "recordedAt": RECORDED + 72_000,
                "bootId": "a",
                "uptimeMs": 172_000,
                "term": 3,
                "revokedAt": null,
            })
        );
        let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o777;
        assert_eq!((mode(&state), mode(&state.join(FILE))), (0o700, 0o600));
        let restarted = Contacts::of(&state);
        restarted.recall();
        let contact = restarted
            .last(|| {
                assert!(restarted.last.try_lock().is_err());
                at(180, start)
            })
            .unwrap();
        assert_eq!(contact.age, Some(Duration::from_secs(8)));
    }

    #[test]
    fn a_contact_the_disk_refused_is_known_and_written_by_the_next_one() {
        let dir = tempfile::tempdir().unwrap();
        let above = dir.path().join("above");
        let state = above.join("state");
        let start = Instant::now();
        let contacts = Contacts::of(&state);
        let failure = contacts
            .seen(&recorded(RECORDED), &at(100, start))
            .unwrap_err();
        assert_eq!(failure.key, ERROR_IO);
        assert!(contacts.last(|| at(101, start)).is_some());
        fs::create_dir(&above).unwrap();
        contacts.seen(&recorded(RECORDED), &at(101, start)).unwrap();
        assert_eq!(file(&state)["uptimeMs"], 101_000);
    }

    #[test]
    fn a_lifted_revocation_is_told_once_and_only_after_the_disk_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let (state, away) = (dir.path().join("state"), dir.path().join("away"));
        let start = Instant::now();
        let contacts = Contacts::of(&state);
        let revoked = seen(json!({ "revoked": true }));
        let recorded = recorded(RECORDED);
        assert_eq!(contacts.seen(&revoked, &at(1, start)), Ok(false));
        fs::rename(&state, &away).unwrap();
        fs::write(&state, "in the way").unwrap();
        for uptime in [2, 3] {
            let refused = contacts.seen(&recorded, &at(uptime, start));
            assert!(refused.is_err(), "{refused:?}");
        }
        fs::remove_file(&state).unwrap();
        fs::rename(&away, &state).unwrap();
        assert_eq!(contacts.seen(&recorded, &at(4, start)), Ok(true));
        assert_eq!(contacts.seen(&recorded, &at(5, start)), Ok(false));
    }

    #[test]
    fn a_contact_is_kept_only_where_nobody_else_could_have_put_it() {
        let dir = tempfile::tempdir().unwrap();
        let start = Instant::now();
        let state = dir.path().join("state");
        Contacts::of(&state)
            .seen(&recorded(RECORDED), &at(1, start))
            .unwrap();
        let mode = || fs::metadata(&state).unwrap().mode() & 0o777;
        for (bits, trusted) in [(0o755, true), (0o770, false)] {
            let open = || fs::set_permissions(&state, Permissions::from_mode(bits)).unwrap();
            open();
            let contacts = Contacts::of(&state);
            contacts.recall();
            assert_eq!(contacts.last(|| at(2, start)).is_some(), trusted);
            assert_eq!(mode(), if trusted { 0o700 } else { bits });
            open();
            let written = contacts.seen(&recorded(RECORDED), &at(3, start));
            let key = written.err().map(|failure| failure.key);
            assert_eq!(key.as_deref(), (!trusted).then_some(ERROR_POLICY));
            assert_eq!(mode(), if trusted { 0o700 } else { bits });
        }
    }

    #[test]
    fn a_broken_file_is_no_contact_and_the_next_one_replaces_it() {
        let dir = tempfile::tempdir().unwrap();
        let start = Instant::now();
        let whole = json!({
            "version": 1, "recordedAt": RECORDED, "bootId": "a", "uptimeMs": 1, "term": 3,
            "revokedAt": null, "later": 1,
        });
        let mut newer = whole.clone();
        newer["version"] = json!(2);
        for (text, known) in [
            (whole.to_string(), true),
            (newer.to_string(), false),
            (whole.to_string()[..40].to_owned(), false),
            (String::new(), false),
        ] {
            fs::write(dir.path().join(FILE), &text).unwrap();
            let contacts = Contacts::of(dir.path());
            contacts.recall();
            assert_eq!(contacts.last(|| at(2, start)).is_some(), known, "{text}");
            assert_eq!(last_contact(dir.path()).is_ok(), known, "{text}");
            contacts.seen(&recorded(RECORDED), &at(3, start)).unwrap();
            assert_eq!(file(dir.path())["uptimeMs"], 3000);
        }
    }

    #[test]
    fn the_panel_tells_of_one_thing_at_a_time_and_in_whole_milliseconds() {
        let dir = tempfile::tempdir().unwrap();
        for told in [
            json!({}),
            json!({ "recordedAt": RECORDED }),
            json!({ "term": 3 }),
            json!({ "recordedAt": RECORDED, "term": 3, "revoked": true }),
            json!({ "recordedAt": -1, "term": 3 }),
            json!({ "recordedAt": RECORDED, "term": -1 }),
            json!({ "recordedAt": i64::MAX, "term": 3 }),
        ] {
            let contacts = Contacts::of(dir.path());
            let failure = contacts
                .seen(&seen(told.clone()), &at(1, Instant::now()))
                .unwrap_err();
            assert_eq!(failure.key, ERROR_ARGS, "{told}");
            assert_eq!(contacts.last(|| at(1, Instant::now())), None, "{told}");
        }
        assert!(!dir.path().join(FILE).exists());
    }

    #[test]
    fn an_uptime_is_the_first_number_of_its_file() {
        for (text, expected) in [
            ("350735.47 234388.90\n", Some(350_735_470)),
            ("0.00 0.00\n", Some(0)),
            ("", None),
            ("-1 0", None),
            ("later", None),
        ] {
            let read = uptime(text).map(|uptime| uptime.as_millis());
            assert_eq!(read, expected, "{text:?}");
        }
    }
}
