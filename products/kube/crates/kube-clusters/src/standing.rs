use keel::prelude::*;
use keel_kube_client::{Cell, Shape};

use crate::object_list::fitting;

const READY: &str = "ready";
const NOT_READY: &str = "not_ready";
const ACTIVE: &str = "active";
const NOT_ACTIVE: &str = "not_active";
const UNKNOWN: &str = "unknown";
const PAUSED: &str = "paused";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Standing {
    Ready,
    Settled,
    Active,
}

impl Standing {
    pub(crate) fn pauses(self) -> bool {
        self == Self::Ready
    }

    pub(crate) fn tones(self) -> &'static [(&'static str, Tone)] {
        match self {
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

    pub(crate) fn of(self, printed: Option<&Option<Cell>>, is_paused: bool) -> Option<Cell> {
        if is_paused && self.pauses() {
            return Some(Cell::Text(PAUSED.to_owned()));
        }
        let flag = printed?
            .as_ref()
            .and_then(|cell| fitting(Shape::Flag, cell));
        let word = match (self, flag) {
            (Self::Ready | Self::Settled, Some(Cell::Flag(true))) => READY,
            (Self::Ready | Self::Settled, Some(Cell::Flag(false))) => NOT_READY,
            (Self::Active, Some(Cell::Flag(true))) => ACTIVE,
            (Self::Active, Some(Cell::Flag(false))) => NOT_ACTIVE,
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
        for (standing, cell, is_paused, expected) in [
            (Standing::Ready, Some(printed("True")), false, Some(READY)),
            (
                Standing::Ready,
                Some(printed("False")),
                false,
                Some(NOT_READY),
            ),
            (
                Standing::Ready,
                Some(printed("Unknown")),
                false,
                Some(UNKNOWN),
            ),
            (Standing::Ready, Some(None), false, Some(UNKNOWN)),
            (Standing::Ready, None, false, None),
            (Standing::Ready, Some(printed("False")), true, Some(PAUSED)),
            (Standing::Ready, None, true, Some(PAUSED)),
            (
                Standing::Settled,
                Some(printed("False")),
                true,
                Some(NOT_READY),
            ),
            (Standing::Active, Some(printed("True")), false, Some(ACTIVE)),
            (
                Standing::Active,
                Some(printed("False")),
                true,
                Some(NOT_ACTIVE),
            ),
        ] {
            assert_eq!(
                standing.of(cell.as_ref(), is_paused),
                expected.and_then(printed),
                "{standing:?} {cell:?} {is_paused}"
            );
        }
    }

    #[test]
    fn only_what_is_not_ready_is_red() {
        for standing in [Standing::Ready, Standing::Settled, Standing::Active] {
            for (word, tone) in standing.tones() {
                assert_eq!(*tone == Tone::Danger, *word == NOT_READY, "{word}");
            }
        }
    }
}
