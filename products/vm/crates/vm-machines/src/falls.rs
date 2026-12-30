use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};

use crate::operation::row;

const BORNE: u32 = 10;
const FIRST_PAUSE_SECONDS: i64 = 30;
const LONGEST_PAUSE_SECONDS: i64 = 60 * 60;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct Falls {
    pub(crate) count: u32,
    pub(crate) task: Option<String>,
    pub(crate) until: Option<DateTime<Utc>>,
}

impl Falls {
    pub(crate) fn hold(&self, now: DateTime<Utc>) -> bool {
        self.until.is_some_and(|until| until > now)
    }
}

pub(crate) fn fell(
    open: row::Model,
    error: &str,
    detail: Option<&str>,
    now: DateTime<Utc>,
) -> Result<row::Model> {
    let before = open.falls();
    let task = open.task_id.clone();
    if task.is_some() && before.task == task {
        return Ok(open);
    }
    let count = before.count.saturating_add(1);
    let is_undone = open.is_undone();
    if !is_undone && !open.is_committed() {
        let is_borne = count < BORNE;
        let open = open.with_falls(Falls {
            count: if is_borne { count } else { 0 },
            task,
            until: None,
        })?;
        return Ok(if is_borne {
            open
        } else {
            open.refused(error, detail.map(str::to_owned))
        });
    }
    let mut open = open.with_falls(Falls {
        count,
        task,
        until: Some(now + pause(count)),
    })?;
    let told = detail.map_or_else(|| error.to_owned(), |detail| format!("{error}: {detail}"));
    open.detail = open.detail.filter(|_| is_undone).or(Some(told));
    Ok(open)
}

fn pause(count: u32) -> TimeDelta {
    let doubled = 2_i64.saturating_pow(count.saturating_sub(1));
    let seconds = FIRST_PAUSE_SECONDS.saturating_mul(doubled);
    TimeDelta::seconds(seconds.min(LONGEST_PAUSE_SECONDS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pause_doubles_from_half_a_minute_to_an_hour() {
        let pauses = [1, 2, 3, 7, 8, u32::MAX].map(|count| pause(count).num_seconds());
        assert_eq!(pauses, [30, 60, 120, 1920, 3600, 3600]);
    }
}
