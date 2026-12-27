use std::collections::BTreeSet;

use super::storage::copy::{CopyState, CopyView};

const UNSENT_MAX: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Away {
    Nowhere,
    Failed,
    Queued,
    Sending,
    Stored,
}

impl Away {
    pub fn of<'a>(copies: impl IntoIterator<Item = &'a CopyView>) -> Option<Self> {
        copies
            .into_iter()
            .filter_map(|copy| match copy.state {
                CopyState::Queued => Some(Self::Queued),
                CopyState::Sending => Some(Self::Sending),
                CopyState::Stored => Some(Self::Stored),
                CopyState::Error => Some(Self::Failed),
                CopyState::Deleting => None,
            })
            .max()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepMoment {
    NewCopy,
    Hour,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keep {
    pub here: usize,
    pub there: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeptCopy<'a> {
    pub id: &'a str,
    pub is_here: bool,
    pub away: Away,
    pub keep: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Surplus<'a> {
    pub here: BTreeSet<&'a str>,
    pub unsent: BTreeSet<&'a str>,
    pub there: BTreeSet<&'a str>,
}

impl KeptCopy<'_> {
    fn is_whole_here(&self) -> bool {
        self.is_here && self.away != Away::Failed
    }

    fn is_there(&self) -> bool {
        self.away == Away::Stored
    }
}

pub fn surplus<'a>(newest_first: &[KeptCopy<'a>], keep: Keep, moment: KeepMoment) -> Surplus<'a> {
    let mut surplus = Surplus::default();
    if moment == KeepMoment::Hour && keep.there.is_none() {
        return surplus;
    }
    let (whole, broken): (Vec<&KeptCopy<'a>>, Vec<&KeptCopy<'a>>) = newest_first
        .iter()
        .filter(|copy| copy.is_here)
        .partition(|copy| copy.is_whole_here());
    let extra = whole.get(keep.here..).unwrap_or_default();
    let that_are = |away: Away| extra.iter().filter(move |copy| copy.away == away);
    surplus
        .here
        .extend(that_are(Away::Stored).map(|copy| copy.id));
    if moment == KeepMoment::NewCopy {
        let room = UNSENT_MAX.saturating_sub(that_are(Away::Sending).count());
        surplus.unsent = that_are(Away::Queued)
            .chain(&broken)
            .skip(room)
            .map(|copy| copy.id)
            .collect();
        surplus
            .here
            .extend(that_are(Away::Nowhere).map(|copy| copy.id));
        surplus.here.extend(&surplus.unsent);
    }
    if let Some(there) = keep.there {
        let mut stored = newest_first
            .iter()
            .filter(|copy| copy.is_there())
            .peekable();
        if let Some(agreed) = stored.peek().and_then(|newest| newest.keep) {
            surplus.there = stored.skip(there.max(agreed)).map(|copy| copy.id).collect();
        }
    }
    let newest = newest_first
        .iter()
        .find(|copy| copy.is_whole_here() || copy.is_there());
    if let Some(newest) = newest {
        if newest.is_there() {
            surplus.there.remove(newest.id);
        } else {
            surplus.here.remove(newest.id);
            surplus.unsent.remove(newest.id);
        }
    }
    surplus
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copies(rows: &str) -> Vec<KeptCopy<'_>> {
        rows.split_whitespace()
            .map(|row| {
                let (id, place) = row.split_once(':').expect("an id and a place");
                let (away, keep) = place.split_once('/').unwrap_or((place, ""));
                KeptCopy {
                    id,
                    is_here: !away.starts_with('-'),
                    away: match away.trim_start_matches('-') {
                        "here" => Away::Nowhere,
                        "failed" => Away::Failed,
                        "queued" => Away::Queued,
                        "sending" => Away::Sending,
                        "stored" => Away::Stored,
                        other => panic!("{other} is no place"),
                    },
                    keep: keep.parse().ok(),
                }
            })
            .collect()
    }

    fn said(ids: BTreeSet<&str>) -> String {
        ids.into_iter().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn what_goes_and_from_where_is_decided_by_the_places_the_numbers_and_the_moment() {
        use KeepMoment::{Hour, NewCopy};
        let table = [
            ("a:here b:here c:here", 2, None, NewCopy, ["c", "", ""]),
            ("a:here b:here c:here", 2, None, Hour, ["", "", ""]),
            (
                "a:stored/2 b:stored c:stored",
                1,
                Some(2),
                NewCopy,
                ["b c", "", "c"],
            ),
            ("a:queued b:stored", 0, Some(7), NewCopy, ["b", "", ""]),
            (
                "a:queued b:queued c:queued d:queued e:queued",
                1,
                Some(7),
                NewCopy,
                ["d e", "d e", ""],
            ),
            (
                "a:queued b:queued c:sending",
                0,
                Some(7),
                NewCopy,
                ["b", "b", ""],
            ),
            (
                "a:failed b:queued c:queued",
                0,
                Some(7),
                NewCopy,
                ["a", "a", ""],
            ),
            ("a:here b:queued", 0, Some(7), NewCopy, ["", "", ""]),
            ("a:here b:-stored", 1, None, NewCopy, ["", "", ""]),
            ("a:-stored/1 b:-stored", 1, Some(1), Hour, ["", "", "b"]),
            (
                "a:queued b:stored/2 c:here d:queued e:failed f:sending g:stored h:-stored",
                1,
                Some(2),
                Hour,
                ["b g", "", "h"],
            ),
            (
                "n:queued/1 a:-stored/3 b:-stored/3 c:-stored/3",
                1,
                Some(1),
                Hour,
                ["", "", ""],
            ),
            (
                "n:-stored/1 a:-stored/3 b:-stored/3",
                1,
                Some(1),
                Hour,
                ["", "", "a b"],
            ),
            ("a:-stored/1 b:-stored/1", 1, Some(2), Hour, ["", "", ""]),
            ("a:-stored b:-stored/1", 1, Some(1), Hour, ["", "", ""]),
        ];
        for (rows, here, there, moment, expected) in table {
            let surplus = surplus(&copies(rows), Keep { here, there }, moment);
            let found = [surplus.here, surplus.unsent, surplus.there].map(said);
            assert_eq!(found, expected, "{rows} {here} {there:?} {moment:?}");
        }
    }
}
