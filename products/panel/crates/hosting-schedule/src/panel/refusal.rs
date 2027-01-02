use keel::prelude::*;
use keel::sdk::serde_json;
use keel::types::TaskTitle;

use super::input;
use crate::limits::RUN_SECONDS_REFUSAL;
use crate::tasks::{ADDRESS_REFUSAL, COMMAND_REFUSAL, EMPTY_REFUSAL};
use crate::when::Unfit;

const LINE: &str = "hosting.schedule.error.line";
const EMPTY: &str = "hosting.schedule.error.empty";
const ADDRESS: &str = "hosting.schedule.error.address";
const RUN_TIME: &str = "hosting.schedule.refused.run_time";
const OTHER: &str = "hosting.schedule.refused.other";
const UNFIT: [Unfit; 9] = [
    Unfit::Fields,
    Unfit::Field("minute"),
    Unfit::Field("hour"),
    Unfit::Field("day of the month"),
    Unfit::Field("month"),
    Unfit::Field("day of the week"),
    Unfit::Days,
    Unfit::Timezone,
    Unfit::Never,
];

pub(crate) fn stored(id: Id, error: &KeelError) -> String {
    let lead = format!("the task {id} is refused: ");
    let Some(detail) = error
        .params()
        .get("detail")
        .and_then(Value::as_str)
        .and_then(|detail| detail.strip_prefix(&lead))
    else {
        return error.key().to_owned();
    };
    let known = match detail {
        COMMAND_REFUSAL => Some(LINE),
        EMPTY_REFUSAL => Some(EMPTY),
        ADDRESS_REFUSAL => Some(ADDRESS),
        _ => None,
    };
    if let Some(key) = known {
        return key.to_owned();
    }
    if let Some(why) = UNFIT.into_iter().find(|why| why.to_string() == detail) {
        return input::unfit(why).key().to_owned();
    }
    let longest = detail
        .strip_prefix(RUN_SECONDS_REFUSAL)
        .and_then(|seconds| seconds.parse::<i64>().ok());
    let title = match longest {
        Some(seconds) => TaskTitle::new(RUN_TIME).and_then(|title| title.with("max", seconds / 60)),
        None => TaskTitle::new(OTHER).and_then(|title| title.with("detail", detail)),
    };
    title
        .ok()
        .and_then(|title| serde_json::to_string(&title).ok())
        .unwrap_or_else(|| error.key().to_owned())
}

pub(crate) fn told(stored: &str) -> (String, Option<TaskTitle>) {
    match serde_json::from_str::<TaskTitle>(stored) {
        Ok(title) => (title.key().to_owned(), Some(title)),
        Err(_) => (stored.to_owned(), None),
    }
}
