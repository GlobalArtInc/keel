use keel::sdk::serde_json;
use keel::sdk::system::Texts;
use keel_containers_core::api::{Present, Reason};

use crate::deeds::is_at_work;

pub(crate) const DRAFT: &str = "draft";
pub(crate) const RUNNING: &str = "running";
pub(crate) const STOPPED: &str = "stopped";
const WORKING: &str = "working";
const PARTIAL: &str = "partial";
const ERROR: &str = "error";
pub(crate) const UNKNOWN: &str = "unknown";

pub(crate) fn state_of(
    stored: &str,
    expected: i32,
    members: &[&Present],
    is_underway: bool,
) -> &'static str {
    if is_underway {
        return WORKING;
    }
    if stored == DRAFT {
        return DRAFT;
    }
    if members.iter().any(|one| one.status == UNKNOWN) {
        return UNKNOWN;
    }
    if stored == STOPPED && !members.iter().any(|one| one.is_running) {
        return STOPPED;
    }
    let working = members.iter().filter(|one| is_at_work(one)).count();
    let expected = usize::try_from(expected).unwrap_or_default();
    let is_told_to_stop = |one: &&Present| one.want.as_deref() == Some(STOPPED);
    if working > 0 && working >= expected {
        RUNNING
    } else if working > 0 {
        PARTIAL
    } else if !members.is_empty() && members.iter().all(is_told_to_stop) {
        STOPPED
    } else {
        ERROR
    }
}

pub(crate) fn words(stack: &str, stored: &str, texts: &dyn Texts, lang: &str) -> String {
    match serde_json::from_str::<Reason>(stored) {
        Ok(reason) => reason.spoken(texts, lang),
        Err(error) => {
            tracing::warn!(stack, %error, "the last failure of a stack is not read");
            stored.to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deeds::tests::present;

    #[test]
    fn a_state_is_told_by_the_containers_the_stack_has_now() {
        let up = present("running", None);
        let job = present("stopped", Some(0));
        let fallen = present("stopped", Some(1));
        let paused = present("paused", None);
        let lost = present("unknown", None);
        let halted = Present {
            want: Some(STOPPED.to_owned()),
            ..present("stopped", Some(0))
        };
        for (stored, members, is_underway, wanted) in [
            (DRAFT, vec![], false, DRAFT),
            (DRAFT, vec![], true, WORKING),
            (RUNNING, vec![&up, &job], false, RUNNING),
            (RUNNING, vec![&up], false, PARTIAL),
            (RUNNING, vec![&up, &paused], false, PARTIAL),
            (RUNNING, vec![&fallen, &fallen], false, ERROR),
            (RUNNING, vec![], false, ERROR),
            (RUNNING, vec![&halted, &halted], false, STOPPED),
            (STOPPED, vec![&fallen], false, STOPPED),
            (STOPPED, vec![&job, &halted], false, STOPPED),
            (STOPPED, vec![&lost, &halted], false, UNKNOWN),
            (RUNNING, vec![&up, &lost], false, UNKNOWN),
            (DRAFT, vec![&lost], false, DRAFT),
            (STOPPED, vec![&up], false, PARTIAL),
        ] {
            let state = state_of(stored, 2, &members, is_underway);
            assert_eq!(state, wanted, "{stored} {members:?}");
        }
    }
}
