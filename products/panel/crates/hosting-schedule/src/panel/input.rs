use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};

use super::entity::task;
use crate::tasks::{Kind as TaskKind, List, Task};
use crate::when::{self, Unfit};

pub(crate) const NAME_MAX: usize = 100;
pub(crate) const COMMAND_MAX: usize = 4096;
pub(crate) const RUN_MINUTES: u32 = 10;
pub(crate) const RUN_MINUTES_MAX: u32 = 360;
pub(crate) const TELL_AFTER_MAX: u32 = 100;

const COMMAND: &str = "command";
const ADDRESS: &str = "address";
const NAME: &str = "hosting.schedule.error.name";
const EMPTY: &str = "hosting.schedule.error.empty";
const LONG: &str = "hosting.schedule.error.long";
const LINES: &str = "hosting.schedule.error.line";
const NOT_AN_ADDRESS: &str = "hosting.schedule.error.address";
const RUN_TIME: &str = "hosting.schedule.error.run_minutes";
const TELL_AFTER: &str = "hosting.schedule.error.tell_after";
const ROW: &str = "hosting.schedule.error.row";

pub(crate) fn kind_of(name: &str) -> TaskKind {
    if name == ADDRESS {
        TaskKind::Address
    } else {
        TaskKind::Command
    }
}

pub(crate) fn kind_name(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Command => COMMAND,
        TaskKind::Address => ADDRESS,
    }
}

pub(crate) fn name(value: &str) -> Result<String> {
    let name = value.trim();
    if name.is_empty() || name.chars().count() > NAME_MAX || name.chars().any(char::is_control) {
        return Err(KeelError::validation(NAME)
            .field("name")
            .param("max", NAME_MAX));
    }
    Ok(name.to_owned())
}

pub(crate) fn command(kind: TaskKind, value: Option<&str>) -> Result<String> {
    let refused = |key| KeelError::validation(key).field(kind_name(kind));
    let value = value.unwrap_or_default();
    if value.len() > COMMAND_MAX {
        return Err(refused(LONG));
    }
    if value.chars().any(|sign| sign.is_control() && sign != '\t') {
        return Err(refused(LINES));
    }
    let value = value.trim();
    if value.is_empty() {
        return Err(refused(EMPTY));
    }
    if kind == TaskKind::Address && !is_taken_as_an_address(value) {
        return Err(refused(NOT_AN_ADDRESS));
    }
    Ok(value.to_owned())
}

fn is_taken_as_an_address(value: &str) -> bool {
    let probe = Task {
        id: Id::generate(),
        enabled: false,
        kind: TaskKind::Address,
        command: Secret::new(value),
        schedule: String::new(),
        timezone: String::new(),
        run_seconds: 1,
        memory_mb: None,
    };
    List::of(false, vec![probe]).is_ok()
}

pub(crate) fn schedule(schedule: &str, timezone: &str, now: DateTime<Utc>) -> Result<String> {
    when::next(schedule, timezone, now).map_err(unfit)?;
    Ok(schedule.split_whitespace().collect::<Vec<_>>().join(" "))
}

pub(crate) fn unfit(why: Unfit) -> KeelError {
    let (key, field) = match why {
        Unfit::Fields => ("hosting.schedule.error.fields", "schedule"),
        Unfit::Field("minute") => ("hosting.schedule.error.minute", "schedule"),
        Unfit::Field("hour") => ("hosting.schedule.error.hour", "schedule"),
        Unfit::Field("day of the month") => ("hosting.schedule.error.day", "schedule"),
        Unfit::Field("month") => ("hosting.schedule.error.month", "schedule"),
        Unfit::Field(_) => ("hosting.schedule.error.weekday", "schedule"),
        Unfit::Days => ("hosting.schedule.error.days", "schedule"),
        Unfit::Timezone => ("hosting.schedule.error.timezone", "timezone"),
        Unfit::Never => ("hosting.schedule.error.never", "schedule"),
    };
    KeelError::validation(key).field(field)
}

pub(crate) fn run_minutes(value: u32) -> Result<i64> {
    if !(1..=RUN_MINUTES_MAX).contains(&value) {
        return Err(KeelError::validation(RUN_TIME)
            .field("runMinutes")
            .param("max", RUN_MINUTES_MAX));
    }
    Ok(i64::from(value) * 60)
}

pub(crate) fn tell_after(value: u32) -> Result<i32> {
    i32::try_from(value)
        .ok()
        .filter(|_| (1..=TELL_AFTER_MAX).contains(&value))
        .ok_or_else(|| {
            KeelError::validation(TELL_AFTER)
                .field("tellAfter")
                .param("max", TELL_AFTER_MAX)
        })
}

pub(crate) fn task_of(row: &task::Model) -> Result<Task> {
    let unreadable = || KeelError::internal(ROW).param("id", row.id.as_str());
    Ok(Task {
        id: row.id.parse().map_err(|_| unreadable())?,
        enabled: row.enabled,
        kind: kind_of(&row.kind),
        command: Secret::new(row.command.as_str()),
        schedule: row.schedule.clone(),
        timezone: row.timezone.clone(),
        run_seconds: u64::try_from(row.run_seconds).map_err(|_| unreadable())?,
        memory_mb: None,
    })
}
