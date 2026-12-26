use keel::prelude::*;
use keel_kube_client::{Cell, Shape};

use crate::object_list::fitting;

const READY: &str = "ready";
const NOT_READY: &str = "not_ready";
const ACTIVE: &str = "active";
const NOT_ACTIVE: &str = "not_active";
const UNKNOWN: &str = "unknown";
const PAUSED: &str = "paused";
const PROGRESSING: &str = "progressing";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Standing {
    Synced,
    Ready,
    Settled,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Course {
    Steady,
    Progressing,
    Paused,
    Unread,
}

impl Standing {
    pub(crate) fn pauses(self) -> bool {
        matches!(self, Self::Synced | Self::Ready)
    }

    pub(crate) fn tones(self) -> &'static [(&'static str, Tone)] {
        match self {
            Self::Synced => &[
                (READY, Tone::Success),
                (NOT_READY, Tone::Danger),
                (PROGRESSING, Tone::Warning),
                (UNKNOWN, Tone::Neutral),
                (PAUSED, Tone::Neutral),
            ],
            Self::Ready => &[
                (READY, Tone::Success),
                (NOT_READY, Tone::Danger),
                (UNKNOWN, Tone::Neutral),
                (PAUSED, Tone::Neutral),
            ],
            Self::Settled => &[
                (READY, Tone::Success),
                (NOT_READY, Tone::Danger),
                (UNKNOWN, Tone::Neutral),
            ],
            Self::Active => &[
                (ACTIVE, Tone::Success),
                (NOT_ACTIVE, Tone::Neutral),
                (UNKNOWN, Tone::Neutral),
            ],
        }
    }

    pub(crate) fn of(self, printed: Option<&Option<Cell>>, course: Course) -> Option<Cell> {
        if course == Course::Paused && self.pauses() {
            return Some(Cell::Text(PAUSED.to_owned()));
        }
        let flag = printed?
            .as_ref()
            .and_then(|cell| fitting(Shape::Flag, cell));
        let word = match (self, flag) {
            (Self::Synced, _) if course == Course::Progressing => PROGRESSING,
            (Self::Active, Some(Cell::Flag(true))) => ACTIVE,
            (Self::Active, Some(Cell::Flag(false))) => NOT_ACTIVE,
            (_, Some(Cell::Flag(true))) => READY,
            (_, Some(Cell::Flag(false))) if course == Course::Unread && self.pauses() => UNKNOWN,
            (_, Some(Cell::Flag(false))) => NOT_READY,
            _ => UNKNOWN,
        };
        Some(Cell::Text(word.to_owned()))
    }

    pub(crate) fn column(self, key: &str) -> Column {
        let tones = self.tones();
        Column::new(key, ColumnType::Status)
            .sortable()
            .filter_options(tones.iter().map(|(word, _)| *word))
            .map(tones.iter().copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_condition_becomes_a_word_and_a_pause_comes_before_a_failure() {
        let printed = |text: &str| Some(Cell::Text(text.to_owned()));
        for (standing, cell, course, expected) in [
            (
                Standing::Ready,
                Some(printed("True")),
                Course::Steady,
                Some(READY),
            ),
            (
                Standing::Ready,
                Some(printed("False")),
                Course::Steady,
                Some(NOT_READY),
            ),
            (
                Standing::Ready,
                Some(printed("Unknown")),
                Course::Steady,
                Some(UNKNOWN),
            ),
            (Standing::Ready, Some(None), Course::Steady, Some(UNKNOWN)),
            (Standing::Ready, None, Course::Steady, None),
            (
                Standing::Ready,
                Some(printed("False")),
                Course::Paused,
                Some(PAUSED),
            ),
            (Standing::Ready, None, Course::Paused, Some(PAUSED)),
            (
                Standing::Synced,
                Some(printed("True")),
                Course::Progressing,
                Some(PROGRESSING),
            ),
            (
                Standing::Synced,
                Some(printed("False")),
                Course::Progressing,
                Some(PROGRESSING),
            ),
            (Standing::Synced, None, Course::Progressing, None),
            (
                Standing::Synced,
                Some(printed("False")),
                Course::Paused,
                Some(PAUSED),
            ),
            (
                Standing::Synced,
                Some(printed("False")),
                Course::Unread,
                Some(UNKNOWN),
            ),
            (
                Standing::Ready,
                Some(printed("True")),
                Course::Unread,
                Some(READY),
            ),
            (
                Standing::Ready,
                Some(printed("False")),
                Course::Unread,
                Some(UNKNOWN),
            ),
            (
                Standing::Settled,
                Some(printed("False")),
                Course::Unread,
                Some(NOT_READY),
            ),
            (
                Standing::Settled,
                Some(printed("False")),
                Course::Paused,
                Some(NOT_READY),
            ),
            (
                Standing::Active,
                Some(printed("True")),
                Course::Steady,
                Some(ACTIVE),
            ),
            (
                Standing::Active,
                Some(printed("False")),
                Course::Paused,
                Some(NOT_ACTIVE),
            ),
        ] {
            assert_eq!(
                standing.of(cell.as_ref(), course),
                expected.and_then(printed),
                "{standing:?} {cell:?} {course:?}"
            );
        }
    }

    #[test]
    fn only_what_is_not_ready_is_red() {
        for standing in [
            Standing::Synced,
            Standing::Ready,
            Standing::Settled,
            Standing::Active,
        ] {
            for (word, tone) in standing.tones() {
                assert_eq!(*tone == Tone::Danger, *word == NOT_READY, "{word}");
            }
        }
    }
}
