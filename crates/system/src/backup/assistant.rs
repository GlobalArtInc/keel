use std::fmt::Display;
use std::fs;
use std::io::ErrorKind;

use keel_sdk::chrono::{DateTime, TimeDelta, Utc};
use keel_sdk::prelude::*;
use keel_sdk::system::Backups;
use rustix::fs::statvfs;

use super::list::is_archive_name;
use super::schedule::archive;

pub const ERROR_RECENT: &str = "backup.error.recent";
pub const ERROR_DAILY: &str = "backup.error.daily";
pub const ERROR_SPACE: &str = "backup.error.space";
pub const ERROR_UNMEASURED: &str = "backup.error.unmeasured";

const GAP: TimeDelta = TimeDelta::hours(1);
const DAY: TimeDelta = TimeDelta::hours(24);
const BY_HAND_A_DAY: usize = 3;
const ROOM: u64 = 2;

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
    match refusal(&seen, now, free) {
        None => Ok(Before::Proceed),
        Some(ERROR_UNMEASURED) => Err(KeelError::unavailable(ERROR_UNMEASURED)),
        Some(key) => Err(KeelError::conflict(key)),
    }
}

fn refusal(seen: &[Seen], now: DateTime<Utc>, free: u64) -> Option<&'static str> {
    let Some(newest) = seen.iter().max_by_key(|one| one.at) else {
        return Some(ERROR_UNMEASURED);
    };
    if now - newest.at <= GAP {
        return Some(ERROR_RECENT);
    }
    let by_hand = seen
        .iter()
        .filter(|one| one.by_hand && now - one.at <= DAY)
        .count();
    if by_hand >= BY_HAND_A_DAY {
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
            (vec![seen(61, false)], 200, None),
            (vec![seen(61, false)], 199, Some(ERROR_SPACE)),
            (with(seen(day, true)), 200, Some(ERROR_DAILY)),
            (with(seen(day + 1, true)), 200, None),
            (with(seen(180, false)), 200, None),
        ] {
            assert_eq!(refusal(&archives, now, free), expected);
        }
    }
}
