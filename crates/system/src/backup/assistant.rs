use std::fmt::Display;
use std::fs;
use std::io::ErrorKind;

use keel_sdk::chrono::{DateTime, TimeDelta, Utc};
use keel_sdk::prelude::*;
use keel_sdk::system::Backups;
use rustix::fs::statvfs;

use super::CREATE;
use super::list::is_archive_name;
use super::schedule::archive;
use crate::tasks::api::{Attempt, attempts_of_assistants};

pub const ERROR_RECENT: &str = "backup.error.recent";
pub const ERROR_DAILY: &str = "backup.error.daily";
pub const ERROR_SPACE: &str = "backup.error.space";
pub const ERROR_UNMEASURED: &str = "backup.error.unmeasured";

const GAP: TimeDelta = TimeDelta::hours(1);
const DAY: TimeDelta = TimeDelta::hours(24);
const MOST_A_DAY: usize = 3;
const ROOM: u64 = 10;

#[derive(Clone, Copy)]
struct Seen {
    at: DateTime<Utc>,
    bytes: u64,
    by_hand: bool,
}

pub(super) async fn spare_the_disk(call: Call<Value>) -> Result<Before> {
    if !call.principal().is_assistant() {
        return Ok(Before::Proceed);
    }
    let backups = call.require::<dyn Backups>()?;
    let seen = archives(backups.as_ref(), call.db()).await?;
    let room = statvfs(backups.directory().as_path()).map_err(unmeasured)?;
    let free = room.f_bavail.saturating_mul(room.f_frsize);
    let now = call.require::<dyn Clock>()?.now();
    let own = call.task().map(|task| task.id().to_string());
    let tried = tried(call.db(), own.as_deref(), now).await?;
    match refusal(&seen, &tried, now, free) {
        None => Ok(Before::Proceed),
        Some(ERROR_UNMEASURED) => Err(KeelError::unavailable(ERROR_UNMEASURED)),
        Some(key) => Err(KeelError::conflict(key)),
    }
}

async fn tried(db: &Db, own: Option<&str>, now: DateTime<Utc>) -> Result<Vec<DateTime<Utc>>> {
    let attempts = attempts_of_assistants(db, CREATE, now - DAY)
        .await
        .map_err(unmeasured)?;
    Ok(moments(&attempts, own, now))
}

fn moments(attempts: &[Attempt], own: Option<&str>, now: DateTime<Utc>) -> Vec<DateTime<Utc>> {
    attempts
        .iter()
        .filter(|one| own.is_none_or(|own| one.task != own && one.started_at.is_some()))
        .map(|one| match one.started_at {
            _ if one.is_open => now,
            Some(started_at) => started_at,
            None => one.queued_at,
        })
        .collect()
}

fn refusal(
    seen: &[Seen],
    tried: &[DateTime<Utc>],
    now: DateTime<Utc>,
    free: u64,
) -> Option<&'static str> {
    let Some(newest) = seen.iter().max_by_key(|one| one.at) else {
        return Some(ERROR_UNMEASURED);
    };
    let is_within = |at: DateTime<Utc>, span: TimeDelta| now - at <= span;
    if is_within(newest.at, GAP) || tried.iter().any(|at| is_within(*at, GAP)) {
        return Some(ERROR_RECENT);
    }
    let by_hand = seen
        .iter()
        .filter(|one| one.by_hand && is_within(one.at, DAY))
        .count();
    let tried = tried.iter().filter(|at| is_within(**at, DAY)).count();
    if by_hand >= MOST_A_DAY || tried >= MOST_A_DAY {
        return Some(ERROR_DAILY);
    }
    (free < newest.bytes.saturating_mul(ROOM)).then_some(ERROR_SPACE)
}

async fn archives(backups: &dyn Backups, db: &Db) -> Result<Vec<Seen>> {
    let directory = backups.directory();
    let mut scheduled = archive::all(db).await?;
    let mut seen = Vec::new();
    for (file, bytes) in files(backups)? {
        let own = scheduled
            .iter()
            .position(|row| row.file == file && row.is_of(bytes));
        seen.push(match own {
            Some(own) => Seen {
                at: scheduled.swap_remove(own).created_at,
                bytes,
                by_hand: false,
            },
            None => Seen {
                at: backups
                    .inspect(&directory.join(&file))
                    .await
                    .map_err(unmeasured)?
                    .at,
                bytes,
                by_hand: true,
            },
        });
    }
    for row in scheduled {
        seen.push(Seen {
            at: row.created_at,
            bytes: u64::try_from(row.bytes).map_err(unmeasured)?,
            by_hand: false,
        });
    }
    Ok(seen)
}

fn files(backups: &dyn Backups) -> Result<Vec<(String, u64)>> {
    let entries = match fs::read_dir(backups.directory()) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(unmeasured(error)),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(unmeasured)?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if is_archive_name(&name) && entry.file_type().map_err(unmeasured)?.is_file() {
            files.push((name, entry.metadata().map_err(unmeasured)?.len()));
        }
    }
    Ok(files)
}

fn unmeasured(cause: impl Display) -> KeelError {
    tracing::warn!(error = %cause, "a backup asked for by an assistant cannot be measured against the disk");
    KeelError::unavailable(ERROR_UNMEASURED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_assistant_backup_waits_for_age_count_room_and_something_to_measure() {
        let now: DateTime<Utc> = "2026-09-21T12:00:00Z".parse().expect("an instant");
        let seen = |minutes: i64, by_hand: bool| Seen {
            at: now - TimeDelta::minutes(minutes),
            bytes: 100,
            by_hand,
        };
        let day = 24 * 60;
        let two = [seen(61, true), seen(120, true)];
        let with = |third: Seen| vec![two[0], two[1], third];
        for (archives, free, expected) in [
            (Vec::new(), u64::MAX, Some(ERROR_UNMEASURED)),
            (vec![seen(60, false)], u64::MAX, Some(ERROR_RECENT)),
            (vec![seen(-5, false)], u64::MAX, Some(ERROR_RECENT)),
            (vec![seen(61, false)], 1000, None),
            (vec![seen(61, false)], 999, Some(ERROR_SPACE)),
            (with(seen(day, true)), 1000, Some(ERROR_DAILY)),
            (with(seen(day + 1, true)), 1000, None),
            (with(seen(180, false)), 1000, None),
        ] {
            assert_eq!(refusal(&archives, &[], now, free), expected);
        }
        let old = [seen(2 * day, true)];
        for (minutes, expected) in [
            (vec![60], Some(ERROR_RECENT)),
            (vec![61, 120], None),
            (vec![61, 120, day], Some(ERROR_DAILY)),
            (vec![61, 120, day + 1], None),
        ] {
            let tried: Vec<_> = minutes
                .into_iter()
                .map(|minutes| now - TimeDelta::minutes(minutes))
                .collect();
            assert_eq!(refusal(&old, &tried, now, 1000), expected);
        }
    }

    #[test]
    fn an_attempt_counts_in_any_state_and_at_its_start_a_task_passes_over_itself_and_the_queue() {
        let now: DateTime<Utc> = "2026-09-21T12:00:00Z".parse().expect("an instant");
        let before = |hours: i64| now - TimeDelta::hours(hours);
        let attempt = |task: &str, started_at: Option<i64>, is_open: bool| Attempt {
            task: task.to_owned(),
            queued_at: before(5),
            started_at: started_at.map(before),
            is_open,
        };
        let attempts = [
            attempt("queued", None, true),
            attempt("running", Some(4), true),
            attempt("ended", Some(3), false),
            attempt("cancelled", None, false),
        ];
        assert_eq!(
            moments(&attempts, None, now),
            [now, now, before(3), before(5)]
        );
        assert_eq!(moments(&attempts, Some("running"), now), [before(3)]);
    }
}
